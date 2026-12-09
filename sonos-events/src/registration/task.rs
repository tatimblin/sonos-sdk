//! The task that runs one registration's [`Machine`] and performs its actions.
//!
//! One task per `(ip, service)`. It owns the subscription, its renewals and the
//! polling fallback, so nothing about a registration is shared or locked: the worker
//! only spawns the task, forwards it NOTIFYs and tells it when to close. Each GENA
//! request (SUBSCRIBE, RENEW, UNSUBSCRIBE) and each poll runs on the blocking pool and
//! reports back as an [`Input`]; at most one GENA request is in flight per task.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use sonos_api::events::EventProcessor as ApiEventProcessor;
use sonos_api::{ApiError, ManagedSubscription, Service, SonosClient};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, trace, warn};

use super::machine::{Action, Input, Machine, Timing};
use super::RegistrationId;
use crate::callback::NotificationPayload;
use crate::error::PollingResult;
use crate::events::processor::convert_api_event_data;
use crate::events::types::{EnrichedEvent, EventData, EventSource, ZoneGroupTopologyState};
use crate::polling::strategies::DeviceStatePoller;

/// A registration's key: one subscription per speaker and service.
pub(crate) type Key = (IpAddr, Service);

/// The subscription lifetime asked for, in seconds. Sonos grants exactly what is asked.
///
/// Short, because a speaker that reboots forgets its SIDs and sends nothing: the next
/// RENEW, at half the grant, is what finds out (L6). At 300 s that is within 150 s, for
/// one small request per subscription every 150 s. A BootSeq change seen in a topology
/// event brings that RENEW forward, when there is one.
pub(crate) const GRANT_SECONDS: u32 = 300;

/// What the worker tells a task.
#[derive(Debug)]
pub(crate) enum ToTask {
    /// A NOTIFY arrived on a SID this task bound.
    Notify(NotificationPayload),
    /// The device's BootSeq changed: it may have forgotten the SID.
    Restarted,
    /// The last holder let go.
    Close,
}

/// What a task tells the worker.
#[derive(Debug)]
pub(crate) enum FromTask {
    /// Route NOTIFYs for `sid` to the task for `key`.
    Bind { key: Key, sid: String },
    /// Stop routing NOTIFYs for `sid`.
    Unbind { sid: String },
    /// The device did not deliver a first NOTIFY in time.
    Silent { ip: IpAddr },
    /// A topology event listed these devices with these BootSeqs.
    BootSeqs(Vec<(IpAddr, u32)>),
    /// The task for `key` with this id has ended.
    Finished { key: Key, id: RegistrationId },
}

/// What every task needs from the worker.
#[derive(Clone)]
pub(crate) struct Env {
    pub(crate) client: SonosClient,
    pub(crate) callback_url: String,
    pub(crate) poller: Arc<DeviceStatePoller>,
    pub(crate) events: crate::EventSender,
    pub(crate) worker: mpsc::UnboundedSender<FromTask>,
    pub(crate) timing: Timing,
}

#[derive(Clone, Copy)]
enum GenaKind {
    Subscribe,
    Renew,
    Unsubscribe,
}

/// A GENA request's result.
enum Gena {
    Subscribed(Result<ManagedSubscription, String>),
    /// The result, and whether the subscription is gone: the speaker answered 412, or
    /// the grant ran out.
    Renewed(Result<(), String>, bool),
    Unsubscribed,
}

/// Each member's address and BootSeq. A member whose `location` has no literal IP
/// address is skipped.
fn boot_seqs(topology: &ZoneGroupTopologyState) -> Vec<(IpAddr, u32)> {
    topology
        .zone_groups
        .iter()
        .flat_map(|group| &group.members)
        .filter_map(|member| Some((location_ip(&member.location)?, member.boot_seq)))
        .collect()
}

/// The IP address in a device description URL such as
/// `http://192.168.1.5:1400/xml/device_description.xml`.
fn location_ip(location: &str) -> Option<IpAddr> {
    let uri: axum::http::Uri = location.parse().ok()?;
    let host = uri.host()?;
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}

/// Await `handle` if there is one, or never. Clears it once it resolves.
async fn join<T>(handle: &mut Option<JoinHandle<T>>) -> Result<T, tokio::task::JoinError> {
    let Some(h) = handle else {
        return std::future::pending().await;
    };
    let result = h.await;
    *handle = None;
    result
}

/// Run the registration for `key` until it has closed and finished its UNSUBSCRIBE.
///
/// It closes on [`ToTask::Close`], or when `inbox` closes because the worker is gone.
pub(crate) async fn run(
    key: Key,
    id: RegistrationId,
    blocked: bool,
    env: Env,
    mut inbox: mpsc::UnboundedReceiver<ToTask>,
) {
    let (ip, service) = key;
    let mut task = Task {
        key,
        id,
        env,
        subscription: None,
        last_polled: None,
        pending_poll: None,
        parser: ApiEventProcessor::new(),
        gena: None,
        gena_kind: GenaKind::Subscribe,
        poll: None,
    };
    let mut machine = Machine::new(task.env.timing, Instant::now());
    let mut pending_notify = None;
    let mut actions = machine.handle(Input::Start { blocked }, Instant::now());

    loop {
        for action in actions.drain(..) {
            task.perform(action, &mut pending_notify);
        }
        if machine.is_finished() {
            break;
        }
        let deadline = machine.next_deadline();
        let input = tokio::select! {
            message = inbox.recv(), if !machine.is_closing() => match message {
                Some(ToTask::Notify(payload)) => {
                    let sid = payload.subscription_id.clone();
                    pending_notify = Some(payload);
                    Input::Notified { sid }
                }
                Some(ToTask::Restarted) => Input::Restarted,
                Some(ToTask::Close) | None => Input::Close,
            },
            result = join(&mut task.gena) => {
                // A panicked request counts as a failed one, so the machine never
                // waits on it forever.
                let result = result.unwrap_or_else(|e| task.gena_panicked(&e.to_string()));
                task.gena_input(result)
            }
            result = join(&mut task.poll) => match result {
                Ok((observed_at, result)) => task.polled(observed_at, result),
                Err(_) => Input::PollFailed,
            },
            () = sleep_until(deadline), if deadline.is_some() => Input::Tick,
        };
        actions = machine.handle(input, Instant::now());
        trace!(%ip, ?service, polling = machine.is_polling(), "registration step");
    }

    debug!(%ip, ?service, registration = %id, "registration closed");
    let _ = task.env.worker.send(FromTask::Finished { key, id });
}

async fn sleep_until(deadline: Option<Instant>) {
    if let Some(at) = deadline {
        tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await;
    }
}

struct Task {
    key: Key,
    id: RegistrationId,
    env: Env,
    /// The live subscription, if any. Kept until its UNSUBSCRIBE is sent, so dropping
    /// it never blocks the runtime on its `Drop`'s UNSUBSCRIBE.
    subscription: Option<Arc<ManagedSubscription>>,
    /// The last polled state, so only changes are delivered. Reset when polling starts.
    last_polled: Option<EventData>,
    /// A poll's result, held until the machine decides whether to deliver it.
    pending_poll: Option<(Instant, EventData)>,
    parser: ApiEventProcessor,
    gena: Option<JoinHandle<Gena>>,
    /// What `gena` is, for when it panics.
    gena_kind: GenaKind,
    poll: Option<JoinHandle<(Instant, PollingResult<EventData>)>>,
}

impl Task {
    fn perform(&mut self, action: Action, pending_notify: &mut Option<NotificationPayload>) {
        let (ip, service) = self.key;
        match action {
            Action::Subscribe => {
                let client = self.env.client.clone();
                let url = self.env.callback_url.clone();
                self.gena_kind = GenaKind::Subscribe;
                self.gena = Some(tokio::task::spawn_blocking(move || {
                    Gena::Subscribed(
                        client
                            .subscribe_with_timeout(&ip.to_string(), service, &url, GRANT_SECONDS)
                            .map_err(|e| e.to_string()),
                    )
                }));
            }
            Action::Renew(_) => {
                let Some(subscription) = self.subscription.clone() else {
                    return;
                };
                self.gena_kind = GenaKind::Renew;
                self.gena = Some(tokio::task::spawn_blocking(move || {
                    let result = subscription.renew();
                    // 412 is how a speaker that rebooted answers for a SID it forgot.
                    let gone = matches!(result, Err(ApiError::HttpStatus(412)))
                        || subscription.expires_at() <= SystemTime::now();
                    Gena::Renewed(result.map_err(|e| e.to_string()), gone)
                }));
            }
            Action::Unsubscribe(sid) => {
                let subscription = self.subscription.take();
                self.gena_kind = GenaKind::Unsubscribe;
                // Always reports back, even with nothing to unsubscribe, because the
                // machine waits for `Unsubscribed`.
                self.gena = Some(tokio::task::spawn_blocking(move || {
                    if let Some(Err(e)) = subscription.map(|s| s.unsubscribe()) {
                        debug!(%ip, ?service, %sid, error = %e, "UNSUBSCRIBE failed");
                    }
                    Gena::Unsubscribed
                }));
            }
            Action::Bind(sid) => {
                let _ = self.env.worker.send(FromTask::Bind { key: self.key, sid });
            }
            Action::Unbind(sid) => {
                let _ = self.env.worker.send(FromTask::Unbind { sid });
            }
            Action::Deliver => {
                if let Some(payload) = pending_notify.take() {
                    self.deliver_notify(payload);
                }
            }
            Action::StartPolling => {
                self.last_polled = None;
                info!(%ip, ?service, "events are not arriving; polling");
            }
            Action::StopPolling => info!(%ip, ?service, "events are arriving; polling stopped"),
            Action::Poll => {
                let poller = Arc::clone(&self.env.poller);
                self.poll = Some(tokio::spawn(async move {
                    // Stamped before the request: a poll describes the device as of the
                    // request, and stamping on return would make it look one round trip
                    // newer, enough to wrongly supersede a fresher NOTIFY or local write.
                    let observed_at = Instant::now();
                    (observed_at, poller.poll(ip, service).await)
                }));
            }
            Action::DeliverPolled => {
                if let Some((observed_at, state)) = self.pending_poll.take() {
                    self.deliver_polled(observed_at, state);
                }
            }
            Action::ReportSilent => {
                let _ = self.env.worker.send(FromTask::Silent { ip });
            }
        }
    }

    fn gena_panicked(&self, error: &str) -> Gena {
        let error = format!("GENA request panicked: {error}");
        match self.gena_kind {
            GenaKind::Subscribe => Gena::Subscribed(Err(error)),
            GenaKind::Renew => Gena::Renewed(Err(error), false),
            GenaKind::Unsubscribe => Gena::Unsubscribed,
        }
    }

    fn gena_input(&mut self, result: Gena) -> Input {
        let (ip, service) = self.key;
        match result {
            Gena::Subscribed(Ok(subscription)) => {
                let sid = subscription.subscription_id().to_string();
                let renew_in = subscription.renewal_due_in().unwrap_or_default();
                debug!(%ip, ?service, %sid, ?renew_in, "subscribed");
                self.subscription = Some(Arc::new(subscription));
                Input::Subscribed { sid, renew_in }
            }
            Gena::Subscribed(Err(error)) => {
                info!(%ip, ?service, %error, "SUBSCRIBE failed; polling and retrying");
                Input::SubscribeFailed
            }
            Gena::Renewed(Ok(()), _) => {
                let renew_in = self
                    .subscription
                    .as_ref()
                    .and_then(|s| s.renewal_due_in())
                    .unwrap_or_default();
                trace!(%ip, ?service, ?renew_in, "renewed");
                Input::Renewed { renew_in }
            }
            Gena::Renewed(Err(error), gone) => {
                if gone {
                    warn!(%ip, ?service, %error, "subscription lost; resubscribing");
                    // Best effort, off the runtime: a merely expired SID may still be
                    // known to the speaker. Doing it here also marks the subscription
                    // inactive, so dropping it later sends nothing.
                    if let Some(old) = self.subscription.take() {
                        tokio::task::spawn_blocking(move || {
                            let _ = old.unsubscribe();
                        });
                    }
                } else {
                    debug!(%ip, ?service, %error, "RENEW failed; retrying with backoff");
                }
                Input::RenewFailed { gone }
            }
            Gena::Unsubscribed => Input::Unsubscribed,
        }
    }

    /// Hold a poll's result until the machine says whether to deliver it: one that
    /// lands after a NOTIFY stopped polling, or after `Close`, is dropped.
    fn polled(&mut self, observed_at: Instant, result: PollingResult<EventData>) -> Input {
        let (ip, service) = self.key;
        match result {
            Ok(state) => {
                self.pending_poll = Some((observed_at, state));
                Input::Polled
            }
            Err(error) => {
                debug!(%ip, ?service, %error, "poll failed; backing off");
                Input::PollFailed
            }
        }
    }

    /// Deliver a polled state if it differs from the last one delivered.
    fn deliver_polled(&mut self, observed_at: Instant, state: EventData) {
        if self.last_polled.as_ref() == Some(&state) {
            return;
        }
        self.last_polled = Some(state.clone());
        self.send(
            EventSource::PollingDetection {
                poll_interval: self.env.timing.poll_interval,
            },
            state,
            observed_at,
        );
    }

    fn deliver_notify(&self, payload: NotificationPayload) {
        let (ip, service) = self.key;
        let parsed = self
            .parser
            .process_upnp_event(service, &payload.event_xml)
            .map_err(|e| e.to_string())
            .and_then(|data| convert_api_event_data(service, data));
        match parsed {
            // Stamped with the arrival instant: a NOTIFY that queued behind a busy
            // runtime still describes the device as of when it landed.
            Ok(data) => self.send(
                EventSource::UPnPNotification {
                    subscription_id: payload.subscription_id,
                },
                data,
                payload.received_at,
            ),
            Err(error) => warn!(%ip, ?service, %error, "unparsable NOTIFY dropped"),
        }
    }

    fn send(&self, source: EventSource, data: EventData, observed_at: Instant) {
        let (ip, service) = self.key;
        if let EventData::ZoneGroupTopology(topology) = &data {
            let _ = self
                .env
                .worker
                .send(FromTask::BootSeqs(boot_seqs(topology)));
        }
        let event = EnrichedEvent::observed_at(self.id, ip, service, source, data, observed_at);
        // A closed receiver means the consumer is gone; the task ends at its `Close`.
        let _ = self.env.events.send(event);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;

    use sonos_api::services::rendering_control::state::RenderingControlState;

    use super::*;
    use crate::error::PollingError;
    use crate::fake_speaker::{FakeSpeaker, RenewReply, Script};

    const LOCALHOST: &str = "127.0.0.1";
    /// Where nothing answers on port 1400, for tests that only poll: their SUBSCRIBEs
    /// fail fast instead of reaching another test's fake speaker.
    const NOWHERE: &str = "127.0.0.2";
    const VOLUME_NOTIFY: &str = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;&lt;InstanceID val="0"&gt;&lt;Volume channel="Master" val="25"/&gt;&lt;/InstanceID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;

    /// Fast timings, so a test sees fallbacks and retries in well under a second.
    fn fast() -> Timing {
        Timing {
            first_notify: Duration::from_millis(400),
            poll_interval: Duration::from_millis(50),
            poll_max: Duration::from_millis(200),
            retry_base: Duration::from_millis(50),
            retry_max: Duration::from_millis(200),
        }
    }

    fn volume_state(volume: u32) -> EventData {
        EventData::RenderingControl(RenderingControlState {
            master_volume: Some(volume.to_string()),
            master_mute: None,
            lf_volume: None,
            rf_volume: None,
            lf_mute: None,
            rf_mute: None,
            bass: None,
            treble: None,
            loudness: None,
            balance: None,
            other_channels: HashMap::new(),
            home_theater: Default::default(),
        })
    }

    /// When a fake poll was entered and returned, and half-way between.
    #[derive(Clone, Copy)]
    struct PollTiming {
        entered: Instant,
        midpoint: Instant,
        returned: Instant,
    }

    /// A poller that takes `round_trip` and reports a new volume each time, so every
    /// poll is a change.
    fn counting_poller(round_trip: Duration) -> (DeviceStatePoller, Arc<Mutex<Vec<PollTiming>>>) {
        let timings = Arc::new(Mutex::new(Vec::new()));
        let polls = Arc::new(AtomicU32::new(0));
        let recorded = Arc::clone(&timings);
        let poller = DeviceStatePoller::Fake(Box::new(move || {
            let timings = Arc::clone(&recorded);
            let volume = polls.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move {
                let entered = Instant::now();
                tokio::time::sleep(round_trip / 2).await;
                let midpoint = Instant::now();
                tokio::time::sleep(round_trip / 2).await;
                timings.lock().unwrap().push(PollTiming {
                    entered,
                    midpoint,
                    returned: Instant::now(),
                });
                Ok(volume_state(volume))
            })
        }));
        (poller, timings)
    }

    struct Harness {
        inbox: mpsc::UnboundedSender<ToTask>,
        worker: mpsc::UnboundedReceiver<FromTask>,
        events: std::sync::mpsc::Receiver<EnrichedEvent>,
        task: JoinHandle<()>,
    }

    impl Harness {
        fn start(blocked: bool, poller: DeviceStatePoller) -> Self {
            Self::start_at(LOCALHOST, blocked, poller)
        }

        /// Start against `ip`, which only a test holding `SPEAKER_PORT_LOCK` may make
        /// `127.0.0.1`: every registration subscribes, polling or not.
        fn start_at(ip: &str, blocked: bool, poller: DeviceStatePoller) -> Self {
            let (inbox, inbox_rx) = mpsc::unbounded_channel();
            let (worker_tx, worker) = mpsc::unbounded_channel();
            let (events_tx, events) = std::sync::mpsc::channel();
            let env = Env {
                client: SonosClient::new(),
                callback_url: "http://127.0.0.1:9/callback".into(),
                poller: Arc::new(poller),
                events: events_tx,
                worker: worker_tx,
                timing: fast(),
            };
            let key = (ip.parse().unwrap(), Service::RenderingControl);
            let task = tokio::spawn(run(key, RegistrationId::new(7), blocked, env, inbox_rx));
            Self {
                inbox,
                worker,
                events,
                task,
            }
        }

        /// The next message to the worker, within 5 s.
        async fn next_message(&mut self) -> FromTask {
            tokio::time::timeout(Duration::from_secs(5), self.worker.recv())
                .await
                .expect("no message from the task within 5 s")
                .expect("the task dropped its worker sender")
        }

        /// Skip messages until one matches.
        async fn expect_message(&mut self, pred: impl Fn(&FromTask) -> bool) -> FromTask {
            loop {
                let message = self.next_message().await;
                if pred(&message) {
                    return message;
                }
            }
        }

        async fn next_event(&self) -> EnrichedEvent {
            tokio::time::timeout(Duration::from_secs(5), crate::next_event(&self.events))
                .await
                .expect("no event within 5 s")
                .expect("event channel closed")
        }

        fn notify(&self, sid: &str) {
            self.inbox
                .send(ToTask::Notify(NotificationPayload {
                    subscription_id: sid.into(),
                    event_xml: VOLUME_NOTIFY.into(),
                    received_at: Instant::now(),
                }))
                .unwrap();
        }

        /// Close and wait for the task to end.
        async fn close(mut self) -> Vec<FromTask> {
            self.inbox.send(ToTask::Close).unwrap();
            tokio::time::timeout(Duration::from_secs(5), &mut self.task)
                .await
                .expect("the task did not end within 5 s of Close")
                .unwrap();
            let mut rest = Vec::new();
            while let Ok(message) = self.worker.try_recv() {
                rest.push(message);
            }
            rest
        }
    }

    fn is_bind(sid: &'static str) -> impl Fn(&FromTask) -> bool {
        move |m| matches!(m, FromTask::Bind { sid: s, .. } if s == sid)
    }

    fn polled(event: &EnrichedEvent) -> bool {
        matches!(event.event_source, EventSource::PollingDetection { .. })
    }

    macro_rules! speaker_or_skip {
        ($script:expr) => {
            match FakeSpeaker::bind_script($script) {
                Some(speaker) => speaker,
                None => {
                    #[allow(clippy::print_stderr)]
                    {
                        eprintln!("skipped: 127.0.0.1:1400 is in use");
                    }
                    return;
                }
            }
        };
    }

    /// L7: a speaker that refuses the first SUBSCRIBEs is polled meanwhile, and moves
    /// to events once a retried SUBSCRIBE succeeds and its first NOTIFY arrives.
    #[tokio::test]
    async fn a_refused_subscribe_polls_then_retries_into_events() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let mut script = Script::new(&["uuid:late"], 1800, RenewReply::Grant(1800));
        script.refuse_subscribes = 2;
        let speaker = speaker_or_skip!(script);
        let (poller, _) = counting_poller(Duration::ZERO);
        let mut h = Harness::start(false, poller);

        assert!(polled(&h.next_event().await), "polls while unsubscribed");
        h.expect_message(is_bind("uuid:late")).await;
        assert_eq!(
            &speaker.requests()[..3],
            [
                "SUBSCRIBE REFUSED",
                "SUBSCRIBE REFUSED",
                "SUBSCRIBE uuid:late"
            ]
        );

        h.notify("uuid:late");
        let event = loop {
            let event = h.next_event().await;
            if !polled(&event) {
                break event;
            }
        };
        assert!(matches!(
            event.event_source,
            EventSource::UPnPNotification { ref subscription_id } if subscription_id == "uuid:late"
        ));
        // Polling has stopped: nothing more arrives.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(h.events.try_iter().all(|e| !polled(&e)));
        drop(h.close().await);
    }

    /// A speaker that forgot the SID (412 on RENEW) is resubscribed, and the new SID is
    /// routed in place of the old one; polling does not start.
    #[tokio::test]
    async fn a_forgotten_sid_is_resubscribed() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let speaker = speaker_or_skip!(Script::new(
            &["uuid:old", "uuid:new"],
            2,
            RenewReply::PreconditionFailed
        ));
        let (poller, timings) = counting_poller(Duration::ZERO);
        let mut h = Harness::start(false, poller);

        h.expect_message(is_bind("uuid:old")).await;
        h.notify("uuid:old");
        h.next_event().await;
        h.expect_message(|m| matches!(m, FromTask::Unbind { sid } if sid == "uuid:old"))
            .await;
        h.expect_message(is_bind("uuid:new")).await;
        assert!(timings.lock().unwrap().is_empty(), "never polled");
        let requests = speaker.requests();
        assert!(
            requests.contains(&"SUBSCRIBE uuid:new".to_string()),
            "{requests:?}"
        );
        // Let the best-effort UNSUBSCRIBE of the forgotten SID land before the port
        // lock is released, or it reaches the next test's speaker.
        assert!(
            speaker
                .wait_for(Duration::from_secs(5), |r| r == "UNSUBSCRIBE uuid:old")
                .await
        );
        // The SUBSCRIBE and one RENEW. The 412 itself must trigger the resubscribe:
        // with a 2 s grant, a RENEW retried after backoff would also find the
        // subscription expired and resubscribe, one request later.
        let old = speaker.requests();
        let old = old.iter().filter(|r| *r == "SUBSCRIBE uuid:old").count();
        assert_eq!(old, 2, "{:?}", speaker.requests());
        drop(h.close().await);
    }

    /// If the resubscribe fails too, the registration polls.
    #[tokio::test]
    async fn a_failed_resubscribe_polls() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let speaker = speaker_or_skip!(Script::new(
            &["uuid:old"],
            2,
            RenewReply::PreconditionFailed
        ));
        let (poller, _) = counting_poller(Duration::ZERO);
        let mut h = Harness::start(false, poller);

        h.expect_message(is_bind("uuid:old")).await;
        h.notify("uuid:old");
        assert!(!polled(&h.next_event().await));
        assert!(
            polled(&h.next_event().await),
            "polls once the resubscribe fails"
        );
        // Let the best-effort UNSUBSCRIBE of the forgotten SID land before the port
        // lock is released, or it reaches the next test's speaker.
        assert!(
            speaker
                .wait_for(Duration::from_secs(5), |r| r == "UNSUBSCRIBE uuid:old")
                .await
        );
        drop(h.close().await);
    }

    /// A short grant is renewed at half its length, on the speaker's own clock.
    #[tokio::test]
    async fn a_short_grant_renews_at_half_its_length() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let speaker = speaker_or_skip!(Script::new(&["uuid:short"], 4, RenewReply::Grant(4)));
        let (poller, _) = counting_poller(Duration::ZERO);
        let mut h = Harness::start(false, poller);
        h.expect_message(is_bind("uuid:short")).await;
        h.notify("uuid:short");

        let deadline = Instant::now() + Duration::from_secs(5);
        while speaker.requests().len() < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let timed = speaker.timed_requests();
        assert_eq!(timed.len(), 2, "one SUBSCRIBE, one RENEW: {timed:?}");
        let gap = timed[1].0 - timed[0].0;
        assert!(
            gap >= Duration::from_millis(1800) && gap < Duration::from_secs(3),
            "renewed {gap:?} after subscribing, expected about 2 s"
        );
        drop(h.close().await);
    }

    /// L1, end to end: after a first NOTIFY, silence is not a reason to poll; without
    /// one, the device is reported and polled.
    #[tokio::test]
    async fn silence_polls_only_before_the_first_notify() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let _speaker = speaker_or_skip!(Script::new(
            &["uuid:heard", "uuid:silent"],
            1800,
            RenewReply::Grant(1800)
        ));

        let (poller, timings) = counting_poller(Duration::ZERO);
        let mut heard = Harness::start(false, poller);
        heard.expect_message(is_bind("uuid:heard")).await;
        heard.notify("uuid:heard");
        tokio::time::sleep(fast().first_notify * 2).await;
        assert!(timings.lock().unwrap().is_empty(), "an idle speaker polled");
        let rest = heard.close().await;
        assert!(!rest.iter().any(|m| matches!(m, FromTask::Silent { .. })));

        let (poller, _) = counting_poller(Duration::ZERO);
        let mut silent = Harness::start(false, poller);
        silent.expect_message(is_bind("uuid:silent")).await;
        silent
            .expect_message(|m| matches!(m, FromTask::Silent { .. }))
            .await;
        assert!(polled(&silent.next_event().await));
        drop(silent.close().await);
    }

    /// A RENEW that fails without meaning the SID is gone (a 500) is retried after a
    /// growing backoff, not hammered, and does not poll: the subscription may well
    /// still be live.
    #[tokio::test]
    async fn a_failed_renewal_backs_off_without_polling() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let speaker = speaker_or_skip!(Script::new(&["uuid:flaky"], 2, RenewReply::ServerError));
        let (poller, timings) = counting_poller(Duration::ZERO);
        let mut h = Harness::start(false, poller);
        h.expect_message(is_bind("uuid:flaky")).await;
        h.notify("uuid:flaky");

        // The SUBSCRIBE, then RENEWs at 1 s and after 50, 100 and 200 ms backoffs.
        // Only this registration's requests: a straggler from an earlier test (a late
        // best-effort UNSUBSCRIBE) can reach the port too.
        let ours = || -> Vec<Instant> {
            speaker
                .timed_requests()
                .into_iter()
                .filter(|(_, r)| r == "SUBSCRIBE uuid:flaky")
                .map(|(t, _)| t)
                .collect()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while ours().len() < 5 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let at = ours();
        assert!(at.len() >= 5, "{:?}", speaker.requests());
        let gaps: Vec<Duration> = at.windows(2).skip(1).map(|w| w[1] - w[0]).collect();
        assert!(
            gaps[0] >= Duration::from_millis(50) && gaps[1] >= Duration::from_millis(100),
            "retries must back off: {gaps:?}"
        );
        assert!(gaps[1] > gaps[0] && gaps[2] > gaps[1], "and grow: {gaps:?}");
        assert!(timings.lock().unwrap().is_empty(), "never polled");
        drop(h.close().await);
    }

    #[tokio::test]
    async fn close_unbinds_and_unsubscribes() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let speaker = speaker_or_skip!(Script::new(&["uuid:bye"], 1800, RenewReply::Grant(1800)));
        let (poller, _) = counting_poller(Duration::ZERO);
        let mut h = Harness::start(false, poller);
        h.expect_message(is_bind("uuid:bye")).await;

        let rest = h.close().await;
        assert!(matches!(&rest[0], FromTask::Unbind { sid } if sid == "uuid:bye"));
        assert!(matches!(rest.last(), Some(FromTask::Finished { .. })));
        assert_eq!(
            speaker.requests(),
            ["SUBSCRIBE uuid:bye", "UNSUBSCRIBE uuid:bye"]
        );
    }

    /// A SUBSCRIBE stalled at `Close` holds the task open until it returns, and a
    /// failed one leaves nothing to undo.
    #[tokio::test]
    async fn close_waits_out_a_stalled_subscribe() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let mut script = Script::new(&[], 1800, RenewReply::Grant(1800));
        script.stall = Some("");
        let speaker = speaker_or_skip!(script);
        let (poller, _) = counting_poller(Duration::ZERO);
        let h = Harness::start(false, poller);

        assert!(
            speaker
                .wait_for(Duration::from_secs(5), |r| r.starts_with("STALLED"))
                .await
        );
        h.inbox.send(ToTask::Close).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!h.task.is_finished(), "ended with a SUBSCRIBE still out");
        speaker.release();
        drop(h.close().await);
    }

    /// A polled event is stamped before its request, and each poll with its own
    /// instant: a slow poll must not overwrite a value observed during its round trip
    /// ("volume snaps back"), and a later poll must still overwrite an earlier one.
    #[tokio::test]
    async fn polled_events_are_stamped_before_their_request() {
        let (poller, timings) = counting_poller(Duration::from_millis(200));
        let h = Harness::start_at(NOWHERE, true, poller);

        let first = h.next_event().await;
        let competing = Instant::now();
        let second = h.next_event().await;
        let t = timings.lock().unwrap()[0];
        assert!(first.observed_at <= t.entered, "stamped after the request");
        assert!(
            first.observed_at < t.midpoint,
            "would overwrite a fresher value"
        );
        assert!(first.observed_at < t.returned);
        assert!(
            second.observed_at > competing,
            "a later poll must still win"
        );
        assert!(second.observed_at > first.observed_at);
        h.task.abort();
    }

    /// A poll still in flight when a NOTIFY stops polling is dropped, not delivered
    /// after the NOTIFY.
    #[tokio::test]
    async fn a_poll_that_lands_after_events_resume_is_dropped() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let _speaker = speaker_or_skip!(Script::new(&["uuid:x"], 1800, RenewReply::Grant(1800)));
        // Blocked: polling from the start, first poll at 50 ms, back at 350 ms.
        let (poller, timings) = counting_poller(Duration::from_millis(300));
        let mut h = Harness::start(true, poller);
        h.expect_message(is_bind("uuid:x")).await;
        tokio::time::sleep(Duration::from_millis(150)).await; // the poll is out
        h.notify("uuid:x");

        tokio::time::sleep(Duration::from_millis(500)).await; // and has landed
        assert_eq!(
            timings.lock().unwrap().len(),
            1,
            "exactly one poll returned"
        );
        let sources: Vec<bool> = h.events.try_iter().map(|e| polled(&e)).collect();
        assert_eq!(sources, [false], "only the NOTIFY is delivered");
        drop(h.close().await);
    }

    /// L2: polling outlasts a long run of failures and delivers once the speaker
    /// answers.
    #[tokio::test]
    async fn polling_survives_a_long_run_of_failures() {
        const FAILURES: u32 = 8;
        let polls = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&polls);
        let poller = DeviceStatePoller::Fake(Box::new(move || {
            let n = counter.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move {
                if n < FAILURES {
                    Err(PollingError::Network("speaker unreachable".into()))
                } else {
                    Ok(volume_state(1))
                }
            })
        }));
        let h = Harness::start_at(NOWHERE, true, poller);
        assert!(polled(&h.next_event().await));
        assert_eq!(polls.load(Ordering::Relaxed), FAILURES + 1);
        h.task.abort();
    }

    /// L6: the SUBSCRIBE asks for a 300 s grant, so a speaker that reboots and forgets
    /// the SID is found by a RENEW within 150 s.
    #[tokio::test]
    async fn subscribes_with_a_short_grant() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let speaker = speaker_or_skip!(Script::new(&["uuid:grant"], 300, RenewReply::Grant(300)));
        let (poller, _) = counting_poller(Duration::ZERO);
        let mut h = Harness::start(false, poller);
        h.expect_message(is_bind("uuid:grant")).await;
        assert_eq!(speaker.requested_timeout().as_deref(), Some("Second-300"));
        drop(h.close().await);
    }

    /// L6: a topology event, polled here, reports every member's address and BootSeq
    /// to the worker, which is how a restart is noticed.
    #[tokio::test]
    async fn a_topology_event_reports_boot_seqs() {
        use sonos_api::services::zone_group_topology::events::{
            NetworkInfo, ZoneGroupInfo, ZoneGroupMemberInfo,
        };
        let member = |location: &str, boot_seq| ZoneGroupMemberInfo {
            uuid: format!("RINCON_{boot_seq}"),
            location: location.into(),
            zone_name: "Room".into(),
            software_version: "92.0".into(),
            boot_seq,
            network_info: NetworkInfo::default(),
            satellites: Vec::new(),
        };
        let topology = ZoneGroupTopologyState {
            zone_groups: vec![ZoneGroupInfo {
                coordinator: "RINCON_42".into(),
                id: "RINCON_42:1".into(),
                members: vec![
                    member("http://192.168.1.20:1400/xml/device_description.xml", 42),
                    member("http://[fe80::1]:1400/xml/device_description.xml", 7),
                    member("not a url", 9),
                ],
            }],
        };
        let poller = DeviceStatePoller::Fake(Box::new(move || {
            let topology = topology.clone();
            Box::pin(async move { Ok(EventData::ZoneGroupTopology(topology)) })
        }));
        let mut h = Harness::start_at(NOWHERE, true, poller);
        let message = h
            .expect_message(|m| matches!(m, FromTask::BootSeqs(_)))
            .await;
        let FromTask::BootSeqs(reports) = message else {
            unreachable!()
        };
        assert_eq!(
            reports,
            [
                ("192.168.1.20".parse().unwrap(), 42),
                ("fe80::1".parse().unwrap(), 7),
            ]
        );
        h.task.abort();
    }
}
