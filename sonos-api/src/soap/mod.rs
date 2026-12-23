//! SOAP and GENA transport: the only code in `sonos-api` that touches the network.
//!
//! - **Control**: [`SoapClient::call`] posts a SOAP action and returns the response
//!   body as text, after rejecting faults and malformed envelopes. Response *shape*
//!   is service-specific and is parsed by the operation, not here.
//! - **Eventing**: [`SoapClient::subscribe`], [`SoapClient::renew`] and
//!   [`SoapClient::unsubscribe`] send the UPnP GENA `SUBSCRIBE`/`UNSUBSCRIBE`
//!   requests, which are plain HTTP rather than SOAP.
//!
//! Every method takes a full URL; [`device_url`] builds one for a speaker.

mod error;

pub(crate) use error::SoapError;

use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use ureq::http::{Method, Request, Response, Uri};
use ureq::Body;

/// The port every Sonos speaker serves UPnP on.
const SONOS_PORT: u16 = 1400;

/// How long to wait for a speaker to accept a TCP connection.
///
/// A live connect on a home LAN takes a few milliseconds. 1.5 s rather than 1 s
/// leaves room for a portable speaker (a Roam) waking from sleep on weak Wi-Fi.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);

/// How long a host whose connect failed is skipped (see [`DeadHosts`]).
const DEAD_HOST_TTL: Duration = Duration::from_secs(30);

/// Element name carrying UPnP fault details, as spelled in the UPnP Device
/// Architecture specification.
const UPNP_ERROR_ELEMENT: &str = "UPnPError";

/// Historical misspelling of [`UPNP_ERROR_ELEMENT`]. Accepted on read only, so
/// that devices (or older firmware) emitting it still produce a usable code.
const UPNP_ERROR_ELEMENT_LEGACY: &str = "UpnPError";

/// UPnP error code reported when a fault body is present but unparseable.
const UNKNOWN_FAULT_CODE: u16 = 500;

/// The URL of `path` (no leading slash) on the speaker at `ip`.
pub(crate) fn device_url(ip: &str, path: &str) -> String {
    format!("http://{ip}:{SONOS_PORT}/{path}")
}

/// Response from a UPnP subscription request
#[derive(Debug, Clone)]
pub(crate) struct SubscriptionResponse {
    /// Subscription ID returned by the device
    pub(crate) sid: String,
    /// Actual timeout granted by the device (in seconds)
    pub(crate) timeout_seconds: u32,
}

/// A minimal SOAP and GENA client.
///
/// Cloning is cheap: every clone shares the singleton's HTTP connection pool and
/// its memo of unreachable hosts.
#[derive(Debug, Clone)]
pub(crate) struct SoapClient {
    agent: ureq::Agent,
    dead_hosts: Arc<DeadHosts>,
    /// Whether a host in the memo is failed without an attempt. Off for clients that
    /// must keep trying a host whatever the memo says (see [`Self::always_attempt`]);
    /// their outcomes still update the memo.
    skip_dead: bool,
}

/// The one shared client, so every caller shares one connection pool and one
/// memo of unreachable hosts.
static SHARED_SOAP_CLIENT: LazyLock<SoapClient> = LazyLock::new(SoapClient::new);

/// What the memo knows about one host.
#[derive(Debug, Default, Clone, Copy)]
struct HostSeen {
    /// When a connect to the host last failed as unreachable.
    failed_at: Option<Instant>,
    /// When the host last proved reachable: a response from it, or
    /// [`DeadHosts::mark_alive`].
    alive_at: Option<Instant>,
}

/// Hosts that recently could not be reached, so that each one costs a single
/// [`CONNECT_TIMEOUT`] rather than one per request.
///
/// A host is recorded when a connect times out or fails with host unreachable:
/// the signs of a speaker that is off, asleep or on another network. A refused
/// connection (the host answered), a slow reply, an HTTP error status and a SOAP
/// fault are not recorded, and nor are network unreachable and network down,
/// which describe this machine's network rather than the host. For
/// [`DEAD_HOST_TTL`] after that, every request to the host fails at once with
/// [`SoapError::Network`]; then the next request tries the network again, so a
/// long-lived process recovers on its own.
///
/// Any response from the host, or [`mark_alive`](Self::mark_alive) when something
/// else proves it up (a device description fetched, a NOTIFY received), ends the
/// skip at once. A failure is ignored if its attempt began before the host was
/// last seen alive: a connect that was already timing out says nothing about the
/// host as it is now. The memo lives in memory only and is never persisted.
#[derive(Debug, Default)]
struct DeadHosts {
    hosts: Mutex<HashMap<String, HostSeen>>,
}

impl DeadHosts {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, HostSeen>> {
        self.hosts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `host` was found unreachable less than [`DEAD_HOST_TTL`] ago and has
    /// not been seen alive since.
    fn is_dead(&self, host: &str) -> bool {
        self.lock().get(host).is_some_and(|seen| {
            seen.failed_at.is_some_and(|failed_at| {
                failed_at.elapsed() < DEAD_HOST_TTL
                    && seen.alive_at.is_none_or(|alive_at| alive_at < failed_at)
            })
        })
    }

    /// Record that an attempt on `host` begun at `started` found it unreachable,
    /// unless the host was seen alive after the attempt began.
    fn record(&self, host: &str, started: Instant) {
        let mut hosts = self.lock();
        let seen = hosts.entry(host.to_string()).or_default();
        if seen.alive_at.is_some_and(|alive_at| started < alive_at) {
            return;
        }
        seen.failed_at = Some(Instant::now());
    }

    /// Record that `host` is reachable now.
    fn mark_alive(&self, host: &str) {
        self.lock().entry(host.to_string()).or_default().alive_at = Some(Instant::now());
    }
}

/// Whether a transport error means the host could not be reached at all, as
/// opposed to one that answered (refused, replied slowly, replied with an error).
///
/// ureq reports a connect that ran out of time as `Timeout::Connect` and passes
/// other connect failures through as `Io` with the OS error's kind.
/// `NetworkUnreachable` and `NetworkDown` are left out: they mean this machine has
/// no route or no network at all (Wi-Fi off, a VPN switching), which would
/// otherwise mark every speaker dead for 30 s at once.
fn is_unreachable(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Timeout(ureq::Timeout::Connect) => true,
        ureq::Error::Io(e) => e.kind() == ErrorKind::HostUnreachable,
        _ => false,
    }
}

/// The memo key for the speaker at `ip`: the host part of its [`device_url`].
fn host_key(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

/// The host part of `url`, the key of the [`DeadHosts`] memo.
fn host_of(url: &str) -> Option<String> {
    Some(url.parse::<Uri>().ok()?.host()?.to_string())
}

impl SoapClient {
    /// A client with its own agent and memo.
    fn new() -> Self {
        Self {
            agent: ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .timeout_connect(Some(CONNECT_TIMEOUT))
                    .timeout_recv_response(Some(Duration::from_secs(10)))
                    .timeout_recv_body(Some(Duration::from_secs(10)))
                    // A UPnP fault arrives as HTTP 500 with the reason in the body, so
                    // every status must come back as a response whose body can be read.
                    .http_status_as_error(false)
                    // GENA's SUBSCRIBE and UNSUBSCRIBE are not standard HTTP methods.
                    .allow_non_standard_methods(true)
                    .build(),
            ),
            dead_hosts: Arc::default(),
            skip_dead: true,
        }
    }

    /// This client, sharing its pool and memo, but sending every request even to a
    /// host the memo is skipping. Outcomes still update the memo.
    ///
    /// For callers whose own retries already pace a dead host and that must notice
    /// it coming back on the very next attempt: the event worker's SUBSCRIBEs and
    /// polls.
    pub(crate) fn always_attempt(&self) -> Self {
        Self {
            skip_dead: false,
            ..self.clone()
        }
    }

    /// Record that the speaker at `ip` is reachable now, ending any skip.
    pub(crate) fn mark_reachable(&self, ip: IpAddr) {
        self.dead_hosts.mark_alive(&host_key(ip));
    }

    /// Record that the speaker at `ip` could not be reached, as a connect timeout
    /// would. For tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn mark_unreachable(&self, ip: IpAddr) {
        self.dead_hosts.record(&host_key(ip), Instant::now());
    }

    /// Whether requests to the speaker at `ip` are being failed without an attempt.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn is_skipping(&self, ip: IpAddr) -> bool {
        self.dead_hosts.is_dead(&host_key(ip))
    }

    /// The process-wide client.
    pub(crate) fn get() -> &'static Self {
        &SHARED_SOAP_CLIENT
    }

    /// Run one HTTP exchange with `url`, unless its host is in the
    /// [`DeadHosts`] memo, and update the memo from the outcome.
    ///
    /// Any response, whatever its status, proves the host reachable.
    /// [`always_attempt`](Self::always_attempt) clients skip the check but not the
    /// update.
    fn exchange<T>(
        &self,
        url: &str,
        attempt: impl FnOnce() -> Result<T, ureq::Error>,
    ) -> Result<T, SoapError> {
        let Some(host) = host_of(url) else {
            return attempt().map_err(network);
        };
        if self.skip_dead && self.dead_hosts.is_dead(&host) {
            return Err(SoapError::Network(format!(
                "{host} is unreachable (connect failed in the last {} s)",
                DEAD_HOST_TTL.as_secs()
            )));
        }
        let started = Instant::now();
        match attempt() {
            Ok(response) => {
                self.dead_hosts.mark_alive(&host);
                Ok(response)
            }
            Err(e) => {
                if is_unreachable(&e) {
                    tracing::debug!(
                        host,
                        error = %e,
                        skip_secs = DEAD_HOST_TTL.as_secs(),
                        "host unreachable; failing its requests at once for a while"
                    );
                    self.dead_hosts.record(&host, started);
                }
                Err(network(e))
            }
        }
    }

    /// Send a SOAP action and return the raw response body.
    ///
    /// A returned `Ok(String)` is guaranteed to be an envelope carrying
    /// `<{action}Response>` and no `<Fault>`.
    pub(crate) fn call(
        &self,
        url: &str,
        service_uri: &str,
        action: &str,
        payload: &str,
    ) -> Result<String, SoapError> {
        let body = format!(
            r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
                <s:Body>
                    <u:{action} xmlns:u="{service_uri}">
                        {payload}
                    </u:{action}>
                </s:Body>
            </s:Envelope>"#
        );
        let soap_action = format!("\"{service_uri}#{action}\"");

        tracing::trace!(url, action, %body, "soap request");

        let result = self.send(url, &soap_action, &body, action);
        match &result {
            Ok(xml) => tracing::trace!(url, action, %xml, "soap response"),
            // Returned to the caller, but the error itself names neither the
            // speaker nor the action; this line is where that pairing is kept.
            Err(e) => tracing::debug!(url, action, error = %e, "soap call failed"),
        }
        result
    }

    /// Send one SOAP request and validate the envelope that comes back.
    fn send(
        &self,
        url: &str,
        soap_action: &str,
        body: &str,
        action: &str,
    ) -> Result<String, SoapError> {
        let mut response = self.exchange(url, || {
            self.agent
                .post(url)
                .header("Content-Type", "text/xml; charset=\"utf-8\"")
                .header("SOAPACTION", soap_action)
                .send(body)
        })?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| SoapError::Network(format!("HTTP {status}: failed to read body: {e}")))?;
        control_result(status, text, action)
    }

    /// Subscribe `callback_url` to the events at `url`.
    ///
    /// Returns the SID and the timeout the device actually granted.
    pub(crate) fn subscribe(
        &self,
        url: &str,
        callback_url: &str,
        timeout_seconds: u32,
    ) -> Result<SubscriptionResponse, SoapError> {
        let response = self
            .gena(
                "SUBSCRIBE",
                url,
                &[
                    ("CALLBACK", &format!("<{callback_url}>")),
                    ("NT", "upnp:event"),
                    ("TIMEOUT", &format!("Second-{timeout_seconds}")),
                ],
            )
            .inspect_err(|e| tracing::debug!(url, error = %e, "upnp subscribe failed"))?;

        let sid = header(&response, "SID")
            .ok_or_else(|| {
                SoapError::Parse("Missing SID header in SUBSCRIBE response".to_string())
            })?
            .to_string();
        let timeout_seconds = granted_timeout(header(&response, "TIMEOUT"), timeout_seconds);
        tracing::debug!(url, %sid, timeout_seconds, "upnp subscription created");

        Ok(SubscriptionResponse {
            sid,
            timeout_seconds,
        })
    }

    /// Renew subscription `sid` at `url`. Returns the timeout the device granted.
    pub(crate) fn renew(
        &self,
        url: &str,
        sid: &str,
        timeout_seconds: u32,
    ) -> Result<u32, SoapError> {
        let response = self
            .gena(
                "SUBSCRIBE",
                url,
                &[
                    ("SID", sid),
                    ("TIMEOUT", &format!("Second-{timeout_seconds}")),
                ],
            )
            .inspect_err(|e| tracing::debug!(url, sid, error = %e, "upnp renewal failed"))?;

        let timeout_seconds = granted_timeout(header(&response, "TIMEOUT"), timeout_seconds);
        tracing::debug!(url, sid, timeout_seconds, "upnp subscription renewed");
        Ok(timeout_seconds)
    }

    /// Cancel subscription `sid` at `url`.
    pub(crate) fn unsubscribe(&self, url: &str, sid: &str) -> Result<(), SoapError> {
        self.gena("UNSUBSCRIBE", url, &[("SID", sid)])
            .inspect_err(|e| tracing::debug!(url, sid, error = %e, "upnp unsubscribe failed"))?;
        tracing::debug!(url, sid, "upnp subscription cancelled");
        Ok(())
    }

    /// Send one bodiless GENA request and require a 2xx answer.
    fn gena(
        &self,
        method: &'static str,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<Response<Body>, SoapError> {
        let method = Method::from_bytes(method.as_bytes()).expect("GENA method names are valid");
        let mut request = Request::builder().method(method).uri(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request
            .body(())
            .map_err(|e| SoapError::Network(e.to_string()))?;

        let response = self.exchange(url, || self.agent.run(request))?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            Ok(response)
        } else {
            Err(SoapError::Status(status))
        }
    }
}

/// A transport failure: unreachable host, timeout, refused connection.
fn network(error: ureq::Error) -> SoapError {
    SoapError::Network(error.to_string())
}

/// A response header as text, if present and valid UTF-8.
fn header<'a>(response: &'a Response<Body>, name: &str) -> Option<&'a str> {
    response.headers().get(name)?.to_str().ok()
}

/// Read the timeout the device actually granted from the `TIMEOUT` header.
///
/// UPnP spells this `Second-1800`. Devices may grant less than was asked for, so
/// the header wins when it parses; anything else (absent, `infinite`, malformed)
/// falls back to `requested` rather than failing, since a non-compliant header is
/// not a reason to abandon a working subscription.
fn granted_timeout(header: Option<&str>, requested: u32) -> u32 {
    header
        .and_then(|s| s.strip_prefix("Second-")?.parse::<u32>().ok())
        .unwrap_or(requested)
}

/// Turn a SOAP control response into the body or the error it represents.
///
/// UPnP devices report action failures as **HTTP 500 with a SOAP fault body**, so
/// an error status is not enough on its own: the body says why the device refused.
fn control_result(status: u16, body: String, action: &str) -> Result<String, SoapError> {
    if (200..300).contains(&status) {
        // Reject faults and malformed envelopes before handing the body upstream.
        return match check_response(&body, action) {
            Ok(()) => Ok(body),
            Err(e) => {
                tracing::trace!(action, xml = %body, "rejected soap response body");
                Err(e)
            }
        };
    }
    // The raw fault, for codes the parsed description does not explain.
    tracing::trace!(action, status, %body, "soap error response body");
    Err(match check_response(&body, action) {
        // Not a fault after all: an error status with a non-fault body.
        Ok(()) => SoapError::Network(format!("HTTP {status}")),
        Err(fault @ SoapError::Fault { .. }) => fault,
        // Not a usable SOAP envelope at all. Keep the body in the message: for an
        // error status it is the only diagnostic there is.
        Err(_) => SoapError::Network(format!("HTTP {status}: {body}")),
    })
}

/// What a SOAP response body turned out to be.
///
/// Mirrors the outcomes of the previous DOM-based `extract_response`, kept as a
/// distinct type because the success path and the HTTP-error path map the same
/// outcomes to different [`SoapError`]s (see [`control_result`]).
#[derive(Debug)]
enum EnvelopeScan {
    /// `<{action}Response>` is present and there is no fault.
    Response,
    /// The envelope carries a `<Fault>`.
    Fault {
        code: u16,
        description: Option<String>,
    },
    /// No `<Body>` child on the root element.
    MissingBody,
    /// `<Body>` is present but carries no `<{action}Response>`.
    MissingResponse,
    /// Not a usable XML document: a syntax error, or no element at all.
    Malformed(String),
}

/// The two fields read out of a UPnP fault detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FaultField {
    Code,
    Description,
}

/// Fault fields collected for one spelling of the UPnP error element.
#[derive(Debug, Default)]
struct FaultFields {
    code: Option<String>,
    description: Option<String>,
}

impl FaultFields {
    /// Append to a field rather than overwrite it, so an element split across
    /// several text/CDATA nodes reads the same as `xmltree`'s `get_text`, which
    /// concatenated them.
    fn push(&mut self, field: FaultField, text: &str) {
        let slot = match field {
            FaultField::Code => &mut self.code,
            FaultField::Description => &mut self.description,
        };
        slot.get_or_insert_with(String::new).push_str(text);
    }

    fn is_empty(&self) -> bool {
        self.code.is_none() && self.description.is_none()
    }

    /// Apply the same normalization the DOM implementation did: trim, parse the
    /// code with [`UNKNOWN_FAULT_CODE`] as fallback, and treat a blank
    /// description as absent.
    fn into_scan(self) -> EnvelopeScan {
        EnvelopeScan::Fault {
            code: self
                .code
                .as_deref()
                .and_then(|t| t.trim().parse::<u16>().ok())
                .unwrap_or(UNKNOWN_FAULT_CODE),
            description: self
                .description
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
        }
    }
}

/// Verify that a SOAP response body is a successful `<{action}Response>` envelope.
///
/// Returns `Ok(())` for a usable response, [`SoapError::Fault`] when the device
/// refused the action, and [`SoapError::Parse`] when the body is not a response
/// envelope for `action` at all.
fn check_response(xml: &str, action: &str) -> Result<(), SoapError> {
    match scan_envelope(xml, action) {
        EnvelopeScan::Response => Ok(()),
        scan => Err(scan_to_error(scan, action)),
    }
}

/// Convert a non-success [`EnvelopeScan`] into the [`SoapError`] it represents.
///
/// # Panics
///
/// Panics if given [`EnvelopeScan::Response`], which is not an error.
fn scan_to_error(scan: EnvelopeScan, action: &str) -> SoapError {
    match scan {
        EnvelopeScan::Fault { code, description } => SoapError::Fault { code, description },
        EnvelopeScan::MissingBody => SoapError::Parse("Missing SOAP Body".to_string()),
        EnvelopeScan::MissingResponse => {
            SoapError::Parse(format!("Missing {action}Response element"))
        }
        EnvelopeScan::Malformed(msg) => SoapError::Parse(msg),
        EnvelopeScan::Response => unreachable!("Response is not an error"),
    }
}

/// Whether the current element path, ignoring the root envelope element, is
/// exactly `expected`.
fn at_path(path: &[String], expected: &[&str]) -> bool {
    path.len() == expected.len() + 1 && path[1..].iter().zip(expected).all(|(a, b)| a == b)
}

/// The fault field the current element path points at, if any.
///
/// The `bool` is `true` for the spec spelling of the UPnP error element and
/// `false` for the tolerated legacy misspelling.
fn fault_field_at(path: &[String]) -> Option<(bool, FaultField)> {
    for (is_spec, element) in [
        (true, UPNP_ERROR_ELEMENT),
        (false, UPNP_ERROR_ELEMENT_LEGACY),
    ] {
        for (field, name) in [
            (FaultField::Code, "errorCode"),
            (FaultField::Description, "errorDescription"),
        ] {
            if at_path(path, &["Body", "Fault", "detail", element, name]) {
                return Some((is_spec, field));
            }
        }
    }
    None
}

/// Pick the [`FaultFields`] accumulator for the spelling the device used.
fn fields_for<'a>(
    is_spec: bool,
    spec: &'a mut FaultFields,
    legacy: &'a mut FaultFields,
) -> &'a mut FaultFields {
    if is_spec {
        spec
    } else {
        legacy
    }
}

/// Scan a SOAP envelope for the action response or the fault it carries.
///
/// Single-pass over the document with `quick-xml`. Element matching is on the
/// **local** name (so `s:Body` matches `Body`) and on the **exact child path**,
/// which is what the previous `xmltree::Element::get_child` chain did: `Body` had
/// to be a direct child of the root, `Fault` of `Body`, `detail` of `Fault`, and so
/// on. A looser "anywhere in the document" match would let a `<Fault>` nested in
/// unrelated response content turn a successful call into an error.
fn scan_envelope(xml: &str, action: &str) -> EnvelopeScan {
    let response_name = format!("{action}Response");

    let mut reader = Reader::from_str(xml);
    let mut path: Vec<String> = Vec::new();
    let mut saw_root = false;
    let mut saw_body = false;
    let mut saw_fault = false;
    let mut saw_response = false;
    // Collected per spelling so the spec spelling wins wholesale if a device
    // somehow emits both, matching the old `get_child(..).or_else(..)` which
    // picked one element and read both fields from it.
    let mut spec_fields = FaultFields::default();
    let mut legacy_fields = FaultFields::default();
    // Set while inside an `<errorCode>`/`<errorDescription>` leaf.
    let mut collecting: Option<(bool, FaultField)> = None;

    loop {
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(e) => return EnvelopeScan::Malformed(e.to_string()),
        };

        match event {
            Event::Eof => break,

            Event::Start(start) => {
                path.push(String::from_utf8_lossy(start.local_name().as_ref()).into_owned());
                saw_root = true;

                if at_path(&path, &["Body"]) {
                    saw_body = true;
                } else if at_path(&path, &["Body", "Fault"]) {
                    saw_fault = true;
                } else if path.len() == 3 && path[1] == "Body" && path[2] == response_name {
                    saw_response = true;
                } else {
                    collecting = fault_field_at(&path);
                }
            }

            // A self-closing element has no children and no text, so it only
            // affects the "did we see it" flags - never `collecting`.
            Event::Empty(start) => {
                path.push(String::from_utf8_lossy(start.local_name().as_ref()).into_owned());
                saw_root = true;

                if at_path(&path, &["Body"]) {
                    saw_body = true;
                } else if at_path(&path, &["Body", "Fault"]) {
                    saw_fault = true;
                } else if path.len() == 3 && path[1] == "Body" && path[2] == response_name {
                    saw_response = true;
                }
                path.pop();
            }

            Event::Text(text) => {
                if let Some((is_spec, field)) = collecting {
                    let decoded = match text.unescape() {
                        Ok(decoded) => decoded,
                        Err(e) => return EnvelopeScan::Malformed(e.to_string()),
                    };
                    fields_for(is_spec, &mut spec_fields, &mut legacy_fields).push(field, &decoded);
                }
            }

            Event::CData(cdata) => {
                if let Some((is_spec, field)) = collecting {
                    let decoded = String::from_utf8_lossy(&cdata).into_owned();
                    fields_for(is_spec, &mut spec_fields, &mut legacy_fields).push(field, &decoded);
                }
            }

            Event::End(_) => {
                path.pop();
                collecting = fault_field_at(&path);
            }

            _ => {}
        }
    }

    if !saw_root {
        return EnvelopeScan::Malformed("response body is not an XML document".to_string());
    }
    // `quick-xml` reports `Eof` for a document whose tags are still open rather
    // than erroring, so a response truncated mid-transfer would otherwise scan as
    // a perfectly good `<{action}Response>`. `xmltree::Element::parse` rejected
    // those, and it should stay rejected: a half-received body is not an answer.
    if !path.is_empty() {
        return EnvelopeScan::Malformed(format!(
            "unexpected end of XML: <{}> was never closed",
            path[path.len() - 1]
        ));
    }
    if !saw_body {
        return EnvelopeScan::MissingBody;
    }
    if saw_fault {
        return if spec_fields.is_empty() {
            legacy_fields.into_scan()
        } else {
            spec_fields.into_scan()
        };
    }
    if !saw_response {
        return EnvelopeScan::MissingResponse;
    }
    EnvelopeScan::Response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_singleton_pattern_consistency() {
        // Test that multiple calls to get() return references to the same instance
        let client1 = SoapClient::get();
        let client2 = SoapClient::get();

        // Both should point to the same static instance
        assert!(std::ptr::eq(client1, client2));
    }

    #[test]
    fn test_extract_response_with_valid_response() {
        let xml_str = r#"
            <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <u:PlayResponse xmlns:u="urn:schemas-upnp-org:service:AVTransport:1">
                    </u:PlayResponse>
                </s:Body>
            </s:Envelope>
        "#;

        assert!(check_response(xml_str, "Play").is_ok());
    }

    /// A response for a *different* action must not be accepted just because the
    /// envelope is well-formed.
    #[test]
    fn test_extract_response_rejects_other_action_response() {
        let xml_str = r#"
            <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <u:PauseResponse xmlns:u="urn:schemas-upnp-org:service:AVTransport:1">
                    </u:PauseResponse>
                </s:Body>
            </s:Envelope>
        "#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Parse(msg) => assert!(msg.contains("Missing PlayResponse element")),
            other => panic!("Expected SoapError::Parse, got {other:?}"),
        }
    }

    /// Self-closing response elements are spec-legal and carry the same meaning as
    /// an empty open/close pair.
    #[test]
    fn test_extract_response_accepts_self_closing_response() {
        let xml_str = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body><u:PlayResponse xmlns:u="urn:x"/></s:Body>
            </s:Envelope>"#;

        assert!(check_response(xml_str, "Play").is_ok());
    }

    /// A `<Fault>` nested inside unrelated response content is not a device
    /// refusal. Only `Body > Fault` is, which is what the old `get_child` chain
    /// matched.
    #[test]
    fn test_extract_response_ignores_non_toplevel_fault() {
        let xml_str = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <u:PlayResponse xmlns:u="urn:x">
                        <Detail><Fault>not a soap fault</Fault></Detail>
                    </u:PlayResponse>
                </s:Body>
            </s:Envelope>"#;

        assert!(check_response(xml_str, "Play").is_ok());
    }

    /// Garbage that is not XML at all is a parse failure, not a missing Body.
    #[test]
    fn test_extract_response_with_non_xml_body() {
        match check_response("device busy", "Play").unwrap_err() {
            SoapError::Parse(_) => {}
            other => panic!("Expected SoapError::Parse, got {other:?}"),
        }
    }

    /// A body truncated mid-transfer must not scan as a valid response. `quick-xml`
    /// reports `Eof` rather than an error for unclosed tags, so this is checked
    /// explicitly; `xmltree::Element::parse` used to reject it for us.
    #[test]
    fn test_extract_response_rejects_truncated_envelope() {
        let truncated = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body><u:PlayResponse xmlns:u="urn:x">"#;

        match check_response(truncated, "Play").unwrap_err() {
            SoapError::Parse(msg) => {
                assert!(msg.contains("never closed"), "unexpected message: {msg}");
            }
            other => panic!("Expected SoapError::Parse, got {other:?}"),
        }
    }

    #[test]
    fn test_extract_response_with_soap_fault() {
        let xml_str = r#"
            <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <s:Fault>
                        <faultcode>s:Client</faultcode>
                        <faultstring>UPnPError</faultstring>
                        <detail>
                            <UPnPError xmlns="urn:schemas-upnp-org:control-1-0">
                                <errorCode>401</errorCode>
                                <errorDescription>Invalid Action</errorDescription>
                            </UPnPError>
                        </detail>
                    </s:Fault>
                </s:Body>
            </s:Envelope>
        "#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Fault { code, description } => {
                assert_eq!(code, 401);
                assert_eq!(description.as_deref(), Some("Invalid Action"));
            }
            other => panic!("Expected SoapError::Fault, got {other:?}"),
        }
    }

    /// Regression: devices spelling the element the legacy way must still work.
    #[test]
    fn test_extract_response_with_legacy_upnperror_spelling() {
        let xml_str = r#"
            <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <s:Fault>
                        <faultcode>s:Client</faultcode>
                        <faultstring>UPnPError</faultstring>
                        <detail>
                            <UpnPError xmlns="urn:schemas-upnp-org:control-1-0">
                                <errorCode>701</errorCode>
                                <errorDescription>Transition not available</errorDescription>
                            </UpnPError>
                        </detail>
                    </s:Fault>
                </s:Body>
            </s:Envelope>
        "#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Fault { code, description } => {
                assert_eq!(code, 701);
                assert_eq!(description.as_deref(), Some("Transition not available"));
            }
            other => panic!("Expected SoapError::Fault, got {other:?}"),
        }
    }

    /// Regression: `ureq` reports UPnP faults as `Error::Status(500, ..)`. The
    /// fault body must be read so callers see `Fault`, not `Network`.
    #[test]
    fn test_status_500_with_fault_body_yields_fault() {
        let fault_body = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <s:Fault>
                        <faultcode>s:Client</faultcode>
                        <faultstring>UPnPError</faultstring>
                        <detail>
                            <UPnPError xmlns="urn:schemas-upnp-org:control-1-0">
                                <errorCode>402</errorCode>
                                <errorDescription>Invalid Args</errorDescription>
                            </UPnPError>
                        </detail>
                    </s:Fault>
                </s:Body>
            </s:Envelope>"#;

        match control_result(500, fault_body.to_string(), "SetVolume").unwrap_err() {
            SoapError::Fault { code, description } => {
                assert_eq!(code, 402);
                assert_eq!(description.as_deref(), Some("Invalid Args"));
            }
            other => panic!("Expected SoapError::Fault, got {other:?}"),
        }
    }

    /// An error status with a non-SOAP body has no fault to report, so it stays
    /// a transport-level failure.
    #[test]
    fn test_status_error_without_fault_body_yields_network() {
        match control_result(503, "device busy".to_string(), "Play").unwrap_err() {
            SoapError::Network(msg) => assert!(msg.contains("503"), "unexpected message: {msg}"),
            other => panic!("Expected SoapError::Network, got {other:?}"),
        }
    }

    /// The device's granted timeout wins when the header parses; every other
    /// shape falls back to what was requested rather than failing.
    #[test]
    fn test_granted_timeout_parsing_and_fallback() {
        let with = |header: Option<&str>| granted_timeout(header, 1800);

        assert_eq!(with(Some("Second-600")), 600);
        assert_eq!(with(Some("Second-infinite")), 1800);
        assert_eq!(with(Some("600")), 1800);
        assert_eq!(with(None), 1800);
    }

    #[test]
    fn test_extract_response_missing_body() {
        let xml_str = r#"
            <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
            </s:Envelope>
        "#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Parse(msg) => assert!(msg.contains("Missing SOAP Body")),
            _ => panic!("Expected SoapError::Parse"),
        }
    }

    #[test]
    fn test_extract_response_missing_action_response() {
        let xml_str = r#"
            <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                </s:Body>
            </s:Envelope>
        "#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Parse(msg) => assert!(msg.contains("Missing PlayResponse element")),
            _ => panic!("Expected SoapError::Parse"),
        }
    }

    #[test]
    fn test_soap_fault_with_default_error_code() {
        let xml_str = r#"
            <s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <s:Fault>
                        <faultcode>s:Server</faultcode>
                        <faultstring>Internal Error</faultstring>
                    </s:Fault>
                </s:Body>
            </s:Envelope>
        "#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Fault { code, description } => {
                assert_eq!(code, UNKNOWN_FAULT_CODE);
                assert_eq!(description, None);
            }
            other => panic!("Expected SoapError::Fault, got {other:?}"),
        }
    }

    /// A blank `<errorDescription>` is normalized to `None`, matching the old
    /// `.filter(|t| !t.is_empty())`.
    #[test]
    fn test_soap_fault_blank_description_is_none() {
        let xml_str = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <s:Fault>
                        <detail>
                            <UPnPError xmlns="urn:schemas-upnp-org:control-1-0">
                                <errorCode>402</errorCode>
                                <errorDescription>   </errorDescription>
                            </UPnPError>
                        </detail>
                    </s:Fault>
                </s:Body>
            </s:Envelope>"#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Fault { code, description } => {
                assert_eq!(code, 402);
                assert_eq!(description, None);
            }
            other => panic!("Expected SoapError::Fault, got {other:?}"),
        }
    }

    /// A non-numeric `<errorCode>` falls back to [`UNKNOWN_FAULT_CODE`] rather
    /// than degrading the fault into a parse error.
    #[test]
    fn test_soap_fault_unparseable_code_falls_back() {
        let xml_str = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <s:Fault>
                        <detail>
                            <UPnPError xmlns="urn:schemas-upnp-org:control-1-0">
                                <errorCode>not-a-number</errorCode>
                                <errorDescription>Invalid Args</errorDescription>
                            </UPnPError>
                        </detail>
                    </s:Fault>
                </s:Body>
            </s:Envelope>"#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Fault { code, description } => {
                assert_eq!(code, UNKNOWN_FAULT_CODE);
                assert_eq!(description.as_deref(), Some("Invalid Args"));
            }
            other => panic!("Expected SoapError::Fault, got {other:?}"),
        }
    }

    /// Escaped entities in a fault description are decoded, as `xmltree` did.
    #[test]
    fn test_soap_fault_description_is_unescaped() {
        let xml_str = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
                <s:Body>
                    <s:Fault>
                        <detail>
                            <UPnPError xmlns="urn:schemas-upnp-org:control-1-0">
                                <errorCode>402</errorCode>
                                <errorDescription>Bad &amp; wrong</errorDescription>
                            </UPnPError>
                        </detail>
                    </s:Fault>
                </s:Body>
            </s:Envelope>"#;

        match check_response(xml_str, "Play").unwrap_err() {
            SoapError::Fault { description, .. } => {
                assert_eq!(description.as_deref(), Some("Bad & wrong"));
            }
            other => panic!("Expected SoapError::Fault, got {other:?}"),
        }
    }

    /// A 2xx answer with a fault-free envelope is the body; a fault inside a 2xx
    /// answer is still a fault.
    #[test]
    fn test_control_result_success_status() {
        let ok = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:PlayResponse/></s:Body></s:Envelope>"#;
        assert_eq!(control_result(200, ok.to_string(), "Play").unwrap(), ok);

        let fault = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><s:Fault><detail><UPnPError><errorCode>701</errorCode></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#;
        assert!(matches!(
            control_result(200, fault.to_string(), "Play"),
            Err(SoapError::Fault { code: 701, .. })
        ));
    }

    /// A one-shot HTTP server on an ephemeral port: answers each of the next
    /// `responses.len()` connections with the next canned response, and hands back
    /// the request heads it read.
    ///
    /// It closes each connection after one reply, so every reply says
    /// `Connection: close`, as a Sonos speaker's does. Without it the shared agent
    /// pools the connection and can send the next request down it before the close
    /// arrives, which fails that request with a reset.
    fn serve(responses: Vec<&'static str>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader, Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut heads = Vec::new();
            for response in responses {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                heads.push(head);
                let response = response.replacen("\r\n", "\r\nConnection: close\r\n", 1);
                (&stream).write_all(response.as_bytes()).unwrap();
            }
            heads
        });
        (base, handle)
    }

    /// The GENA verbs go out as `SUBSCRIBE`/`UNSUBSCRIBE` with their headers, and
    /// the SID and granted timeout come back from the response headers.
    #[test]
    fn test_gena_requests_over_http() {
        let (base, server) = serve(vec![
            "HTTP/1.1 200 OK\r\nSID: uuid:abc\r\nTIMEOUT: Second-300\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTIMEOUT: Second-600\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        ]);
        let client = SoapClient::get();
        let url = format!("{base}/MediaRenderer/AVTransport/Event");

        let subscribed = client
            .subscribe(&url, "http://10.0.0.2:3400/cb", 1800)
            .unwrap();
        assert_eq!(subscribed.sid, "uuid:abc");
        assert_eq!(subscribed.timeout_seconds, 300);
        assert_eq!(client.renew(&url, "uuid:abc", 1800).unwrap(), 600);
        client.unsubscribe(&url, "uuid:abc").unwrap();

        let heads = server.join().unwrap();
        let lower: Vec<String> = heads.iter().map(|h| h.to_ascii_lowercase()).collect();
        assert!(heads[0].starts_with("SUBSCRIBE /MediaRenderer/AVTransport/Event HTTP/1.1"));
        assert!(lower[0].contains("callback: <http://10.0.0.2:3400/cb>"));
        assert!(lower[0].contains("nt: upnp:event"));
        assert!(lower[0].contains("timeout: second-1800"));
        assert!(lower[0].contains("host: 127.0.0.1:"));
        assert!(heads[1].starts_with("SUBSCRIBE "));
        assert!(lower[1].contains("sid: uuid:abc"));
        assert!(!lower[1].contains("callback:"));
        assert!(heads[2].starts_with("UNSUBSCRIBE "));
        assert!(lower[2].contains("sid: uuid:abc"));
    }

    /// A GENA error status is typed, so a caller can tell `412 Precondition Failed`
    /// (the speaker forgot the SID) from a transport failure without reading text.
    #[test]
    fn test_gena_error_status_is_typed() {
        let (base, server) = serve(vec![
            "HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        ]);
        let client = SoapClient::get();
        let url = format!("{base}/Event");

        assert!(matches!(
            client.renew(&url, "uuid:gone", 1800),
            Err(SoapError::Status(412))
        ));
        // A 200 without a SID is not a subscription.
        assert!(matches!(
            client.subscribe(&url, "http://10.0.0.2:3400/cb", 1800),
            Err(SoapError::Parse(_))
        ));
        server.join().unwrap();
    }

    /// A SOAP fault arrives as HTTP 500 with the reason in the body. The body must
    /// be read so callers see `Fault`, not a bare status.
    #[test]
    fn test_call_reads_fault_body_from_error_status() {
        let (base, server) = serve(vec![concat!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 269\r\n\r\n",
            r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><s:Fault><detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>402</errorCode><errorDescription>Invalid Args</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#
        )]);

        let result = SoapClient::get().call(
            &format!("{base}/MediaRenderer/RenderingControl/Control"),
            "urn:schemas-upnp-org:service:RenderingControl:1",
            "SetVolume",
            "<InstanceID>0</InstanceID>",
        );
        match result {
            Err(SoapError::Fault { code, description }) => {
                assert_eq!(code, 402);
                assert_eq!(description.as_deref(), Some("Invalid Args"));
            }
            other => panic!("Expected SoapError::Fault, got {other:?}"),
        }
        let heads = server.join().unwrap();
        assert!(heads[0].starts_with("POST /MediaRenderer/RenderingControl/Control HTTP/1.1"));
        assert!(heads[0]
            .to_ascii_lowercase()
            .contains("soapaction: \"urn:schemas-upnp-org:service:renderingcontrol:1#setvolume\""));
    }

    fn connect_timeout() -> ureq::Error {
        ureq::Error::Timeout(ureq::Timeout::Connect)
    }

    /// Only "could not reach the host" counts. A refusal, a slow reply or any
    /// other failure means the host is there, and a dead local network says
    /// nothing about the host.
    #[test]
    fn test_is_unreachable_classification() {
        let io = |kind| ureq::Error::Io(std::io::Error::from(kind));
        assert!(is_unreachable(&connect_timeout()));
        assert!(is_unreachable(&io(ErrorKind::HostUnreachable)));

        assert!(!is_unreachable(&io(ErrorKind::NetworkUnreachable)));
        assert!(!is_unreachable(&io(ErrorKind::NetworkDown)));

        assert!(!is_unreachable(&io(ErrorKind::ConnectionRefused)));
        assert!(!is_unreachable(&io(ErrorKind::ConnectionReset)));
        assert!(!is_unreachable(&ureq::Error::Timeout(
            ureq::Timeout::RecvResponse
        )));
        assert!(!is_unreachable(&ureq::Error::Timeout(
            ureq::Timeout::RecvBody
        )));
        assert!(!is_unreachable(&ureq::Error::ConnectionFailed));
    }

    /// After an unreachable connect, requests to that host fail without an
    /// attempt for 30 s; other hosts are unaffected; then the host is tried again.
    ///
    /// The end of the window is tested by back-dating the recorded failure.
    #[test]
    fn test_dead_host_fails_fast_then_is_retried() {
        // A freshly booted machine may not have 30 s of `Instant` history.
        let Some(expired) = Instant::now().checked_sub(DEAD_HOST_TTL) else {
            return;
        };
        let client = SoapClient::new();
        let host = "192.0.2.10";
        let url = "http://192.0.2.10:1400/ZoneGroupTopology/Control";
        let attempts = std::cell::Cell::new(0);
        let attempt = |result: Result<(), ureq::Error>| {
            || {
                attempts.set(attempts.get() + 1);
                result
            }
        };

        assert!(client
            .exchange(url, attempt(Err(connect_timeout())))
            .is_err());
        assert_eq!(attempts.get(), 1);

        match client.exchange(url, attempt(Ok(()))) {
            Err(SoapError::Network(msg)) => {
                assert_eq!(
                    msg,
                    "192.0.2.10 is unreachable (connect failed in the last 30 s)"
                );
            }
            other => panic!("expected a memoised Network error, got {other:?}"),
        }
        assert_eq!(attempts.get(), 1, "a memoised host must not be contacted");

        client
            .exchange("http://192.0.2.11:1400/x", attempt(Ok(())))
            .unwrap();
        assert_eq!(attempts.get(), 2, "other hosts are still contacted");

        client.dead_hosts.lock().insert(
            host.into(),
            HostSeen {
                failed_at: Some(expired),
                alive_at: None,
            },
        );
        client.exchange(url, attempt(Ok(()))).unwrap();
        assert_eq!(
            attempts.get(),
            3,
            "the host is retried once 30 s have passed"
        );
    }

    /// A request already in flight when another one marks the host dead clears
    /// the mark when it gets a response, so the host is not skipped.
    #[test]
    fn test_response_clears_dead_host() {
        let client = SoapClient::new();
        let url = "http://192.0.2.30:1400/x";

        client
            .exchange(url, || {
                // A concurrent request to the same host times out meanwhile.
                assert!(client
                    .exchange(url, || Err::<(), _>(connect_timeout()))
                    .is_err());
                Ok(())
            })
            .unwrap();

        let mut ran = false;
        client
            .exchange(url, || {
                ran = true;
                Ok(())
            })
            .unwrap();
        assert!(ran, "a host that answered must not stay memoised");
    }

    /// A host proved alive by something else (a description fetch, a NOTIFY) is
    /// tried again at once, before the 30 s are up.
    #[test]
    fn test_mark_reachable_ends_the_skip() {
        let client = SoapClient::new();
        let ip: IpAddr = "192.0.2.40".parse().unwrap();
        client.mark_unreachable(ip);
        assert!(client.is_skipping(ip));

        client.mark_reachable(ip);
        assert!(!client.is_skipping(ip));
        let mut ran = false;
        client
            .exchange("http://192.0.2.40:1400/x", || {
                ran = true;
                Ok(())
            })
            .unwrap();
        assert!(ran);
    }

    /// A connect that was already timing out when the host was marked reachable
    /// finishes after the mark, and must not undo it.
    #[test]
    fn test_late_failure_after_a_mark_is_ignored() {
        let client = SoapClient::new();
        let ip: IpAddr = "192.0.2.41".parse().unwrap();
        let url = "http://192.0.2.41:1400/x";

        let late = client.exchange(url, || {
            client.mark_reachable(ip);
            Err::<(), _>(connect_timeout())
        });
        assert!(late.is_err());
        assert!(!client.is_skipping(ip), "a stale failure blocked the host");

        // An attempt begun after the mark still counts.
        assert!(client
            .exchange(url, || Err::<(), _>(connect_timeout()))
            .is_err());
        assert!(client.is_skipping(ip));
    }

    /// An `always_attempt` client tries a skipped host, and what it learns updates
    /// the memo every other client reads.
    #[test]
    fn test_always_attempt_skips_the_check_but_updates_the_memo() {
        let client = SoapClient::new();
        let eager = client.always_attempt();
        let ip: IpAddr = "192.0.2.42".parse().unwrap();
        let url = "http://192.0.2.42:1400/x";
        client.mark_unreachable(ip);

        let mut ran = false;
        eager
            .exchange(url, || {
                ran = true;
                Ok(())
            })
            .unwrap();
        assert!(ran, "the memo was consulted");
        assert!(
            !client.is_skipping(ip),
            "its response did not clear the host"
        );

        assert!(eager
            .exchange(url, || Err::<(), _>(connect_timeout()))
            .is_err());
        assert!(client.is_skipping(ip), "its failure was not recorded");
    }

    /// SOAP control calls and GENA requests both consult the memo before
    /// opening a connection: the listener here never sees one.
    #[test]
    fn test_memoised_host_gets_no_soap_or_gena_traffic() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let client = SoapClient::new();
        client.dead_hosts.record("127.0.0.1", Instant::now());

        let call = client.call(&format!("{base}/Control"), "urn:x", "GetVolume", "");
        assert!(matches!(call, Err(SoapError::Network(_))), "{call:?}");
        let unsubscribe = client.unsubscribe(&format!("{base}/Event"), "uuid:x");
        assert!(matches!(unsubscribe, Err(SoapError::Network(_))));

        let accepted = listener.accept();
        assert!(
            matches!(&accepted, Err(e) if e.kind() == ErrorKind::WouldBlock),
            "no connection expected, got {accepted:?}"
        );
    }

    /// The real agent reports a refused connection as something other than
    /// unreachable, so a speaker whose port is closed is not memoised.
    #[test]
    fn test_refused_connection_is_not_memoised() {
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let client = SoapClient::new();
        let url = format!("http://127.0.0.1:{port}/Control");

        assert!(client.call(&url, "urn:x", "GetVolume", "").is_err());
        assert!(!client.dead_hosts.is_dead("127.0.0.1"));
    }

    #[test]
    fn test_device_url() {
        assert_eq!(
            device_url("192.168.1.5", "MediaRenderer/AVTransport/Control"),
            "http://192.168.1.5:1400/MediaRenderer/AVTransport/Control"
        );
    }
}
