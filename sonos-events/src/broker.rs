//! Main EventBroker implementation
//!
//! This is the central component that integrates all other components and provides
//! the primary user interface for the sonos-stream crate. It coordinates subscription
//! management, event processing, polling, and firewall detection.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use crate::callback::{CallbackServer, EventRouter};
use crate::firewall::FirewallDetectionCoordinator;
use sonos_api::Service;

use crate::config::BrokerConfig;
use crate::error::{BrokerError, BrokerResult};
use crate::events::{iterator::EventIterator, processor::EventProcessor, types::EnrichedEvent};
use crate::polling::scheduler::PollingScheduler;
use crate::registry::{RegistrationId, SpeakerServicePair, SpeakerServiceRegistry};
use crate::subscription::{
    event_detector::{EventDetector, PollingAction, PollingRequest},
    manager::SubscriptionManager,
};

/// The shortest the renewal loop sleeps between checks.
///
/// A subscription whose renewal failed stays due, so without a floor the loop would
/// spin on it. A failed RENEW, and a failed resubscribe, are retried once per floor.
const RENEWAL_CHECK_FLOOR: Duration = Duration::from_secs(2);

/// How long the renewal loop sleeps before its next check.
///
/// `next_due` is how long until the earliest active subscription is due for renewal
/// (`None` when there is none). The wait is clamped to `[RENEWAL_CHECK_FLOOR, ceiling]`.
/// The ceiling is `BrokerConfig::renewal_threshold / 2` and also covers the case of no
/// subscriptions. If `ceiling` is below the floor, the floor wins.
fn renewal_check_wait(next_due: Option<Duration>, ceiling: Duration) -> Duration {
    let ceiling = ceiling.max(RENEWAL_CHECK_FLOOR);
    next_due
        .unwrap_or(ceiling)
        .clamp(RENEWAL_CHECK_FLOOR, ceiling)
}

/// Registers speaker/service pairs and streams their events, from UPnP NOTIFYs when
/// they arrive and from polling when they do not.
///
/// Dropping the broker stops it: its background tasks and polling tasks are aborted
/// and the callback server shuts down. Every subscription still held is dropped as the
/// runtime reaps those tasks, and `sonos_api::ManagedSubscription`'s `Drop` sends its
/// UNSUBSCRIBE, blocking the runtime thread for that request. Unregister first to
/// UNSUBSCRIBE off the runtime thread. The [`EventIterator`] ends once the events
/// already queued have been delivered.
pub(crate) struct EventBroker {
    /// Speaker/service registration registry
    registry: Arc<SpeakerServiceRegistry>,

    /// Subscription lifecycle manager
    subscription_manager: Arc<SubscriptionManager>,

    /// Callback server for receiving UPnP events. Shut down when the broker drops.
    callback_server: CallbackServer,

    /// The callback server's router, where each subscription's SID is registered
    event_router: Arc<EventRouter>,

    /// Per-device firewall detection coordinator
    firewall_coordinator: Arc<FirewallDetectionCoordinator>,

    /// Event activity detector
    event_detector: Arc<EventDetector>,

    /// Polling scheduler
    polling_scheduler: Arc<PollingScheduler>,

    /// Event receiver for the iterator (taken when creating iterator)
    event_receiver: Option<mpsc::UnboundedReceiver<EnrichedEvent>>,

    /// Background task handles, aborted on drop
    background_tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for EventBroker {
    fn drop(&mut self) {
        // Each task holds `Arc`s to the components above, and the UPnP processor
        // waits on a channel the callback server's router feeds, so none of them ends
        // by itself: a dropped `JoinHandle` only detaches its task. Aborting them is
        // what releases the subscription manager and the polling scheduler.
        for task in &self.background_tasks {
            task.abort();
        }
    }
}

/// The callback URL handed to every UPnP SUBSCRIBE.
///
/// Reads the callback server's own `base_url()` verbatim. It used to run a second,
/// independent route-to-8.8.8.8 probe and rebuild `http://{ip}:{port}` by hand —
/// duplicating a derivation `CallbackServer` had already done. Two copies is what
/// let them drift, and a wrong one means speakers are told an address they cannot
/// reach, so every event is silently lost and then misreported as a firewall
/// block. One authoritative source.
///
/// A named function so that single-source property is directly testable.
fn subscription_callback_url(callback_server: &CallbackServer) -> String {
    callback_server.base_url().to_string()
}

/// Warn when a speaker is on no subnet we hold an address on.
///
/// The callback URL is a single `base_url`, chosen before any speaker is known, so
/// a speaker off that subnet cannot reach it and will fall back to polling. This
/// uses each interface's real netmask: on this project's own network — one flat
/// `192.168.4.0/22` — a `192.168.5.x` speaker *is* reachable from `192.168.4.32`,
/// and a /24 assumption would raise a false warning for half the household.
///
/// Warns at most once per speaker per process: a device's first subscription
/// recurs every time all of its registrations are torn down and re-made (e.g. a
/// UI navigating away and back), and the answer does not change in between.
fn warn_if_speaker_unreachable(callback_server: &CallbackServer, speaker_ip: IpAddr) {
    static WARNED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<IpAddr>>> =
        std::sync::OnceLock::new();

    let IpAddr::V4(v4) = speaker_ip else {
        return;
    };
    if CallbackServer::local_ip_for_speaker(v4).is_none() {
        let first = WARNED
            .get_or_init(Default::default)
            .lock()
            .map_or(true, |mut warned| warned.insert(speaker_ip));
        if first {
            warn!(
                speaker_ip = %speaker_ip,
                callback_url = %callback_server.base_url(),
                "speaker is not on any local subnet; UPnP events will not reach the \
                 callback server and this device will fall back to polling"
            );
        } else {
            debug!(
                speaker_ip = %speaker_ip,
                "speaker is not on any local subnet; already warned"
            );
        }
    }
}

impl EventBroker {
    /// Start a broker: bind the callback server and start the background tasks.
    ///
    /// Must be called within a Tokio runtime, which the broker's tasks then run on.
    pub(crate) async fn new() -> BrokerResult<Self> {
        Self::with_config(BrokerConfig::default()).await
    }

    /// Start a broker with non-default tunables. Production always uses the defaults;
    /// tests pick a free callback port and polling intervals that never fire.
    async fn with_config(config: BrokerConfig) -> BrokerResult<Self> {
        debug!(config = ?config, "initializing event broker");

        // Main event channel
        let (event_sender, event_receiver) = mpsc::unbounded_channel();

        let registry = Arc::new(SpeakerServiceRegistry::new(config.max_registrations));

        // Channel for UPnP events from callback server to event processor
        let (upnp_sender, upnp_receiver) = mpsc::unbounded_channel();
        let callback_server = CallbackServer::new(config.callback_port_range, upnp_sender)
            .await
            .map_err(BrokerError::CallbackServer)?;
        let event_router = Arc::clone(callback_server.router());

        // One wait serves both first-NOTIFY checks: the coordinator's per device, cached
        // so a known-firewalled device's later registrations poll at once, and the
        // detector's per subscription, re-armed by every resubscribe.
        let firewall_coordinator = Arc::new(FirewallDetectionCoordinator::new(
            config.first_event_timeout,
        ));

        // Polling request channel (sender kept alive by the EventDetector)
        let (polling_request_sender, polling_request_receiver) = mpsc::unbounded_channel();

        // The detector must be built before the EventProcessor, which reports event
        // delivery to it, and the SubscriptionManager, which reports SID replacements and
        // lost subscriptions to it.
        let mut event_detector = EventDetector::new(config.first_event_timeout);
        event_detector.set_firewall_coordinator(Arc::clone(&firewall_coordinator));
        event_detector.set_polling_request_sender(polling_request_sender);
        let event_detector = Arc::new(event_detector);

        // Initialize subscription manager with the callback server's own URL. It holds the
        // router too, so a resubscribe can swap the SID it routes.
        let subscription_manager = Arc::new(
            SubscriptionManager::new(subscription_callback_url(&callback_server))
                .with_event_router(Arc::clone(&event_router))
                .with_event_detector(Arc::clone(&event_detector)),
        );

        let event_processor = Arc::new(EventProcessor::new(
            Arc::clone(&subscription_manager),
            event_sender.clone(),
            Arc::clone(&firewall_coordinator),
            Arc::clone(&event_detector),
        ));

        let polling_scheduler = Arc::new(PollingScheduler::new(
            event_sender,
            config.base_polling_interval,
            config.max_polling_interval,
            config.max_concurrent_polls,
        ));

        let background_tasks = vec![
            tokio::spawn(async move {
                event_processor.start_upnp_processing(upnp_receiver).await;
            }),
            Self::spawn_polling_request_processing(
                polling_request_receiver,
                Arc::clone(&polling_scheduler),
                Arc::clone(&event_detector),
                Arc::clone(&registry),
            ),
            event_detector.start_monitoring(),
            Self::spawn_subscription_renewal(
                Arc::clone(&subscription_manager),
                config.renewal_threshold / 2,
            ),
        ];

        debug!("event broker initialized");

        Ok(Self {
            registry,
            subscription_manager,
            callback_server,
            event_router,
            firewall_coordinator,
            event_detector,
            polling_scheduler,
            event_receiver: Some(event_receiver),
            background_tasks,
        })
    }

    /// Process polling requests from the event detector.
    fn spawn_polling_request_processing(
        mut receiver: mpsc::UnboundedReceiver<PollingRequest>,
        polling_scheduler: Arc<PollingScheduler>,
        event_detector: Arc<EventDetector>,
        registry: Arc<SpeakerServiceRegistry>,
    ) -> tokio::task::JoinHandle<()> {
        // Requests are handled strictly in order on a single task. Serialising is
        // deliberate: concurrent handling could apply a Start and a Stop for the same
        // registration out of order.
        //
        // A Stop can still block this loop. Shutdown interrupts the polling loop's
        // sleeps promptly — its signal carries a Notify and every sleep selects on it —
        // but it must still await the *in-flight poll*: 4-5 sequential SOAP calls, each
        // with a 5s connect / 10s read timeout. Against an unreachable speaker that is
        // seconds. Requests queued behind a Stop can therefore still be stale by the
        // time they are handled, which is why `handle_polling_request` re-checks
        // liveness.
        tokio::spawn(async move {
            debug!("starting polling request processing");

            while let Some(request) = receiver.recv().await {
                Self::handle_polling_request(
                    request,
                    &polling_scheduler,
                    &event_detector,
                    &registry,
                )
                .await;
            }

            debug!("polling request processing stopped");
        })
    }

    /// Apply a single [`PollingRequest`].
    ///
    /// A free-standing associated function taking its collaborators explicitly so the
    /// start/stop transitions can be unit-tested without a live broker (which needs a
    /// bound callback server and a reachable device).
    async fn handle_polling_request(
        request: PollingRequest,
        polling_scheduler: &PollingScheduler,
        event_detector: &EventDetector,
        registry: &SpeakerServiceRegistry,
    ) {
        match request.action {
            PollingAction::Start => {
                // Re-check liveness before spawning anything. This request may have
                // been queued behind a slow Stop (see the comment in
                // `spawn_polling_request_processing`) and the registration may have
                // been unregistered in the meantime. `start_polling` validates only
                // "already polling" and the concurrency cap — it will happily spawn a
                // task for a registration that no longer exists anywhere, and nothing
                // could then stop it: no UPnP event can arrive without a subscription,
                // the detector has no entry, and `unregister_speaker_service` returns
                // NotFound before touching the scheduler. Only dropping the broker
                // would ever reap it.
                if registry.get_pair(request.registration_id).await.is_none() {
                    debug!(
                        registration_id = %request.registration_id,
                        speaker_ip = %request.speaker_service_pair.speaker_ip,
                        service = ?request.speaker_service_pair.service,
                        "Dropping stale polling start: registration no longer exists"
                    );
                    return;
                }

                if let Err(e) = polling_scheduler
                    .start_polling(
                        request.registration_id,
                        request.speaker_service_pair.clone(),
                    )
                    .await
                {
                    // The detector marked this registration as polling when it
                    // sent the request. Polling never started, so clear the
                    // marker (or the fallback stays suppressed forever) and
                    // back off before the next attempt.
                    let failures = event_detector
                        .polling_start_failed(request.registration_id)
                        .await;
                    // Report the first failure of a run; retries would otherwise
                    // repeat it for as long as the cause (a full cap) lasts.
                    if failures <= 1 {
                        error!(
                            registration_id = %request.registration_id,
                            speaker_ip = %request.speaker_service_pair.speaker_ip,
                            service = ?request.speaker_service_pair.service,
                            error = %e,
                            "failed to start polling; events for this service are lost until it recovers"
                        );
                    } else {
                        debug!(
                            registration_id = %request.registration_id,
                            speaker_ip = %request.speaker_service_pair.speaker_ip,
                            service = ?request.speaker_service_pair.service,
                            error = %e,
                            failures,
                            "polling still failing to start; backing off"
                        );
                    }
                } else {
                    event_detector
                        .polling_started(request.registration_id)
                        .await;
                    // Info: this needs hard evidence that events cannot be delivered (no
                    // first NOTIFY, or a lost subscription), so it does not cycle for a
                    // healthy idle speaker.
                    info!(
                        registration_id = %request.registration_id,
                        speaker_ip = %request.speaker_service_pair.speaker_ip,
                        service = ?request.speaker_service_pair.service,
                        reason = ?request.reason,
                        "UPnP events unavailable; polling instead"
                    );
                }
            }
            PollingAction::Stop => {
                // `stop_polling` removes the task from the scheduler map before
                // awaiting its shutdown, so a failure here still means the task
                // is gone from the scheduler's view.
                if let Err(e) = polling_scheduler
                    .stop_polling(request.registration_id)
                    .await
                {
                    debug!(
                        registration_id = %request.registration_id,
                        speaker_ip = %request.speaker_service_pair.speaker_ip,
                        service = ?request.speaker_service_pair.service,
                        error = %e,
                        "error while stopping polling task"
                    );
                }

                info!(
                    registration_id = %request.registration_id,
                    speaker_ip = %request.speaker_service_pair.speaker_ip,
                    service = ?request.speaker_service_pair.service,
                    reason = ?request.reason,
                    "UPnP events resumed; polling stopped"
                );
            }
        }
    }

    /// Renew subscriptions as they fall due.
    ///
    /// Each pass renews whatever is due, then sleeps until the earliest subscription
    /// falls due (see [`renewal_check_wait`]), or until a new subscription is added,
    /// whichever comes first.
    fn spawn_subscription_renewal(
        subscription_manager: Arc<SubscriptionManager>,
        ceiling: Duration,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            debug!("starting subscription renewal monitoring");

            loop {
                let renewed_count = subscription_manager.check_renewals().await;
                if renewed_count > 0 {
                    debug!(renewed_count, "Renewed subscriptions");
                }

                let wait =
                    renewal_check_wait(subscription_manager.next_renewal_due_in().await, ceiling);
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = subscription_manager.subscription_added() => {}
                }
            }
        })
    }

    /// Register a speaker/service pair for event streaming.
    ///
    /// Registering a pair that is already registered returns its existing ID and does
    /// nothing else. Otherwise this subscribes to the service's UPnP events, falling
    /// back to polling when the SUBSCRIBE fails or the device is known to be
    /// firewalled.
    pub(crate) async fn register_speaker_service(
        &self,
        speaker_ip: IpAddr,
        service: Service,
    ) -> BrokerResult<RegistrationId> {
        debug!(
            speaker_ip = %speaker_ip,
            service = ?service,
            "Registering speaker service"
        );

        // The duplicate verdict is decided inside `register`, under the lock that
        // performs the insert.
        let (registration_id, was_duplicate) = self.registry.register(speaker_ip, service).await?;

        // Short-circuit an already-registered pair. Falling through would perform a
        // second UPnP SUBSCRIBE, yielding a *new* SID, and
        // `SubscriptionManager::create_subscription` would overwrite the wrapper holding
        // the old one. The superseded SID stays in the EventRouter's active set for the
        // process lifetime (nothing else can name it any more) and a later
        // `unregister_speaker_service` releases only the newest. Returning the existing
        // registration untouched is also what callers expect from a registry that
        // deduplicates: the first registration's subscription, polling state and
        // detector entry are still live and correct.
        if was_duplicate {
            debug!(
                registration_id = %registration_id,
                speaker_ip = %speaker_ip,
                service = ?service,
                "Registration already exists; reusing it without re-subscribing"
            );
            return Ok(registration_id);
        }

        let pair = SpeakerServicePair::new(speaker_ip, service);

        // The registry already holds this registration, so a count of one means no
        // other registration exists for the device.
        let is_first_for_device = self.registry.count_for_speaker(speaker_ip).await <= 1;
        if is_first_for_device {
            warn_if_speaker_unreachable(&self.callback_server, speaker_ip);
        }

        // Start firewall detection for this device. Detection must start before the
        // SUBSCRIBE: the device sends its initial event as soon as the subscription
        // exists, and detection that started later would miss it and time out. It also
        // starts for a device that isn't new when no detection is running, because an
        // earlier one was cancelled after its subscription failed.
        let started_detection =
            is_first_for_device || !self.firewall_coordinator.is_tracking(speaker_ip).await;
        if started_detection {
            debug!(
                speaker_ip = %speaker_ip,
                "starting firewall detection for device"
            );
            self.firewall_coordinator
                .on_first_subscription(speaker_ip)
                .await;
        }

        match self
            .subscription_manager
            .create_subscription(registration_id, pair.clone())
            .await
        {
            Ok(subscription) => {
                debug!(
                    subscription_id = %subscription.subscription_id(),
                    speaker_ip = %speaker_ip,
                    service = ?service,
                    "created UPnP subscription"
                );

                // Register with the event detector *before* routing the SID: the speaker
                // sends its initial NOTIFY at once, and one routed first would find no
                // detector entry, go unrecorded, and leave a healthy subscription
                // waiting for a first NOTIFY that has already come and gone.
                self.event_detector
                    .register_subscription(registration_id, pair.clone())
                    .await;

                self.event_router
                    .register(subscription.subscription_id().to_string())
                    .await;

                // Poll at once if the device is already known to be firewalled.
                Self::activate_eager_polling(
                    registration_id,
                    &pair,
                    &self.event_detector,
                    &self.polling_scheduler,
                )
                .await;
            }
            Err(e) => {
                info!(
                    registration_id = %registration_id,
                    speaker_ip = %speaker_ip,
                    service = ?service,
                    error = %e,
                    "UPnP subscription failed; falling back to polling"
                );
                // No event can arrive without the subscription, so detection
                // started for it would time out and blame a firewall.
                if started_detection {
                    self.firewall_coordinator.cancel_detection(speaker_ip).await;
                }

                if let Err(e) = self
                    .polling_scheduler
                    .start_polling(registration_id, pair)
                    .await
                {
                    // Returned as Err; the caller decides how loudly to report it.
                    debug!(
                        registration_id = %registration_id,
                        speaker_ip = %speaker_ip,
                        service = ?service,
                        error = %e,
                        "failed to start fallback polling"
                    );
                    // Remove registration since both subscription and polling failed
                    let _ = self.registry.unregister(registration_id).await;
                    return Err(BrokerError::Polling(e));
                }
                debug!(
                    registration_id = %registration_id,
                    "Started fallback polling due to subscription failure"
                );
            }
        }

        debug!(registration_id = %registration_id, "Registration completed");
        Ok(registration_id)
    }

    /// Unregister a speaker/service pair: stop its polling, UNSUBSCRIBE, and forget it.
    pub(crate) async fn unregister_speaker_service(
        &self,
        registration_id: RegistrationId,
    ) -> BrokerResult<()> {
        debug!(registration_id = %registration_id, "Unregistering subscription");

        // Capture the UPnP subscription ID before the subscription is dropped — it is
        // needed to release the SID from the EventRouter during teardown. Resolving it
        // here, and passing it in, is what guarantees the read happens before
        // `remove_subscription` destroys the wrapper.
        let subscription_id = self
            .subscription_manager
            .get_subscription(registration_id)
            .await
            .map(|s| s.subscription_id().to_string());

        let pair = Self::teardown_registration(
            registration_id,
            subscription_id.as_deref(),
            &self.polling_scheduler,
            &self.subscription_manager,
            &self.event_router,
            &self.event_detector,
            &self.registry,
        )
        .await?;

        debug!(
            speaker_ip = %pair.speaker_ip,
            service = ?pair.service,
            registration_id = %registration_id,
            "Unregistration completed"
        );

        Ok(())
    }

    /// Start polling at once if firewall detection already knows the device's events
    /// cannot reach us, and record that with the detector.
    ///
    /// Marking the detector is what makes the later `PollingAction::Stop` possible:
    /// without it the detector has no idea this registration is polling and would
    /// never emit a stop when events resume.
    ///
    /// Split out of `register_speaker_service`, and taking its collaborators
    /// explicitly, because the call site sits in the `Ok(subscription)` branch and is
    /// otherwise reachable only with a real `ManagedSubscription` from a live UPnP
    /// SUBSCRIBE.
    async fn activate_eager_polling(
        registration_id: RegistrationId,
        pair: &SpeakerServicePair,
        event_detector: &EventDetector,
        polling_scheduler: &PollingScheduler,
    ) {
        let Some(request) = event_detector
            .evaluate_firewall_status(registration_id, pair)
            .await
        else {
            return;
        };

        if let Err(e) = polling_scheduler
            .start_polling(registration_id, pair.clone())
            .await
        {
            error!(
                registration_id = %registration_id,
                speaker_ip = %pair.speaker_ip,
                service = ?pair.service,
                reason = ?request.reason,
                error = %e,
                "failed to start polling for a speaker whose events are blocked"
            );
            return;
        }

        // Tell the detector this registration is polling, so the first UPnP event
        // that does arrive emits a Stop.
        event_detector
            .mark_polling_active(registration_id, request.reason)
            .await;
        info!(
            registration_id = %registration_id,
            speaker_ip = %pair.speaker_ip,
            service = ?pair.service,
            reason = ?request.reason,
            "UPnP events unavailable; polling instead"
        );
    }

    /// Tear down all state for a registration, given its already-resolved SID.
    ///
    /// Split out of [`Self::unregister_speaker_service`], and taking its collaborators
    /// explicitly, so the teardown sequence — including the EventRouter SID release
    /// that used to be missing entirely — is reachable from unit tests without
    /// constructing a broker (which binds a real callback-server socket).
    ///
    /// The SID is a parameter rather than looked up here both because obtaining a real
    /// one requires a live `ManagedSubscription` and because it must be read before
    /// `remove_subscription` drops the wrapper.
    async fn teardown_registration(
        registration_id: RegistrationId,
        subscription_id: Option<&str>,
        polling_scheduler: &PollingScheduler,
        subscription_manager: &SubscriptionManager,
        event_router: &EventRouter,
        event_detector: &EventDetector,
        registry: &SpeakerServiceRegistry,
    ) -> BrokerResult<SpeakerServicePair> {
        // Stop polling if active
        if let Err(e) = polling_scheduler.stop_polling(registration_id).await {
            debug!(
                registration_id = %registration_id,
                error = %e,
                "failed to stop polling during unregistration"
            );
        }

        // Remove subscription
        if let Err(e) = subscription_manager
            .remove_subscription(registration_id)
            .await
        {
            // Normal when the speaker has gone away, or when the registration
            // never had a subscription (it fell back to polling).
            debug!(
                registration_id = %registration_id,
                subscription_id = subscription_id.unwrap_or("none"),
                error = %e,
                "failed to remove subscription during unregistration"
            );
        }

        // Release the SID from the EventRouter. Unconditional: even if the UPnP
        // UNSUBSCRIBE failed, the local subscription is gone, so routing its events
        // serves no purpose, and without this the router's SID set grows for the
        // process lifetime.
        if let Some(sid) = subscription_id {
            event_router.unregister(sid).await;
            debug!(subscription_id = %sid, "Unregistered subscription from EventRouter");
        }

        event_detector
            .unregister_subscription(registration_id)
            .await;

        Ok(registry.unregister(registration_id).await?)
    }

    /// Get an event iterator for consuming events
    /// This consumes the broker's event receiver, so it can only be called once
    pub(crate) fn event_iterator(&mut self) -> BrokerResult<EventIterator> {
        let receiver = self
            .event_receiver
            .take()
            .ok_or(BrokerError::EventIteratorTaken)?;
        Ok(EventIterator::new(receiver))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firewall::FirewallStatus;
    use crate::subscription::event_detector::PollingReason;

    /// The port `broker`'s callback server listens on, read back from its URL.
    fn callback_port(broker: &EventBroker) -> u16 {
        broker
            .callback_server
            .base_url()
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .expect("base_url ends in a port")
    }

    /// The broker used to derive its own callback URL with a second
    /// route-to-8.8.8.8 probe plus a hand-built `http://{ip}:{port}`, duplicating
    /// what `CallbackServer` had already computed. Asserting byte equality with
    /// `base_url()` pins the URL to one authoritative source, so the two cannot
    /// drift again.
    ///
    /// Binds a real callback server on an OS-assigned port; no speaker is contacted.
    #[tokio::test]
    async fn test_base_url_is_reused_not_rebuilt() {
        let port = {
            let listener = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
            listener.local_addr().unwrap().port()
        };

        let (upnp_tx, _upnp_rx) = mpsc::unbounded_channel();
        let server = CallbackServer::new((port, port), upnp_tx)
            .await
            .expect("callback server should bind an OS-assigned port");

        assert_eq!(subscription_callback_url(&server), server.base_url());
        // Consumed verbatim, not re-derived: no separate IP probe can disagree.
        assert!(subscription_callback_url(&server).ends_with(&format!(":{port}")));
    }

    /// The unregistration path used to tear down its own state but never call
    /// `EventRouter::unregister`, so SIDs accumulated for the process lifetime and the
    /// router kept routing events for subscriptions that no longer existed.
    ///
    /// This drives the broker's real teardown sequence. The SID is supplied as an
    /// argument because obtaining a genuine one needs a live `ManagedSubscription`
    /// (only `ManagedSubscription::create()` builds one, via a real UPnP SUBSCRIBE);
    /// the release call site itself is inside `teardown_registration` and is therefore
    /// covered.
    #[tokio::test]
    async fn test_unregister_releases_router_sid() {
        let (event_tx, _event_rx) = mpsc::unbounded_channel();
        let scheduler = PollingScheduler::new(
            event_tx,
            Duration::from_secs(5),
            Duration::from_secs(30),
            50,
        );
        let subscription_manager =
            Arc::new(SubscriptionManager::new("http://callback.url".to_string()));
        let detector = EventDetector::new(Duration::from_secs(30));
        let registry = SpeakerServiceRegistry::new(100);

        // A router whose channel this test owns, standing in for the broker's.
        let (router_tx, mut router_rx) = mpsc::unbounded_channel();
        let router = crate::callback::EventRouter::new(router_tx);

        let sid = "uuid:leak-check";
        router.register(sid.to_string()).await;

        let speaker_ip: IpAddr = "203.0.113.10".parse().unwrap();
        let (registration_id, _) = registry
            .register(speaker_ip, Service::AVTransport)
            .await
            .unwrap();

        // Real teardown sequence, with the SID resolved the way
        // unregister_speaker_service resolves it.
        EventBroker::teardown_registration(
            registration_id,
            Some(sid),
            &scheduler,
            &subscription_manager,
            &router,
            &detector,
            &registry,
        )
        .await
        .expect("teardown should succeed");

        // A registered SID is forwarded to the channel immediately; an unregistered
        // one is only buffered. So the discriminator is *whether the event arrives
        // now*: if teardown released the SID, nothing is forwarded.
        router
            .route_event(sid.to_string(), "<event>stale</event>".to_string())
            .await;
        assert!(
            router_rx.try_recv().is_err(),
            "teardown must remove the SID from the router's active set, so events for \
             it are no longer forwarded"
        );

        // And it really was buffered rather than dropped: re-registering replays it.
        // This also proves the assertion above cannot pass by the event vanishing.
        router.register(sid.to_string()).await;
        let replayed = router_rx
            .try_recv()
            .expect("buffered event should replay on re-register");
        assert_eq!(replayed.subscription_id, sid);
        assert!(replayed.event_xml.contains("stale"));
    }

    /// A `Start` can be queued behind a slow `Stop` and drain after its registration
    /// has been unregistered. `start_polling` validates only "already polling" and the
    /// concurrency cap, so without a staleness check it spawns a polling task that
    /// nothing can ever stop: no subscription exists so no UPnP event can arrive, the
    /// detector has no entry, and `unregister_speaker_service` returns NotFound before
    /// reaching the scheduler. It would poll until process exit.
    #[tokio::test]
    async fn test_stale_start_does_not_spawn_polling_task() {
        let (event_tx, _event_rx) = mpsc::unbounded_channel();
        let scheduler = PollingScheduler::new(
            event_tx,
            Duration::from_secs(5),
            Duration::from_secs(30),
            50,
        );
        let detector = EventDetector::new(Duration::from_secs(30));
        let registry = SpeakerServiceRegistry::new(100);

        let speaker_ip: IpAddr = "203.0.113.20".parse().unwrap();
        let pair = SpeakerServicePair::new(speaker_ip, Service::AVTransport);

        // A registration that was unregistered before the queued Start drained: the
        // registry has no entry for this ID.
        let stale_id = RegistrationId::new(999);

        EventBroker::handle_polling_request(
            PollingRequest {
                registration_id: stale_id,
                speaker_service_pair: pair.clone(),
                action: PollingAction::Start,
                reason: PollingReason::NoFirstEvent,
            },
            &scheduler,
            &detector,
            &registry,
        )
        .await;

        assert!(
            !scheduler.is_polling(stale_id).await,
            "a Start for an unregistered registration must not spawn a polling task"
        );

        // A live registration is still honoured, so the guard is not simply blocking
        // every Start.
        let (live_id, _) = registry
            .register(speaker_ip, Service::AVTransport)
            .await
            .unwrap();
        EventBroker::handle_polling_request(
            PollingRequest {
                registration_id: live_id,
                speaker_service_pair: pair,
                action: PollingAction::Start,
                reason: PollingReason::NoFirstEvent,
            },
            &scheduler,
            &detector,
            &registry,
        )
        .await;

        assert!(
            scheduler.is_polling(live_id).await,
            "a Start for a live registration must still start polling"
        );
    }

    /// Eagerly-started (firewall-driven) polling must be recorded with the detector.
    /// Without it the detector has no entry saying this registration is polling, so the
    /// first resumed UPnP event would never emit a `PollingAction::Stop` and the
    /// fallback would run forever — fix (b) would cover only the timeout path.
    #[tokio::test]
    async fn test_eager_polling_is_recorded_with_detector() {
        // A coordinator with a tiny wait timeout reaches `Blocked` without any network:
        // detection starts, no event arrives, and it times out as blocked.
        let coordinator = Arc::new(FirewallDetectionCoordinator::new(Duration::from_millis(50)));

        let speaker_ip: IpAddr = "203.0.113.40".parse().unwrap();
        coordinator.on_first_subscription(speaker_ip).await;

        // Wait for detection to conclude "blocked".
        let mut status = coordinator.get_device_status(speaker_ip).await;
        for _ in 0..40 {
            if status == FirewallStatus::Blocked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            status = coordinator.get_device_status(speaker_ip).await;
        }
        assert_eq!(
            status,
            FirewallStatus::Blocked,
            "precondition: detection should time out as blocked"
        );

        let mut detector = EventDetector::new(Duration::from_secs(30));
        detector.set_firewall_coordinator(Arc::clone(&coordinator));
        let (req_tx, mut req_rx) = mpsc::unbounded_channel();
        detector.set_polling_request_sender(req_tx);

        let (event_tx, _event_rx) = mpsc::unbounded_channel();
        let scheduler = PollingScheduler::new(
            event_tx,
            Duration::from_secs(60),
            Duration::from_secs(120),
            50,
        );

        let registration_id = RegistrationId::new(1);
        let pair = SpeakerServicePair::new(speaker_ip, Service::AVTransport);
        detector
            .register_subscription(registration_id, pair.clone())
            .await;

        EventBroker::activate_eager_polling(registration_id, &pair, &detector, &scheduler).await;
        assert!(
            scheduler.is_polling(registration_id).await,
            "blocked firewall should start polling immediately"
        );

        // The detector must now consider this registration to be polling, which is
        // observable as a Stop on the next UPnP event.
        detector.record_event(registration_id).await;
        let request = req_rx
            .try_recv()
            .expect("eager polling must be recorded, otherwise no Stop is ever emitted");
        assert!(matches!(request.action, PollingAction::Stop));
        assert_eq!(request.reason, PollingReason::FirewallBlocked);
    }

    /// When a `Start` fails, the detector's polling marker must be cleared. The
    /// detector set it when it sent the request; leaving it set would suppress timeout
    /// detection for that registration forever, so it could never get another polling
    /// fallback. Failure is induced with the concurrency cap — no network needed.
    #[tokio::test]
    async fn test_failed_start_clears_polling_marker() {
        let (event_tx, _event_rx) = mpsc::unbounded_channel();
        // Concurrency cap of 0: `start_polling` checks `tasks.len() >= cap` before
        // spawning, so every request fails and no polling task is ever created. That
        // exercises the failure branch with no network and no waiting.
        let scheduler =
            PollingScheduler::new(event_tx, Duration::from_secs(5), Duration::from_secs(30), 0);
        // A request sender, so the detector's check can be used as the observable for
        // whether the polling marker was cleared.
        let mut detector = EventDetector::new(Duration::from_secs(15));
        let (req_tx, mut req_rx) = mpsc::unbounded_channel();
        detector.set_polling_request_sender(req_tx);
        let registry = SpeakerServiceRegistry::new(100);

        // The registration whose Start will fail.
        let victim_ip: IpAddr = "203.0.113.31".parse().unwrap();
        let victim_pair = SpeakerServicePair::new(victim_ip, Service::RenderingControl);
        let (victim_id, _) = registry
            .register(victim_ip, Service::RenderingControl)
            .await
            .unwrap();
        detector
            .register_subscription(victim_id, victim_pair.clone())
            .await;
        detector
            .mark_polling_active(victim_id, PollingReason::NoFirstEvent)
            .await;

        EventBroker::handle_polling_request(
            PollingRequest {
                registration_id: victim_id,
                speaker_service_pair: victim_pair,
                action: PollingAction::Start,
                reason: PollingReason::NoFirstEvent,
            },
            &scheduler,
            &detector,
            &registry,
        )
        .await;

        assert!(
            !scheduler.is_polling(victim_id).await,
            "precondition: the Start should have failed on the concurrency cap"
        );

        // Marker cleared => the check can request polling again once the backoff is
        // over. The check skips registrations whose `polling_reason` is set, so a fresh
        // Start request is the observable proof the marker was cleared.
        detector
            .check_after_for_test(Duration::from_secs(3600))
            .await;
        let request = req_rx.try_recv().expect(
            "a failed Start must clear the polling marker, otherwise the check skips this \
             registration and the fallback stays suppressed forever",
        );
        assert_eq!(request.registration_id, victim_id);
        assert!(matches!(request.action, PollingAction::Start));
    }

    /// A port range the OS just told us is free.
    ///
    /// Hardcoded ranges caused a real flake in this workspace: concurrent test runs
    /// raced for the same ports and one failed to bind. Separate `CARGO_TARGET_DIR`s do
    /// not help — the contended resource is the host's port space.
    ///
    /// A two-port range: `CallbackServer::new` binds `start..=end` in order and keeps
    /// the first port that binds, so the OS-assigned one is used unless it was taken in
    /// the interim, in which case `p + 1` is the fallback.
    fn free_port_range() -> (u16, u16) {
        let listener = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        (port, port + 1)
    }

    /// A broker whose callback port is OS-assigned and whose polling intervals are long
    /// enough that no fallback task actually polls during a test.
    async fn test_broker() -> EventBroker {
        test_broker_with_first_event_timeout(BrokerConfig::default().first_event_timeout).await
    }

    /// [`test_broker`], with a given wait for a subscription's first NOTIFY.
    async fn test_broker_with_first_event_timeout(first_event_timeout: Duration) -> EventBroker {
        EventBroker::with_config(BrokerConfig {
            callback_port_range: free_port_range(),
            base_polling_interval: Duration::from_secs(300),
            max_polling_interval: Duration::from_secs(600),
            first_event_timeout,
            ..BrokerConfig::default()
        })
        .await
        .expect("broker should start on an OS-assigned callback port")
    }

    /// The fallback rule end to end, through a real broker and its monitor: a
    /// subscription that has delivered a NOTIFY stays on events through any amount of
    /// silence, and one that never delivers its first NOTIFY (a firewall) polls.
    ///
    /// Timing out on time since the last event sent every healthy idle speaker to
    /// polling 30 s after startup. Here the wait is 300 ms and the monitor checks
    /// every second, so 2.5 s of silence is several timeouts' worth.
    #[tokio::test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    async fn test_idle_subscription_stays_on_events_and_silent_one_polls() {
        use crate::fake_speaker::{FakeSpeaker, RenewReply};

        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let Some(_speaker) =
            FakeSpeaker::bind(&["uuid:idle", "uuid:silent"], 1800, RenewReply::Grant(1800))
        else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no fake speaker can be bound");
            return;
        };
        let broker = test_broker_with_first_event_timeout(Duration::from_millis(300)).await;
        let speaker_ip: IpAddr = "127.0.0.1".parse().unwrap();

        let idle = broker
            .register_speaker_service(speaker_ip, Service::AVTransport)
            .await
            .expect("registration");
        let silent = broker
            .register_speaker_service(speaker_ip, Service::RenderingControl)
            .await
            .expect("registration");
        // The initial NOTIFY a real speaker sends right after SUBSCRIBE; the fake
        // speaker sends none. `uuid:silent` never gets one.
        let status_line = send_notify(callback_port(&broker), "uuid:idle").await;
        assert!(status_line.starts_with("HTTP/1.1 200"), "{status_line:?}");

        tokio::time::sleep(Duration::from_millis(2500)).await;
        let idle_polling = broker.polling_scheduler.is_polling(idle).await;
        let silent_polling = broker.polling_scheduler.is_polling(silent).await;

        // Unsubscribe while the speaker and the port lock are still held.
        for registration in [idle, silent] {
            broker
                .unregister_speaker_service(registration)
                .await
                .expect("unregister");
        }
        assert!(
            !idle_polling,
            "a subscription that delivered its first NOTIFY must not poll when idle"
        );
        assert!(
            silent_polling,
            "a subscription with no first NOTIFY must fall back to polling"
        );
    }

    /// A duplicate registration must reuse the existing one instead of re-running the
    /// subscribe path, which is what orphaned a SID in the EventRouter.
    ///
    /// `registry.register()` returns the *existing* ID for an already-registered pair,
    /// and the function did not stop there. It went on to `create_subscription`, issuing
    /// a second UPnP SUBSCRIBE that yields a **new** SID, while
    /// `subscriptions.insert(registration_id, wrapper)` overwrote the wrapper holding the
    /// old one. The superseded SID was then unnameable by any code path yet stayed in
    /// the router's active set for the process lifetime, and a later
    /// `unregister_speaker_service` released only the newest.
    #[tokio::test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    async fn test_duplicate_registration_does_not_resubscribe() {
        use crate::fake_speaker::{FakeSpeaker, RenewReply};

        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let Some(speaker) =
            FakeSpeaker::bind(&["uuid:av", "uuid:rc"], 1800, RenewReply::Grant(1800))
        else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no fake speaker can be bound");
            return;
        };
        let broker = test_broker().await;
        let speaker_ip: IpAddr = "127.0.0.1".parse().unwrap();

        let first = broker
            .register_speaker_service(speaker_ip, Service::AVTransport)
            .await
            .expect("first registration");
        let second = broker
            .register_speaker_service(speaker_ip, Service::AVTransport)
            .await
            .expect("duplicate registration");
        assert_eq!(second, first, "the duplicate must reuse the existing ID");
        assert_eq!(
            speaker.requests(),
            ["SUBSCRIBE uuid:av"],
            "a duplicate must not SUBSCRIBE again"
        );

        // A different service on the same speaker is a new registration.
        let other = broker
            .register_speaker_service(speaker_ip, Service::RenderingControl)
            .await
            .expect("second service");
        assert_ne!(other, first);
        assert_eq!(
            speaker.requests(),
            ["SUBSCRIBE uuid:av", "SUBSCRIBE uuid:rc"]
        );

        // Unsubscribe while the speaker and the port lock are still held; a dropped
        // broker would send it only once the runtime reaps its tasks, possibly to the
        // next test's speaker.
        for registration in [first, other] {
            broker
                .unregister_speaker_service(registration)
                .await
                .expect("unregister");
        }
    }

    /// Dropping the broker must stop its background tasks, and with them release the
    /// subscriptions they hold, so each live subscription is cancelled with an
    /// UNSUBSCRIBE. The tasks hold `Arc`s to the subscription manager and wait on
    /// channels that never close, so a detached task would keep every subscription
    /// (and its renewals) alive for the life of the runtime.
    #[tokio::test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    async fn test_drop_unsubscribes_and_stops_tasks() {
        use crate::fake_speaker::{FakeSpeaker, RenewReply};

        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let Some(speaker) = FakeSpeaker::bind(&["uuid:live"], 1800, RenewReply::Grant(1800)) else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no fake speaker can be bound");
            return;
        };
        let mut broker = test_broker().await;
        let mut events = broker.event_iterator().expect("first call");
        broker
            .register_speaker_service("127.0.0.1".parse().unwrap(), Service::AVTransport)
            .await
            .expect("registration");

        drop(broker);

        // Every sender lives in an aborted task, so the stream ends.
        tokio::time::timeout(Duration::from_secs(2), async {
            while events.next_async().await.is_some() {}
        })
        .await
        .expect("the event stream must end once the broker is dropped");

        // The UNSUBSCRIBE is sent when the last task holding the subscription manager
        // is dropped, which the runtime does as it reaps the aborted tasks.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while speaker.requests().len() < 2 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            speaker.requests(),
            ["SUBSCRIBE uuid:live", "UNSUBSCRIBE uuid:live"]
        );
    }

    /// A "speaker" on `127.0.0.1:1400` that accepts a connection and never answers, so a
    /// SOAP request to it hangs until `release` (or the client's read timeout).
    ///
    /// Port 1400 is fixed because the SOAP client always targets it. `None` when that
    /// port is taken, in which case the caller skips rather than passing vacuously.
    struct StallingSpeaker {
        accepted: Option<tokio::sync::oneshot::Receiver<()>>,
        release: std::sync::mpsc::Sender<()>,
        thread: std::thread::JoinHandle<()>,
    }

    impl StallingSpeaker {
        fn bind() -> Option<Self> {
            let listener = std::net::TcpListener::bind("127.0.0.1:1400").ok()?;
            let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let thread = std::thread::spawn(move || {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let _ = accepted_tx.send(());
                // Hold the connection open, unanswered, until released. Dropping it then
                // hands the client an immediate EOF so the test does not wait out the
                // read timeout.
                let _ = release_rx.recv();
                drop(stream);
            });
            Some(Self {
                accepted: Some(accepted_rx),
                release: release_tx,
                thread,
            })
        }

        /// Wait until the request is in flight: the connection has been accepted.
        async fn wait_for_request(&mut self) {
            let accepted = self.accepted.take().expect("waited for twice");
            tokio::time::timeout(Duration::from_secs(5), accepted)
                .await
                .expect("the SUBSCRIBE never reached the stalling speaker")
                .expect("the stalling speaker thread exited before accepting");
        }

        fn release(self) {
            let _ = self.release.send(());
            self.thread
                .join()
                .expect("stalling speaker thread panicked");
        }
    }

    /// Send a NOTIFY for `sid` to the callback server and return the response's status
    /// line.
    async fn send_notify(port: u16, sid: &str) -> String {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("callback server should accept connections");
        let request = format!(
            "NOTIFY / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: text/xml\r\n\
             NT: upnp:event\r\nNTS: upnp:propchange\r\nSID: {sid}\r\n\
             SEQ: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut status_line = String::new();
        BufReader::new(stream)
            .read_line(&mut status_line)
            .await
            .unwrap();
        status_line
    }

    /// A SUBSCRIBE to a speaker that does not answer must not stop the callback
    /// server from answering NOTIFYs.
    ///
    /// The SUBSCRIBE used to run blocking `ureq` directly inside an `async fn`. On a
    /// current-thread runtime (what `#[tokio::test]` uses, and what the event worker
    /// runs) that held the only thread for the SOAP client's full timeout, so the
    /// callback server, which runs on the same runtime, could not answer any NOTIFY
    /// for any speaker until the SUBSCRIBE gave up.
    ///
    /// The deadline is measured from before the SUBSCRIBE starts: while the thread is
    /// held, nothing else in this test can run, so only wall-clock time can tell.
    #[tokio::test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    async fn test_stalled_subscribe_does_not_block_notify_intake() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let Some(mut speaker) = StallingSpeaker::bind() else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no stalling speaker can be bound");
            return;
        };
        let broker = test_broker().await;
        let callback_port = callback_port(&broker);
        let started = std::time::Instant::now();

        let subscribe =
            broker.register_speaker_service("127.0.0.1".parse().unwrap(), Service::AVTransport);
        let probe = async {
            speaker.wait_for_request().await;
            let status_line = send_notify(callback_port, "uuid:stall-test").await;
            let answered_after = started.elapsed();
            speaker.release();
            (status_line, answered_after)
        };
        let (registration, (status_line, answered_after)) = tokio::join!(subscribe, probe);

        assert!(
            status_line.starts_with("HTTP/1.1 "),
            "the callback server should answer the NOTIFY, got {status_line:?}"
        );
        assert!(
            answered_after < Duration::from_secs(3),
            "the NOTIFY was answered {answered_after:?} after the SUBSCRIBE started; the \
             SUBSCRIBE was holding the runtime thread"
        );
        registration.expect("a failed SUBSCRIBE falls back to polling, not an error");
    }

    #[test]
    fn test_renewal_check_wait() {
        let ceiling = Duration::from_secs(150);
        // Sleep until the earliest subscription falls due.
        assert_eq!(
            renewal_check_wait(Some(Duration::from_secs(30)), ceiling),
            Duration::from_secs(30)
        );
        // Due now, or overdue after a failed renewal: retry at the floor, not in a spin.
        assert_eq!(
            renewal_check_wait(Some(Duration::ZERO), ceiling),
            RENEWAL_CHECK_FLOOR
        );
        // Never longer than the ceiling, with or without subscriptions.
        assert_eq!(
            renewal_check_wait(Some(Duration::from_secs(900)), ceiling),
            ceiling
        );
        assert_eq!(renewal_check_wait(None, ceiling), ceiling);
        // A ceiling configured below the floor does not panic; the floor wins.
        assert_eq!(
            renewal_check_wait(None, Duration::from_millis(10)),
            RENEWAL_CHECK_FLOOR
        );
    }

    /// The renewal loop must renew a short grant before it expires: neither at once
    /// (half the grant has not passed) nor after a fixed check interval far longer than
    /// the grant. A subscription made while the loop sleeps must wake it, or the loop
    /// would not learn of the short grant until its ceiling, 150 s by default.
    #[tokio::test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    async fn test_renewal_loop_renews_short_grant_before_expiry() {
        use crate::fake_speaker::{FakeSpeaker, RenewReply};

        const GRANT: u32 = 6;
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let Some(speaker) = FakeSpeaker::bind(&["uuid:short"], GRANT, RenewReply::Grant(GRANT))
        else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no fake speaker can be bound");
            return;
        };
        // Default renewal_threshold, so the loop's ceiling is 150 s.
        let broker = test_broker().await;
        // Let the loop run its first check and go to sleep before subscribing.
        tokio::time::sleep(Duration::from_millis(100)).await;

        let registration = broker
            .register_speaker_service("127.0.0.1".parse().unwrap(), Service::AVTransport)
            .await
            .expect("registration");

        let subscribes = || -> Vec<std::time::Instant> {
            speaker
                .timed_requests()
                .into_iter()
                .filter(|(_, r)| r == "SUBSCRIBE uuid:short")
                .map(|(at, _)| at)
                .collect()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(u64::from(GRANT) + 2);
        while subscribes().len() < 2 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Unsubscribe while the speaker and the port lock are still held; a dropped
        // broker would send it only once the runtime reaps its tasks, possibly to the
        // next test's speaker.
        broker
            .unregister_speaker_service(registration)
            .await
            .expect("unregister");

        let times = subscribes();
        assert!(
            times.len() >= 2,
            "no RENEW within {GRANT} s grant: {:?}",
            speaker.requests()
        );
        let renewed_after = times[1] - times[0];
        assert!(
            renewed_after >= Duration::from_millis(2500),
            "renewed {renewed_after:?} after SUBSCRIBE, before half the {GRANT} s grant"
        );
        assert!(
            renewed_after < Duration::from_secs(u64::from(GRANT)),
            "renewed {renewed_after:?} after SUBSCRIBE, after the {GRANT} s grant expired"
        );
    }
}
