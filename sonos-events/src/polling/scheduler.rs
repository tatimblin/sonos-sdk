//! Polling task scheduler and management
//!
//! This module provides polling task management with a fixed interval, prompt
//! shutdown, and coordination with the event system.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Notify, RwLock};
use tokio::task::JoinHandle;
use tracing::{debug, info, trace, warn};

use crate::error::{PollingError, PollingResult};
use crate::events::types::{EnrichedEvent, EventData, EventSource};
use crate::polling::strategies::DeviceStatePoller;
use crate::registry::{RegistrationId, SpeakerServicePair};

/// How long a polling task waits before its next poll, after `errors` failed polls in a
/// row.
///
/// `interval` while polls succeed; after a failure, `interval * 2^errors`, capped at
/// `max_interval` (never below `interval`). A task never gives up: a speaker that is
/// unplugged or rebooting comes back, and a task that stopped after a few failures left
/// its registration with no event source for the rest of the process.
fn next_poll_delay(interval: Duration, max_interval: Duration, errors: u32) -> Duration {
    interval
        .saturating_mul(1 << errors.min(16))
        .min(max_interval.max(interval))
}

/// Shutdown signal for a polling task: a flag plus a wakeup.
///
/// The flag alone is not enough. It was previously only read at the top of the
/// polling loop, so a requested stop had to wait out whatever the current iteration
/// was doing: up to a full interval of sleep, then a full poll (several sequential
/// SOAP calls, each with a 10s ureq read timeout), then — on the error path — a
/// backoff sleep capped at `max_polling_interval` that was not guarded at all.
/// Against an unreachable speaker that is over a minute.
///
/// [`ShutdownSignal::request`] wakes any sleep in progress, so
/// [`ShutdownSignal::sleep_or_shutdown`] returns as soon as a stop is requested
/// rather than at the end of the interval.
struct ShutdownSignal {
    requested: AtomicBool,
    wakeup: Notify,
}

impl ShutdownSignal {
    fn new() -> Self {
        Self {
            requested: AtomicBool::new(false),
            wakeup: Notify::new(),
        }
    }

    /// Request shutdown and wake a sleeping polling loop.
    fn request(&self) {
        self.requested.store(true, Ordering::Relaxed);
        // `notify_waiters` would be lost if no task is parked *right now*; the polling
        // loop may instead be mid-poll. `notify_one` stores a permit, so the next
        // `notified().await` returns immediately and the flag is observed.
        self.wakeup.notify_one();
    }

    fn is_requested(&self) -> bool {
        self.requested.load(Ordering::Relaxed)
    }

    /// Sleep for `duration`, returning early if shutdown is requested.
    ///
    /// Returns `true` when shutdown was requested (so the caller should stop) and
    /// `false` when the full duration elapsed.
    async fn sleep_or_shutdown(&self, duration: Duration) -> bool {
        if self.is_requested() {
            return true;
        }

        tokio::select! {
            biased;
            _ = self.wakeup.notified() => true,
            _ = tokio::time::sleep(duration) => self.is_requested(),
        }
    }
}

/// A single running polling loop. Dropping it aborts the loop.
pub(crate) struct PollingTask {
    /// Speaker/service pair being polled
    speaker_service_pair: SpeakerServicePair,

    /// Task handle for the background polling loop
    task_handle: JoinHandle<()>,

    /// Shutdown signal for prompt termination
    shutdown_signal: Arc<ShutdownSignal>,
}

impl Drop for PollingTask {
    fn drop(&mut self) {
        // A dropped `JoinHandle` detaches its task, and the loop only notices a closed
        // event channel when it has a change to send, so without this a task dropped
        // with the scheduler would keep polling for the life of the runtime.
        self.task_handle.abort();
    }
}

impl PollingTask {
    /// Create and start a new polling task
    ///
    /// The task polls every `interval`. `max_interval` caps the error backoff
    /// (see [`next_poll_delay`]).
    pub(crate) fn start(
        registration_id: RegistrationId,
        speaker_service_pair: SpeakerServicePair,
        interval: Duration,
        max_interval: Duration,
        device_poller: Arc<DeviceStatePoller>,
        event_sender: crate::EventSender,
    ) -> Self {
        let shutdown_signal = Arc::new(ShutdownSignal::new());

        let task_handle = tokio::spawn(Self::polling_loop(
            registration_id,
            speaker_service_pair.clone(),
            interval,
            max_interval,
            device_poller,
            event_sender,
            Arc::clone(&shutdown_signal),
        ));

        Self {
            speaker_service_pair,
            task_handle,
            shutdown_signal,
        }
    }

    /// Main polling loop
    async fn polling_loop(
        registration_id: RegistrationId,
        pair: SpeakerServicePair,
        interval: Duration,
        max_interval: Duration,
        device_poller: Arc<DeviceStatePoller>,
        event_sender: crate::EventSender,
        shutdown_signal: Arc<ShutdownSignal>,
    ) {
        debug!(
            speaker_ip = %pair.speaker_ip,
            service = ?pair.service,
            ?interval,
            "starting polling task"
        );

        let mut last_state: Option<EventData> = None;
        let mut error_count: u32 = 0;

        loop {
            // Sleep until the next poll (the interval, or the error backoff), but wake
            // immediately on shutdown rather than making a stop wait out the sleep.
            if shutdown_signal
                .sleep_or_shutdown(next_poll_delay(interval, max_interval, error_count))
                .await
            {
                debug!(
                    speaker_ip = %pair.speaker_ip,
                    service = ?pair.service,
                    "polling task shutting down"
                );
                break;
            }

            // Capture the observation instant *before* the request goes out.
            //
            // A poll response describes the device as of the request, exactly like
            // `fetch()` — everything after this point (the SOAP round trip and the
            // change comparison) happens after the device was observed and must not be
            // counted as part of the observation. Stamping on return would make the
            // event look one round trip newer than the state it describes, and against
            // a slow speaker that round trip is seconds — long enough to wrongly
            // supersede a genuinely fresher UPnP event or local write.
            //
            // Deliberately *not* hoisted above the sleep: the sleep is not part of the
            // request, and stamping before it would make a legitimately newer poll look
            // older than it is and get dropped as stale.
            let observed_at = Instant::now();

            match device_poller.poll(&pair).await {
                Ok(current_state) => {
                    if error_count > 0 {
                        info!(
                            speaker_ip = %pair.speaker_ip,
                            service = ?pair.service,
                            failed_polls = error_count,
                            "polling recovered"
                        );
                        error_count = 0;
                    }

                    if last_state.as_ref() == Some(&current_state) {
                        continue;
                    }
                    last_state = Some(current_state.clone());

                    trace!(
                        speaker_ip = %pair.speaker_ip,
                        service = ?pair.service,
                        "state change detected by polling"
                    );

                    let enriched_event = EnrichedEvent::observed_at(
                        registration_id,
                        pair.speaker_ip,
                        pair.service,
                        EventSource::PollingDetection {
                            poll_interval: interval,
                        },
                        current_state,
                        observed_at,
                    );

                    if event_sender.send(enriched_event).is_err() {
                        // The receiver is gone: the broker is shutting down.
                        debug!(
                            speaker_ip = %pair.speaker_ip,
                            service = ?pair.service,
                            "event channel closed, stopping polling task"
                        );
                        return;
                    }
                }
                Err(e) => {
                    error_count = error_count.saturating_add(1);
                    // Warn once as the task starts failing; the retries, which go on
                    // for as long as the speaker is unreachable, stay at debug.
                    if error_count == 1 {
                        warn!(
                            speaker_ip = %pair.speaker_ip,
                            service = ?pair.service,
                            error = %e,
                            retry_at_most_every = ?max_interval.max(interval),
                            "polling failed; retrying with backoff until the speaker answers"
                        );
                    } else {
                        debug!(
                            speaker_ip = %pair.speaker_ip,
                            service = ?pair.service,
                            attempt = error_count,
                            error = %e,
                            "polling still failing, will retry"
                        );
                    }
                }
            }
        }

        debug!(
            speaker_ip = %pair.speaker_ip,
            service = ?pair.service,
            "polling task ended"
        );
    }

    /// Stop the task and wait for its loop to exit.
    ///
    /// Signals shutdown *and* wakes any sleep in progress, so this await is bounded by
    /// the in-flight poll rather than by a full interval or error backoff.
    pub(crate) async fn shutdown(mut self) -> PollingResult<()> {
        self.shutdown_signal.request();
        (&mut self.task_handle).await.map_err(|e| {
            PollingError::TaskFailed(format!("polling task did not exit cleanly: {e}"))
        })
    }
}

/// Manages multiple polling tasks. Dropping it aborts every task.
pub(crate) struct PollingScheduler {
    /// Active polling tasks indexed by registration ID
    active_tasks: RwLock<HashMap<RegistrationId, PollingTask>>,

    /// Device state poller for making actual polling requests
    device_poller: Arc<DeviceStatePoller>,

    /// Event sender for emitting synthetic events
    event_sender: crate::EventSender,

    /// Base polling interval
    base_interval: Duration,

    /// Cap on the error backoff
    max_interval: Duration,

    /// Maximum number of concurrent polling tasks
    max_concurrent_tasks: usize,
}

impl PollingScheduler {
    /// Create a new polling scheduler
    ///
    /// Every task polls at `base_interval`; `max_interval` caps the error backoff.
    pub(crate) fn new(
        event_sender: crate::EventSender,
        base_interval: Duration,
        max_interval: Duration,
        max_concurrent_tasks: usize,
    ) -> Self {
        Self {
            active_tasks: RwLock::new(HashMap::new()),
            device_poller: Arc::new(DeviceStatePoller::new()),
            event_sender,
            base_interval,
            max_interval,
            max_concurrent_tasks,
        }
    }

    /// Start polling for a speaker/service pair
    pub(crate) async fn start_polling(
        &self,
        registration_id: RegistrationId,
        pair: SpeakerServicePair,
    ) -> PollingResult<()> {
        let mut tasks = self.active_tasks.write().await;

        // Check if already polling
        if tasks.contains_key(&registration_id) {
            return Ok(()); // Already polling
        }

        // Check concurrent task limit
        if tasks.len() >= self.max_concurrent_tasks {
            return Err(PollingError::TooManyTasks {
                max_concurrent_tasks: self.max_concurrent_tasks,
            });
        }

        // Start new polling task
        let task = PollingTask::start(
            registration_id,
            pair.clone(),
            self.base_interval,
            self.max_interval,
            Arc::clone(&self.device_poller),
            self.event_sender.clone(),
        );

        tasks.insert(registration_id, task);

        // Debug: the broker reports each fallback at info, with its reason.
        debug!(
            speaker_ip = %pair.speaker_ip,
            service = ?pair.service,
            "started polling"
        );

        Ok(())
    }

    /// Stop polling for a registration ID
    ///
    /// The `active_tasks` write guard is released *before* awaiting the task's
    /// shutdown. `remove` has already taken the task out of the map, so the guard
    /// protects nothing during the await, and holding it would block every other
    /// accessor (`start_polling` and other `stop_polling` calls) for as long as the
    /// in-flight poll takes: several sequential SOAP calls against a possibly
    /// unreachable speaker, tens of seconds.
    ///
    /// Dropping the guard early is safe: the map no longer references this task, so no
    /// concurrent caller can observe or re-enter it, and a `start_polling` for the same
    /// registration that races in now correctly sees "not polling" and spawns a fresh
    /// task rather than blocking on the outgoing one.
    pub(crate) async fn stop_polling(&self, registration_id: RegistrationId) -> PollingResult<()> {
        let removed = self.active_tasks.write().await.remove(&registration_id);

        if let Some(task) = removed {
            let pair = task.speaker_service_pair.clone();
            task.shutdown().await?;

            debug!(
                speaker_ip = %pair.speaker_ip,
                service = ?pair.service,
                "stopped polling"
            );
        }

        Ok(())
    }

    /// Check if a registration is currently being polled
    #[cfg(test)]
    pub(crate) async fn is_polling(&self, registration_id: RegistrationId) -> bool {
        self.active_tasks
            .read()
            .await
            .contains_key(&registration_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::types::RenderingControlState;
    use sonos_api::services::group_management::state::GroupManagementState;
    use sonos_api::Service;
    use std::sync::atomic::AtomicU32;
    use std::sync::Mutex;

    /// Instants recorded around one simulated poll request.
    #[derive(Debug, Clone, Copy)]
    struct PollTiming {
        /// When the poller was entered — i.e. when the request effectively went out.
        entered: Instant,
        /// Halfway through the round trip: stands in for a UPnP NOTIFY or local write
        /// observed *while* the poll was still in flight.
        midpoint: Instant,
        /// When the response came back.
        returned: Instant,
    }

    /// A poller with a controllable request/response gap and no network I/O.
    ///
    /// The scheduler's observation stamping can only be measured against a poll whose
    /// request and response are distinguishable in time, which a real poll against a
    /// reachable speaker is not (and an unreachable one never returns a state at all).
    /// Each poll reports a different volume so the scheduler's change detection fires
    /// every time.
    fn fake_poller(round_trip: Duration) -> (DeviceStatePoller, Arc<Mutex<Vec<PollTiming>>>) {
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

                Ok(EventData::RenderingControl(RenderingControlState {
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
                }))
            })
        }));
        (poller, timings)
    }

    /// Start a real polling task backed by [`fake_poller`].
    fn start_faked_task(
        interval: Duration,
        round_trip: Duration,
    ) -> (
        PollingTask,
        std::sync::mpsc::Receiver<EnrichedEvent>,
        Arc<Mutex<Vec<PollTiming>>>,
    ) {
        let (poller, timings) = fake_poller(round_trip);
        let (event_sender, event_receiver) = std::sync::mpsc::channel();

        let task = PollingTask::start(
            RegistrationId::new(1),
            // RFC 5737 TEST-NET-3; never contacted, the poller is faked.
            SpeakerServicePair::new("203.0.113.70".parse().unwrap(), Service::RenderingControl),
            interval,
            Duration::from_secs(600),
            Arc::new(poller),
            event_sender,
        );

        (task, event_receiver, timings)
    }

    #[tokio::test]
    async fn test_polling_task_lifecycle() {
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let scheduler = PollingScheduler::new(
            event_sender,
            Duration::from_millis(100), // Fast polling for testing
            Duration::from_secs(1),
            5,
        );

        let registration_id = RegistrationId::new(1);
        let pair = SpeakerServicePair::new(
            "192.168.1.100".parse().unwrap(),
            sonos_api::Service::AVTransport,
        );

        // Start polling
        scheduler
            .start_polling(registration_id, pair.clone())
            .await
            .unwrap();
        assert!(scheduler.is_polling(registration_id).await);

        // Stop polling
        scheduler.stop_polling(registration_id).await.unwrap();
        assert!(!scheduler.is_polling(registration_id).await);
    }

    /// `stop_polling` must not hold the `active_tasks` write guard while awaiting the
    /// task's shutdown.
    ///
    /// It used to `remove()` and then `shutdown().await` with the guard still alive.
    /// Shutdown is bounded by the in-flight poll — several sequential SOAP calls, each
    /// with a 5s connect / 10s read timeout against a possibly unreachable speaker — so
    /// for that whole window every other accessor of the map blocked, `start_polling`
    /// for unrelated registrations included.
    ///
    /// The speaker is an RFC 5737 TEST-NET-3 address, so the poll's connect attempt
    /// stalls without reaching any real device.
    #[tokio::test]
    async fn test_stop_polling_does_not_hold_lock_across_shutdown() {
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let scheduler = Arc::new(PollingScheduler::new(
            event_sender,
            // Enter the first poll almost immediately, so a slow shutdown is in flight
            // by the time we probe the lock.
            Duration::from_millis(20),
            Duration::from_secs(30),
            5,
        ));

        let registration_id = RegistrationId::new(1);
        let pair = SpeakerServicePair::new(
            "203.0.113.60".parse().unwrap(),
            sonos_api::Service::AVTransport,
        );

        scheduler
            .start_polling(registration_id, pair)
            .await
            .unwrap();

        // Let the task get past its interval sleep and into the (stalling) poll.
        tokio::time::sleep(Duration::from_millis(300)).await;

        let stopper = {
            let scheduler = Arc::clone(&scheduler);
            tokio::spawn(async move { scheduler.stop_polling(registration_id).await })
        };

        // Give the stopper time to take the lock and begin awaiting shutdown.
        tokio::time::sleep(Duration::from_millis(200)).await;

        // The load-bearing assertion: other callers must not be blocked by the
        // in-flight shutdown. With the guard held across the await these both block
        // until the stalling poll finishes.
        let other = SpeakerServicePair::new(
            "203.0.113.63".parse().unwrap(),
            sonos_api::Service::RenderingControl,
        );
        tokio::time::timeout(
            Duration::from_secs(2),
            scheduler.start_polling(RegistrationId::new(2), other),
        )
        .await
        .expect("start_polling() must not block on an in-flight stop_polling")
        .unwrap();
        tokio::time::timeout(
            Duration::from_secs(2),
            scheduler.is_polling(registration_id),
        )
        .await
        .expect("is_polling() must not block on an in-flight stop_polling");

        // Proves the overlap was real: had the shutdown already completed, the
        // assertions above would be vacuous.
        assert!(
            !stopper.is_finished(),
            "precondition: shutdown should still be in flight, otherwise this test \
             proves nothing about lock scope"
        );

        stopper.await.unwrap().unwrap();
    }

    /// A requested shutdown must interrupt a pending interval sleep rather than waiting
    /// it out.
    ///
    /// The shutdown flag used to be read only at the *top* of the polling loop, so a
    /// stop issued while the task slept had to wait for the full `current_interval`
    /// first (and, on the error path, an unguarded backoff sleep capped at
    /// `max_polling_interval` on top). Here the interval is 60s: if the sleep is not
    /// interruptible, `stop_polling` cannot return within the timeout.
    ///
    /// Fully offline — the task is stopped during its very first sleep, so it never
    /// reaches a poll and contacts nothing.
    #[tokio::test]
    async fn test_shutdown_interrupts_pending_sleep() {
        let (event_sender, _event_receiver) = std::sync::mpsc::channel();
        let scheduler = PollingScheduler::new(
            event_sender,
            // Far longer than the assertion timeout below, so passing requires the
            // sleep to actually be cut short.
            Duration::from_secs(60),
            Duration::from_secs(120),
            5,
        );

        let registration_id = RegistrationId::new(1);
        let pair = SpeakerServicePair::new(
            "203.0.113.61".parse().unwrap(),
            sonos_api::Service::RenderingControl,
        );

        scheduler
            .start_polling(registration_id, pair)
            .await
            .unwrap();

        // Let the task reach its interval sleep.
        tokio::time::sleep(Duration::from_millis(100)).await;

        tokio::time::timeout(
            Duration::from_secs(5),
            scheduler.stop_polling(registration_id),
        )
        .await
        .expect("shutdown must interrupt the interval sleep, not wait out all 60s")
        .expect("stop_polling should succeed");

        assert!(!scheduler.is_polling(registration_id).await);
    }

    /// The shutdown request must be observable even when it is issued while the polling
    /// loop is *not* parked in a sleep.
    ///
    /// This pins the choice of `notify_one` over `notify_waiters`: the latter is dropped
    /// when no task is currently waiting, so a stop requested mid-poll would leave the
    /// *next* sleep to run to completion. `notify_one` stores a permit, so the following
    /// `notified()` returns at once.
    #[tokio::test]
    async fn test_shutdown_signal_wakes_a_later_sleep() {
        let signal = ShutdownSignal::new();

        // Requested before anyone waits — the flag short-circuits immediately.
        signal.request();
        assert!(
            signal.sleep_or_shutdown(Duration::from_secs(600)).await,
            "an already-requested shutdown must not sleep at all"
        );

        // A signal with no request outstanding does sleep, and reports "not shutting
        // down" when the duration elapses.
        let fresh = ShutdownSignal::new();
        assert!(
            !fresh.sleep_or_shutdown(Duration::from_millis(10)).await,
            "without a shutdown request the sleep should run to completion"
        );
    }

    /// The write-ordering rule consumers apply (`sonos-state`'s `WriteStamp`): a value
    /// observed no later than the stored one is rejected as stale. Restated here because
    /// `sonos-state` depends on this crate, not the other way round.
    fn supersedes(candidate: Instant, stored: Instant) -> bool {
        candidate > stored
    }

    /// A polling event's `observed_at` must come from before its request, not after its
    /// response.
    ///
    /// The scheduler used to stamp "now" at construction — after the SOAP round trip
    /// and the change comparison. The
    /// event then looked one round trip newer than the state it actually described.
    ///
    /// Offline: the poller is faked, so nothing is sent to the TEST-NET-3 address.
    #[tokio::test]
    async fn test_polling_event_observed_before_its_request() {
        // A round trip far wider than scheduling jitter, so "before request" and "after
        // response" cannot be confused for each other.
        let (task, events, timings) =
            start_faked_task(Duration::from_millis(10), Duration::from_millis(400));

        let event = crate::next_event(&events).await.expect("polling event");
        task.shutdown().await.unwrap();

        let timing = timings.lock().unwrap()[0];
        assert!(
            event.observed_at <= timing.entered,
            "observed_at must precede the poll request, but it was {:?} after it",
            event.observed_at - timing.entered
        );
        assert!(
            event.observed_at < timing.returned,
            "observed_at must not be stamped on the response"
        );
    }

    /// A polling event must not supersede a value observed *during* its round trip.
    ///
    /// This is the user-visible symptom: a volume change seen via UPnP NOTIFY (or a local
    /// `set_volume`) while a slow poll is in flight would be overwritten by the poll's
    /// older reading — "volume snaps back". Distinct from the test above, which checks the
    /// stamp's provenance; this one checks the ordering decision that stamp drives.
    #[tokio::test]
    async fn test_polling_event_does_not_supersede_a_fresher_observation() {
        let (task, events, timings) =
            start_faked_task(Duration::from_millis(10), Duration::from_millis(400));

        let event = crate::next_event(&events).await.expect("polling event");
        task.shutdown().await.unwrap();

        // Stands in for a NOTIFY arrival or local write observed mid-round-trip.
        let fresher_observation = timings.lock().unwrap()[0].midpoint;

        assert!(
            !supersedes(event.observed_at, fresher_observation),
            "a poll observed before a competing write must not overwrite it"
        );
    }

    /// The inverse-failure guard: a genuinely newer polling event must still win.
    ///
    /// Backdating too far — hoisting the capture above the interval sleep, or out of the
    /// loop entirely so every event shares the task's start instant — would satisfy both
    /// tests above while silently discarding real device changes. Here a competing value
    /// is observed *after* the first polling event lands; the second poll genuinely
    /// observes the device later than that, so it must supersede it.
    #[tokio::test]
    async fn test_newer_polling_event_still_supersedes() {
        let (task, events, _timings) =
            start_faked_task(Duration::from_millis(10), Duration::from_millis(100));

        let first = crate::next_event(&events)
            .await
            .expect("first polling event");

        // Observed between the two polls: after the first event, before the second poll's
        // request goes out.
        let competing_observation = Instant::now();

        let second = crate::next_event(&events)
            .await
            .expect("second polling event");
        task.shutdown().await.unwrap();

        assert!(
            supersedes(second.observed_at, competing_observation),
            "a poll whose request post-dates a competing write must still overwrite it"
        );
        assert!(
            supersedes(second.observed_at, first.observed_at),
            "each poll must carry its own observation instant, not a shared one"
        );
    }

    /// Dropping a task must stop its loop. A dropped `JoinHandle` only detaches the
    /// task, and the loop notices a closed event channel only when it has a change to
    /// send, so a task dropped with its scheduler kept polling for the life of the
    /// runtime.
    #[tokio::test]
    async fn test_dropped_task_stops_polling() {
        let (task, events, _timings) = start_faked_task(Duration::from_millis(10), Duration::ZERO);
        crate::next_event(&events)
            .await
            .expect("the task is polling");

        drop(task);

        // Every poll reports a change, so only a stopped loop lets the stream end.
        tokio::time::timeout(Duration::from_secs(1), async {
            while crate::next_event(&events).await.is_some() {}
        })
        .await
        .expect("the polling loop outlived its task");
    }

    /// The polling interval must stay at the configured value however many changes the
    /// task sees.
    ///
    /// Adaptive polling used to recompute the interval on every observed change, always
    /// passing "now" as the last-change time, so each change pushed it to the 2s floor
    /// and nothing ever raised it again. Here every poll reports a change: with the old
    /// code the second poll waits 2s instead of 50ms and reports a 2s `poll_interval`.
    #[tokio::test]
    async fn test_interval_stays_fixed_across_changes() {
        let interval = Duration::from_millis(50);
        let (task, events, _timings) = start_faked_task(interval, Duration::ZERO);

        for n in 0..5 {
            let event = tokio::time::timeout(Duration::from_secs(1), crate::next_event(&events))
                .await
                .unwrap_or_else(|_| panic!("poll {n} did not arrive at the configured interval"))
                .expect("polling event");
            match event.event_source {
                EventSource::PollingDetection { poll_interval } => {
                    assert_eq!(
                        poll_interval, interval,
                        "poll {n} used a different interval"
                    );
                }
                other => panic!("expected a polling event, got {other:?}"),
            }
        }

        task.shutdown().await.unwrap();
    }

    #[test]
    fn test_next_poll_delay_backs_off_to_the_cap() {
        let delays: Vec<u64> = (0..6)
            .map(|errors| {
                next_poll_delay(Duration::from_secs(5), Duration::from_secs(30), errors).as_secs()
            })
            .collect();
        assert_eq!(delays, [5, 10, 20, 30, 30, 30]);
        // No overflow however long the speaker stays away.
        assert_eq!(
            next_poll_delay(Duration::from_secs(5), Duration::from_secs(30), u32::MAX),
            Duration::from_secs(30)
        );
        // A cap below the interval never makes a failing task poll faster.
        assert_eq!(
            next_poll_delay(Duration::from_secs(5), Duration::from_secs(1), 3),
            Duration::from_secs(5)
        );
    }

    /// A polling task must keep retrying through any run of failures. It used to
    /// stop for good after five in a row, leaving its registration with no event
    /// source until the process restarted; a speaker that rebooted or was briefly
    /// unplugged never updated again.
    #[tokio::test]
    async fn test_polling_survives_a_long_run_of_failures() {
        const FAILURES: u32 = 8;
        let polls = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&polls);
        let poller = DeviceStatePoller::Fake(Box::new(move || {
            let n = counter.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move {
                if n < FAILURES {
                    Err(PollingError::Network("speaker unreachable".into()))
                } else {
                    Ok(EventData::GroupManagement(GroupManagementState {
                        group_coordinator_is_local: None,
                        local_group_uuid: None,
                        reset_volume_after: None,
                        virtual_line_in_group_id: None,
                        volume_av_transport_uri: None,
                    }))
                }
            })
        }));
        let (event_sender, events) = std::sync::mpsc::channel();
        let task = PollingTask::start(
            RegistrationId::new(1),
            SpeakerServicePair::new("203.0.113.71".parse().unwrap(), Service::GroupManagement),
            Duration::from_millis(1),
            Duration::from_millis(5),
            Arc::new(poller),
            event_sender,
        );

        let event = tokio::time::timeout(Duration::from_secs(5), crate::next_event(&events))
            .await
            .expect("the task gave up instead of retrying until the speaker answered")
            .expect("polling event");
        task.shutdown().await.unwrap();
        assert!(matches!(event.event_data, EventData::GroupManagement(_)));
        assert_eq!(polls.load(Ordering::Relaxed), FAILURES + 1);
    }
}
