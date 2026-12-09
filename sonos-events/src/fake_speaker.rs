//! A scripted speaker on `127.0.0.1:1400` for tests that drive real GENA calls.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How the fake speaker answers a RENEW (a SUBSCRIBE carrying a `SID`).
#[derive(Clone, Copy)]
pub(crate) enum RenewReply {
    /// `412 Precondition Failed`, as from a speaker that rebooted and forgot the SID.
    PreconditionFailed,
    /// `200 OK`, granting this many seconds.
    Grant(u32),
    /// `500 Internal Server Error`: a failure that does not mean the SID is gone.
    ServerError,
}

/// What the fake speaker does, beyond answering.
pub(crate) struct Script {
    /// SIDs handed out by successive SUBSCRIBEs. Once they run out, a SUBSCRIBE gets a
    /// `500`, logged as `"SUBSCRIBE UNSCRIPTED"`.
    pub(crate) sids: Vec<&'static str>,
    /// The grant for the first SUBSCRIBE; later ones get 1800 s.
    pub(crate) first_grant: u32,
    pub(crate) renew: RenewReply,
    /// The first this-many SUBSCRIBEs get a `500`, logged as `"SUBSCRIBE REFUSED"`,
    /// before any SID is handed out.
    pub(crate) refuse_subscribes: usize,
    /// Requests whose path contains this are accepted and never answered until
    /// [`FakeSpeaker::release`] or drop, logged as `"STALLED <path>"`. `""` stalls
    /// everything.
    pub(crate) stall: Option<&'static str>,
    /// How long an UNSUBSCRIBE waits before it is answered.
    pub(crate) slow_unsubscribe: Duration,
}

impl Script {
    /// Answers SUBSCRIBEs with `sids`, the first granted `first_grant` seconds, and
    /// RENEWs per `renew`.
    pub(crate) fn new(sids: &[&'static str], first_grant: u32, renew: RenewReply) -> Self {
        Self {
            sids: sids.to_vec(),
            first_grant,
            renew,
            refuse_subscribes: 0,
            stall: None,
            slow_unsubscribe: Duration::ZERO,
        }
    }
}

struct State {
    sids: VecDeque<String>,
    granted: u32,
    renew: RenewReply,
    refuse_subscribes: usize,
    /// The `TIMEOUT` header of the latest request that carried one.
    timeout: Option<String>,
}

/// Released stalls, shared with every connection thread.
type Gate = Arc<(Mutex<bool>, Condvar)>;

/// A scripted speaker on `127.0.0.1:1400`. Each connection is served on its own thread,
/// so a stalled request holds up nothing else.
///
/// A SUBSCRIBE without a `SID` header gets the next SID from the script; a RENEW (with
/// a `SID`) is answered per [`RenewReply`]; an UNSUBSCRIBE gets `200`. Each request is
/// logged as `"METHOD sid"` with the time it arrived.
pub(crate) struct FakeSpeaker {
    log: Arc<Mutex<Vec<(Instant, String)>>>,
    /// The `CALLBACK` URL of the latest SUBSCRIBE that carried one.
    callback: Arc<Mutex<Option<String>>>,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    gate: Gate,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeSpeaker {
    /// `None` when port 1400 is taken, in which case the caller skips. Callers hold
    /// `crate::SPEAKER_PORT_LOCK`.
    pub(crate) fn bind(sids: &[&'static str], first_grant: u32, renew: RenewReply) -> Option<Self> {
        Self::bind_script(Script::new(sids, first_grant, renew))
    }

    /// As [`bind`](Self::bind), with the full [`Script`].
    pub(crate) fn bind_script(script: Script) -> Option<Self> {
        let listener = std::net::TcpListener::bind("127.0.0.1:1400").ok()?;
        let log = Arc::new(Mutex::new(Vec::new()));
        let callback = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
        let state = Arc::new(Mutex::new(State {
            sids: script.sids.iter().map(|s| s.to_string()).collect(),
            granted: script.first_grant,
            renew: script.renew,
            refuse_subscribes: script.refuse_subscribes,
            timeout: None,
        }));
        let stall = script.stall;
        let slow_unsubscribe = script.slow_unsubscribe;

        let thread = std::thread::spawn({
            let state = Arc::clone(&state);
            let log = Arc::clone(&log);
            let callback = Arc::clone(&callback);
            let stop = Arc::clone(&stop);
            let gate = Arc::clone(&gate);
            move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let log = Arc::clone(&log);
                    let callback = Arc::clone(&callback);
                    let gate = Arc::clone(&gate);
                    let state = Arc::clone(&state);
                    std::thread::spawn(move || {
                        serve(
                            stream,
                            stall,
                            slow_unsubscribe,
                            &state,
                            &log,
                            &callback,
                            &gate,
                        );
                    });
                }
            }
        });

        Some(Self {
            log,
            callback,
            state,
            stop,
            gate,
            thread: Some(thread),
        })
    }

    /// Every request so far, in arrival order.
    pub(crate) fn requests(&self) -> Vec<String> {
        self.timed_requests().into_iter().map(|(_, r)| r).collect()
    }

    /// The `TIMEOUT` header of the latest request that carried one, such as
    /// `Second-300`.
    pub(crate) fn requested_timeout(&self) -> Option<String> {
        self.state.lock().unwrap().timeout.clone()
    }

    /// The `CALLBACK` URL of the latest SUBSCRIBE that carried one: where the
    /// subscriber wants its NOTIFYs.
    pub(crate) fn callback_url(&self) -> Option<String> {
        self.callback.lock().unwrap().clone()
    }

    /// Every request so far, with the time it arrived.
    pub(crate) fn timed_requests(&self) -> Vec<(Instant, String)> {
        self.log.lock().unwrap().clone()
    }

    /// Wait until a request matching `pred` has arrived, for up to `within`.
    pub(crate) async fn wait_for(&self, within: Duration, pred: impl Fn(&str) -> bool) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if self.requests().iter().any(|r| pred(r)) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        false
    }

    /// Let stalled requests go: their connections close unanswered.
    pub(crate) fn release(&self) {
        let (released, wake) = &*self.gate;
        *released.lock().unwrap() = true;
        wake.notify_all();
    }
}

#[allow(clippy::too_many_arguments)]
fn serve(
    mut stream: TcpStream,
    stall: Option<&'static str>,
    slow_unsubscribe: Duration,
    state: &Mutex<State>,
    log: &Mutex<Vec<(Instant, String)>>,
    callback: &Mutex<Option<String>>,
    gate: &Gate,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut method = String::new();
    let mut path = String::new();
    let mut sid = None;
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if method.is_empty() {
            let mut parts = trimmed.split(' ');
            method = parts.next().unwrap_or("").to_string();
            path = parts.next().unwrap_or("").to_string();
        } else if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("SID") {
                sid = Some(value.trim().to_string());
            } else if name.eq_ignore_ascii_case("TIMEOUT") {
                state.lock().unwrap().timeout = Some(value.trim().to_string());
            } else if name.eq_ignore_ascii_case("CALLBACK") {
                let url = value.trim().trim_start_matches('<').trim_end_matches('>');
                *callback.lock().unwrap() = Some(url.to_string());
            }
        }
        line.clear();
    }

    if stall.is_some_and(|stalled| path.contains(stalled)) {
        log.lock()
            .unwrap()
            .push((Instant::now(), format!("STALLED {path}")));
        // Hold the connection open, unanswered, until released. Dropping it then hands
        // the client an immediate EOF, so a test need not wait out the read timeout.
        let (released, wake) = &**gate;
        let mut released = released.lock().unwrap();
        while !*released {
            released = wake.wait(released).unwrap();
        }
        return;
    }

    if method == "UNSUBSCRIBE" {
        std::thread::sleep(slow_unsubscribe);
    }
    let response = {
        let mut state = state.lock().unwrap();
        match (method.as_str(), &sid, state.renew) {
            ("SUBSCRIBE", None, _) if state.refuse_subscribes > 0 => {
                state.refuse_subscribes -= 1;
                sid = Some("REFUSED".into());
                "HTTP/1.1 500 Internal Server Error\r\n".into()
            }
            ("SUBSCRIBE", None, _) => match state.sids.pop_front() {
                // Answered and logged rather than panicking, so a test that counts
                // requests sees an unexpected SUBSCRIBE instead of a dead thread.
                None => {
                    sid = Some("UNSCRIPTED".into());
                    "HTTP/1.1 500 Internal Server Error\r\n".into()
                }
                Some(new_sid) => {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nSID: {new_sid}\r\nTIMEOUT: Second-{}\r\n",
                        state.granted
                    );
                    state.granted = 1800;
                    sid = Some(new_sid);
                    response
                }
            },
            ("SUBSCRIBE", Some(_), RenewReply::PreconditionFailed) => {
                "HTTP/1.1 412 Precondition Failed\r\n".into()
            }
            ("SUBSCRIBE", Some(_), RenewReply::ServerError) => {
                "HTTP/1.1 500 Internal Server Error\r\n".into()
            }
            ("SUBSCRIBE", Some(sid), RenewReply::Grant(secs)) => {
                format!("HTTP/1.1 200 OK\r\nSID: {sid}\r\nTIMEOUT: Second-{secs}\r\n")
            }
            _ => "HTTP/1.1 200 OK\r\n".into(),
        }
    };
    log.lock().unwrap().push((
        Instant::now(),
        format!("{method} {}", sid.as_deref().unwrap_or("-")),
    ));
    let _ = stream
        .write_all(format!("{response}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
}

impl Drop for FakeSpeaker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.release();
        // Wake the blocked `accept` so the thread sees the flag.
        let _ = TcpStream::connect("127.0.0.1:1400");
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
