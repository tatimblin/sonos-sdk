//! Decides when a registration needs polling because its UPnP events cannot reach us.
//!
//! A Sonos speaker sends a NOTIFY only when state changes, so a healthy idle speaker is
//! silent for as long as nothing happens. Silence alone therefore proves nothing, and
//! polling starts only on hard evidence that events cannot be delivered:
//!
//! - **No first NOTIFY.** UPnP sends an initial NOTIFY carrying the full state right after
//!   every SUBSCRIBE (in practice within about 100 ms). A subscription whose current SID
//!   has had none within `first_event_timeout` of its SUBSCRIBE (or resubscribe) cannot
//!   deliver events: a firewall, or a callback URL the speaker cannot reach.
//! - **Subscription lost.** The subscription expired, or the speaker forgot it, and the
//!   resubscribe failed ([`EventDetector::subscription_lost`]).
//! - **Known firewall.** The device's firewall detection already concluded `Blocked`,
//!   so a new registration polls at once ([`EventDetector::evaluate_firewall_status`]).
//!
//! Once a NOTIFY has arrived for the current SID, later silence is idleness and never
//! starts polling. A resubscribe issues a new SID, so it re-arms the first-NOTIFY check
//! ([`EventDetector::resubscribed`]). Any NOTIFY ends polling.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, RwLock};

use crate::firewall::{FirewallDetectionCoordinator, FirewallStatus};
use tracing::debug;

use crate::registry::{RegistrationId, SpeakerServicePair};

/// Why polling was activated for a registration
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PollingReason {
    /// Firewall detection concluded that events from this device never arrive
    FirewallBlocked,
    /// The current subscription got no NOTIFY within `first_event_timeout` of its SUBSCRIBE
    NoFirstEvent,
    /// The subscription expired or was forgotten, and resubscribing failed
    SubscriptionLost,
}

/// Whether a registration's current subscription has shown it can deliver events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Delivery {
    /// The current SID was created at this instant and no NOTIFY for it has arrived yet.
    AwaitingFirstEvent(Instant),
    /// A NOTIFY arrived for the current SID. Silence from here on is idleness.
    Confirmed,
    /// The subscription is gone and resubscribing failed.
    Lost,
}

/// A single monitored registration combining delivery state, pair, and polling state
struct MonitoredRegistration {
    delivery: Delivery,
    pair: SpeakerServicePair,
    /// `Some(reason)` while polling fallback is active for this registration,
    /// `None` while UPnP events are believed to be working.
    ///
    /// This is both the "don't ask for polling twice" guard and the signal that
    /// a `PollingAction::Stop` is owed once events resume.
    polling_reason: Option<PollingReason>,
    /// Polling starts that failed in a row (e.g. the concurrency cap was full).
    polling_start_failures: u32,
    /// After a failed start, the check waits until this instant before asking again,
    /// so a full cap isn't re-requested on every check.
    retry_polling_after: Option<Instant>,
}

impl MonitoredRegistration {
    /// Why this registration should start polling as of `now`, if it should.
    fn polling_due(&self, now: Instant, first_event_timeout: Duration) -> Option<PollingReason> {
        if self.polling_reason.is_some() || self.retry_polling_after.is_some_and(|at| now < at) {
            return None;
        }
        match self.delivery {
            Delivery::AwaitingFirstEvent(since)
                if now.saturating_duration_since(since) > first_event_timeout =>
            {
                Some(PollingReason::NoFirstEvent)
            }
            Delivery::Lost => Some(PollingReason::SubscriptionLost),
            Delivery::AwaitingFirstEvent(_) | Delivery::Confirmed => None,
        }
    }
}

/// Longest wait between polling start attempts for one registration.
const MAX_POLLING_RETRY_BACKOFF: Duration = Duration::from_secs(600);

/// How long to wait before retrying after the `failures`-th failed start in a
/// row: one `first_event_timeout`, doubling, capped at [`MAX_POLLING_RETRY_BACKOFF`].
fn polling_retry_backoff(first_event_timeout: Duration, failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    first_event_timeout
        .saturating_mul(1 << doublings)
        .min(MAX_POLLING_RETRY_BACKOFF)
}

/// Watches each registration's event delivery and requests polling when it fails
pub(crate) struct EventDetector {
    /// All monitored registrations in a single map
    registrations: RwLock<HashMap<RegistrationId, MonitoredRegistration>>,

    /// How long after a (re)SUBSCRIBE the first NOTIFY may take before the
    /// subscription is judged unable to deliver events
    first_event_timeout: Duration,

    /// Integration with firewall detection coordinator
    firewall_coordinator: Option<Arc<FirewallDetectionCoordinator>>,

    /// Sender for requesting polling activation
    polling_request_sender: Option<mpsc::UnboundedSender<PollingRequest>>,
}

/// Request to activate or deactivate polling for a registration
#[derive(Debug)]
pub(crate) struct PollingRequest {
    pub(crate) registration_id: RegistrationId,
    pub(crate) speaker_service_pair: SpeakerServicePair,
    pub(crate) action: PollingAction,
    pub(crate) reason: PollingReason,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum PollingAction {
    Start,
    Stop,
}

impl EventDetector {
    /// Create a new EventDetector
    pub(crate) fn new(first_event_timeout: Duration) -> Self {
        Self {
            registrations: RwLock::new(HashMap::new()),
            first_event_timeout,
            firewall_coordinator: None,
            polling_request_sender: None,
        }
    }

    /// Set the firewall coordinator (must be called during initialization)
    pub(crate) fn set_firewall_coordinator(
        &mut self,
        coordinator: Arc<FirewallDetectionCoordinator>,
    ) {
        self.firewall_coordinator = Some(coordinator);
    }

    /// Set the polling request sender
    pub(crate) fn set_polling_request_sender(
        &mut self,
        sender: mpsc::UnboundedSender<PollingRequest>,
    ) {
        self.polling_request_sender = Some(sender);
    }

    /// Record that a UPnP event was received for a registration.
    ///
    /// This is the delivery signal: it confirms the current subscription works, which is
    /// what keeps the first-NOTIFY check from concluding events cannot reach us. It
    /// **must** be called for every UPnP notification: without it no registration ever
    /// leaves `AwaitingFirstEvent`, and every one falls back to polling on top of healthy
    /// event delivery.
    ///
    /// If polling is currently active for this registration, receiving an event
    /// means UPnP has recovered, so a `PollingAction::Stop` request is emitted and
    /// the registration returns to event-driven monitoring.
    pub(crate) async fn record_event(&self, registration_id: RegistrationId) {
        // Take the stop request out under the lock, send it after releasing.
        let stop_request = {
            let mut registrations = self.registrations.write().await;
            let Some(reg) = registrations.get_mut(&registration_id) else {
                return;
            };
            reg.delivery = Delivery::Confirmed;
            // Events are flowing, so any earlier polling start failures are moot.
            reg.polling_start_failures = 0;
            reg.retry_polling_after = None;

            reg.polling_reason.take().map(|reason| PollingRequest {
                registration_id,
                speaker_service_pair: reg.pair.clone(),
                action: PollingAction::Stop,
                reason,
            })
        };

        if let Some(request) = stop_request {
            if let Some(sender) = &self.polling_request_sender {
                if sender.send(request).is_ok() {
                    debug!(
                        registration_id = %registration_id,
                        "UPnP events resumed, sent request to stop polling"
                    );
                }
            }
        }
    }

    /// Record that a registration's subscription was replaced by a new SID.
    ///
    /// Re-arms the first-NOTIFY check: the speaker sends the new SID its own initial
    /// NOTIFY, and if none arrives the new subscription cannot deliver events however
    /// well the old one did. Must be called before the new SID is routed, or that
    /// initial NOTIFY could be recorded first and then overwritten here.
    ///
    /// Leaves any active polling running; the new SID's first NOTIFY stops it.
    pub(crate) async fn resubscribed(&self, registration_id: RegistrationId) {
        let mut registrations = self.registrations.write().await;
        if let Some(reg) = registrations.get_mut(&registration_id) {
            reg.delivery = Delivery::AwaitingFirstEvent(Instant::now());
        }
    }

    /// Record that a registration's subscription is gone: it expired or the speaker
    /// forgot it, and resubscribing failed. The next check requests polling.
    ///
    /// The subscription manager keeps retrying the resubscribe; once one succeeds,
    /// [`Self::resubscribed`] re-arms the first-NOTIFY check and that SID's first NOTIFY
    /// stops polling.
    pub(crate) async fn subscription_lost(&self, registration_id: RegistrationId) {
        let mut registrations = self.registrations.write().await;
        if let Some(reg) = registrations.get_mut(&registration_id) {
            reg.delivery = Delivery::Lost;
        }
    }

    /// Mark polling as active for a registration without going through the
    /// check (e.g. polling started eagerly from firewall detection).
    ///
    /// Recording this is what makes the later `PollingAction::Stop` possible —
    /// otherwise the detector has no idea the registration is polling and would
    /// never emit a stop when events resume.
    pub(crate) async fn mark_polling_active(
        &self,
        registration_id: RegistrationId,
        reason: PollingReason,
    ) {
        let mut registrations = self.registrations.write().await;
        if let Some(reg) = registrations.get_mut(&registration_id) {
            reg.polling_reason = Some(reason);
        }
    }

    /// Record that a requested polling start failed, and back off before the check
    /// asks again.
    ///
    /// Clears the polling marker (so a later attempt is possible; left set, it would
    /// suppress the check for the registration forever), but also delays that attempt:
    /// without the delay a full concurrency cap was re-requested on every check for
    /// every registration over the cap. Returns how many starts have now failed in a
    /// row, so the caller can report the first one loudly and the retries quietly; 0 if
    /// the registration is gone.
    pub(crate) async fn polling_start_failed(&self, registration_id: RegistrationId) -> u32 {
        let mut registrations = self.registrations.write().await;
        let Some(reg) = registrations.get_mut(&registration_id) else {
            return 0;
        };
        reg.polling_reason = None;
        reg.polling_start_failures = reg.polling_start_failures.saturating_add(1);
        reg.retry_polling_after = Some(
            Instant::now()
                + polling_retry_backoff(self.first_event_timeout, reg.polling_start_failures),
        );
        reg.polling_start_failures
    }

    /// Record that polling started, ending any run of failed starts.
    pub(crate) async fn polling_started(&self, registration_id: RegistrationId) {
        let mut registrations = self.registrations.write().await;
        if let Some(reg) = registrations.get_mut(&registration_id) {
            reg.polling_start_failures = 0;
            reg.retry_polling_after = None;
        }
    }

    /// Evaluate firewall status and make immediate polling decision
    pub(crate) async fn evaluate_firewall_status(
        &self,
        registration_id: RegistrationId,
        pair: &SpeakerServicePair,
    ) -> Option<PollingRequest> {
        let firewall_coordinator = self.firewall_coordinator.as_ref()?;
        match firewall_coordinator
            .get_device_status(pair.speaker_ip)
            .await
        {
            FirewallStatus::Blocked => Some(PollingRequest {
                registration_id,
                speaker_service_pair: pair.clone(),
                action: PollingAction::Start,
                reason: PollingReason::FirewallBlocked,
            }),
            // Accessible, or still undecided: the first-NOTIFY check covers it.
            FirewallStatus::Accessible | FirewallStatus::Unknown => None,
        }
    }

    /// Request polling for every registration that needs it as of `now`.
    ///
    /// The monitor calls this on every tick with the current time. Tests pass a later
    /// `now` to stand in for time passing.
    async fn check(&self, now: Instant) {
        let Some(sender) = &self.polling_request_sender else {
            return;
        };
        // Decide and mark under one lock, so a request is never sent twice.
        let mut regs = self.registrations.write().await;
        for (registration_id, reg) in regs.iter_mut() {
            let Some(reason) = reg.polling_due(now, self.first_event_timeout) else {
                continue;
            };
            let request = PollingRequest {
                registration_id: *registration_id,
                speaker_service_pair: reg.pair.clone(),
                action: PollingAction::Start,
                reason,
            };
            if sender.send(request).is_ok() {
                // Mark as activated to avoid duplicate requests, and to record that
                // a Stop is owed once events resume.
                reg.polling_reason = Some(reason);
                debug!(
                    registration_id = %registration_id,
                    ?reason,
                    "UPnP events cannot be delivered, sent polling request"
                );
            }
        }
    }

    /// Start checking registrations periodically: every third of `first_event_timeout`,
    /// at least once a second. Returns the JoinHandle for the spawned task.
    pub(crate) fn start_monitoring(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let detector = Arc::clone(self);
        let check_interval = (self.first_event_timeout / 3).max(Duration::from_secs(1));

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(check_interval);
            loop {
                interval.tick().await;
                detector.check(Instant::now()).await;
            }
        })
    }

    /// Register a new subscription for monitoring with its speaker/service pair.
    ///
    /// Must be called before the subscription's SID is routed, so its initial NOTIFY
    /// finds the registration here.
    pub(crate) async fn register_subscription(
        &self,
        registration_id: RegistrationId,
        pair: SpeakerServicePair,
    ) {
        let mut registrations = self.registrations.write().await;
        registrations.insert(
            registration_id,
            MonitoredRegistration {
                delivery: Delivery::AwaitingFirstEvent(Instant::now()),
                pair,
                polling_reason: None,
                polling_start_failures: 0,
                retry_polling_after: None,
            },
        );
    }

    /// Unregister a subscription from monitoring
    pub(crate) async fn unregister_subscription(&self, registration_id: RegistrationId) {
        let mut registrations = self.registrations.write().await;
        registrations.remove(&registration_id);
    }

    /// Run one check as if `elapsed` had passed since now. Test-only: lets tests
    /// see what the monitor would do later without a load-sensitive real sleep.
    #[cfg(test)]
    pub(crate) async fn check_after_for_test(&self, elapsed: Duration) {
        self.check(Instant::now() + elapsed).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(15);
    const LATER: Duration = Duration::from_secs(3600);

    /// A detector with a polling-request receiver, plus one registration in it.
    async fn detector_with_registration() -> (
        EventDetector,
        mpsc::UnboundedReceiver<PollingRequest>,
        RegistrationId,
    ) {
        let mut detector = EventDetector::new(TIMEOUT);
        let (sender, receiver) = mpsc::unbounded_channel();
        detector.set_polling_request_sender(sender);
        let registration_id = RegistrationId::new(7);
        let pair = SpeakerServicePair::new(
            "192.168.1.100".parse().unwrap(),
            sonos_api::Service::AVTransport,
        );
        detector.register_subscription(registration_id, pair).await;
        (detector, receiver, registration_id)
    }

    fn expect_start(receiver: &mut mpsc::UnboundedReceiver<PollingRequest>, reason: PollingReason) {
        let request = receiver.try_recv().expect("expected a Start request");
        assert!(matches!(request.action, PollingAction::Start));
        assert_eq!(request.reason, reason);
    }

    #[tokio::test]
    async fn test_register_and_unregister() {
        let (detector, _receiver, registration_id) = detector_with_registration().await;
        assert!(detector
            .registrations
            .read()
            .await
            .contains_key(&registration_id));

        detector.unregister_subscription(registration_id).await;
        assert!(detector.registrations.read().await.is_empty());
    }

    /// A subscription whose first NOTIFY never comes cannot deliver events (a
    /// firewall, or an unreachable callback URL), so it falls back to polling once
    /// the wait is over, and only then.
    #[tokio::test]
    async fn test_no_first_event_starts_polling() {
        let (detector, mut receiver, _) = detector_with_registration().await;

        detector.check(Instant::now()).await;
        assert!(receiver.try_recv().is_err(), "polled inside the wait");

        detector.check_after_for_test(TIMEOUT * 2).await;
        expect_start(&mut receiver, PollingReason::NoFirstEvent);

        // Not requested twice.
        detector.check_after_for_test(LATER).await;
        assert!(receiver.try_recv().is_err(), "Start must not repeat");
    }

    /// The headline regression: Sonos sends a NOTIFY only on change, so once one
    /// has arrived, any amount of silence is a healthy idle speaker. Timing out on
    /// time since the last event sent every idle speaker to polling 30 s after
    /// startup, and flapped it back on each change.
    #[tokio::test]
    async fn test_idle_after_first_event_never_polls() {
        let (detector, mut receiver, registration_id) = detector_with_registration().await;
        detector.record_event(registration_id).await;

        detector.check_after_for_test(LATER).await;
        assert!(
            receiver.try_recv().is_err(),
            "an idle speaker that has delivered events must not fall back to polling"
        );
    }

    /// A resubscribe issues a new SID, which must deliver its own first NOTIFY: a
    /// working old SID says nothing about the new one.
    #[tokio::test]
    async fn test_resubscribe_rearms_first_event_check() {
        let (detector, mut receiver, registration_id) = detector_with_registration().await;
        detector.record_event(registration_id).await;

        detector.resubscribed(registration_id).await;
        detector.check(Instant::now()).await;
        assert!(receiver.try_recv().is_err(), "polled inside the wait");
        detector.check_after_for_test(TIMEOUT * 2).await;
        expect_start(&mut receiver, PollingReason::NoFirstEvent);

        // The new SID's first NOTIFY stops it.
        detector.record_event(registration_id).await;
        let stop = receiver.try_recv().expect("expected a Stop");
        assert!(matches!(stop.action, PollingAction::Stop));
    }

    /// A lost subscription polls at once, without waiting out any timeout, and an
    /// event (from a later resubscribe) stops it.
    #[tokio::test]
    async fn test_lost_subscription_polls_until_events_resume() {
        let (detector, mut receiver, registration_id) = detector_with_registration().await;
        detector.record_event(registration_id).await;

        detector.subscription_lost(registration_id).await;
        detector.check(Instant::now()).await;
        expect_start(&mut receiver, PollingReason::SubscriptionLost);

        detector.record_event(registration_id).await;
        let stop = receiver.try_recv().expect("expected a Stop");
        assert!(matches!(stop.action, PollingAction::Stop));
        assert_eq!(stop.reason, PollingReason::SubscriptionLost);
    }

    /// The monitor task runs the check on its own, from its first (immediate) tick.
    #[tokio::test]
    async fn test_monitor_runs_the_check() {
        let mut detector = EventDetector::new(TIMEOUT);
        let (sender, mut receiver) = mpsc::unbounded_channel();
        detector.set_polling_request_sender(sender);
        let detector = Arc::new(detector);
        let registration_id = RegistrationId::new(3);
        let pair = SpeakerServicePair::new(
            "192.168.1.100".parse().unwrap(),
            sonos_api::Service::RenderingControl,
        );
        detector.register_subscription(registration_id, pair).await;
        detector.subscription_lost(registration_id).await;

        let monitor = detector.start_monitoring();
        let request = tokio::time::timeout(Duration::from_secs(2), receiver.recv())
            .await
            .expect("the monitor should check at once")
            .expect("channel open");
        monitor.abort();
        assert_eq!(request.registration_id, registration_id);
        assert_eq!(request.reason, PollingReason::SubscriptionLost);
    }

    #[test]
    fn test_polling_retry_backoff_doubles_up_to_the_cap() {
        let timeout = Duration::from_secs(30);
        let waits: Vec<u64> = (1..=7)
            .map(|n| polling_retry_backoff(timeout, n).as_secs())
            .collect();
        assert_eq!(waits, vec![30, 60, 120, 240, 480, 600, 600]);
        // No overflow however long the run gets.
        assert_eq!(
            polling_retry_backoff(timeout, u32::MAX),
            MAX_POLLING_RETRY_BACKOFF
        );
    }

    /// A failed start must not be re-requested on the next check. With the
    /// concurrency cap full, that used to repeat on every check for every
    /// registration over the cap, logging an error each time.
    #[tokio::test]
    async fn test_failed_polling_start_backs_off_before_asking_again() {
        let (detector, mut receiver, registration_id) = detector_with_registration().await;

        // A lost subscription is due for polling at once, so only the backoff can
        // hold the request back. Its start fails, as the broker reports when
        // `start_polling` does.
        detector.subscription_lost(registration_id).await;
        detector
            .mark_polling_active(registration_id, PollingReason::SubscriptionLost)
            .await;
        assert_eq!(detector.polling_start_failed(registration_id).await, 1);

        detector.check(Instant::now()).await;
        assert!(
            receiver.try_recv().is_err(),
            "re-requested polling inside the backoff"
        );
        // Once the backoff is over it asks again.
        detector.check_after_for_test(TIMEOUT * 2).await;
        expect_start(&mut receiver, PollingReason::SubscriptionLost);

        // Consecutive failures count up; a successful start or an event resets.
        assert_eq!(detector.polling_start_failed(registration_id).await, 2);
        detector.polling_started(registration_id).await;
        assert_eq!(detector.polling_start_failed(registration_id).await, 1);
        detector.record_event(registration_id).await;
        {
            let regs = detector.registrations.read().await;
            let reg = &regs[&registration_id];
            assert_eq!(reg.polling_start_failures, 0);
            assert!(reg.retry_polling_after.is_none());
        }

        // An unknown registration reports no failures.
        assert_eq!(
            detector
                .polling_start_failed(RegistrationId::new(404))
                .await,
            0
        );
    }

    /// Once a registration has fallen back to polling, a resumed UPnP event must
    /// emit `PollingAction::Stop`. Before this existed, `Stop` was never
    /// constructed anywhere in the crate and a registration polled forever.
    #[tokio::test]
    async fn test_stop_emitted_when_events_resume_during_polling() {
        let (detector, mut receiver, registration_id) = detector_with_registration().await;

        // A healthy (non-polling) registration must not emit anything on an event.
        detector.record_event(registration_id).await;
        assert!(
            receiver.try_recv().is_err(),
            "no polling request expected while UPnP is already healthy"
        );

        // Simulate the fallback having been activated.
        detector
            .mark_polling_active(registration_id, PollingReason::FirewallBlocked)
            .await;

        // UPnP events resume -> Stop, carrying the reason polling began.
        detector.record_event(registration_id).await;
        let request = receiver.try_recv().expect("expected a Stop request");
        assert_eq!(request.registration_id, registration_id);
        assert!(matches!(request.action, PollingAction::Stop));
        assert_eq!(request.reason, PollingReason::FirewallBlocked);

        // Polling state is cleared, so no duplicate Stop is emitted for the next event.
        detector.record_event(registration_id).await;
        assert!(receiver.try_recv().is_err(), "Stop must not repeat");
    }
}
