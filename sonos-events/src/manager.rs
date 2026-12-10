//! Sync-first Sonos Event Manager
//!
//! Provides a fully synchronous API for managing Sonos event subscriptions.
//! All async operations are hidden in a background worker thread; the
//! reference counting and the grace period are [`sublease`]'s, with its timer
//! driven by that worker rather than a thread of its own.

use std::net::IpAddr;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Duration;

use sublease::{Lease, Pool, TeardownError, Transport};
use tokio::sync::mpsc as tokio_mpsc;

use crate::EnrichedEvent;
use sonos_api::{Service, SpeakerId};

use crate::manager_error::{EventManagerError, Result};
use crate::worker::{spawn_event_worker, Clock, Command, Config};

/// How long a `(ip, service)` subscription outlives its last [`WatchGuard`].
const GRACE_PERIOD: Duration = Duration::from_millis(50);

// ============================================================================
// WatchRegistry trait
// ============================================================================

/// Trait for managing the watched-property set.
///
/// Defined here, implemented by `StateManager` in sonos-state, which depends on
/// this crate; the trait lets this crate call back into it.
///
/// # Implementor contract
///
/// [`subscription_ended`](WatchRegistry::subscription_ended)
/// runs **inside the subscription pool's lock**, on the event worker's thread,
/// as part of tearing a subscription down. That is what orders it against a
/// concurrent `acquire_watch` (see [`SonosEventManager::acquire_watch`]).
/// The one exception is the pool's final teardown: once the manager and every
/// [`WatchGuard`] are gone, it runs without the lock (nothing is left to race
/// it) on whichever thread dropped the last of them.
/// [`unregister_watch`](WatchRegistry::unregister_watch) runs on whichever
/// thread drops a [`WatchGuard`], outside the pool's lock.
/// Implementations of both must therefore be:
///
/// - short and non-blocking: no network or disk I/O, no sleeping, no waiting
///   on another thread;
/// - free of re-entry into `SonosEventManager`, and must never drop a
///   [`WatchGuard`] (both take the pool's lock, which is not reentrant);
/// - tolerant of being called for a `(ip, service)` pair they know nothing
///   about.
///
/// A **panic** is caught by the pool and logged, and costs only that one
/// teardown. A **hang** blocks every later subscribe and teardown, and the
/// event worker with them.
pub trait WatchRegistry: Send + Sync + 'static {
    /// Register a property as watched (called during acquire_watch). Each
    /// call is one hold, balanced by one [`unregister_watch`](Self::unregister_watch).
    fn register_watch(&self, speaker_id: &SpeakerId, key: &'static str, service: Service);

    /// Release the hold one [`WatchGuard`] took on `(speaker_id, key)`.
    ///
    /// Called as the guard drops, at once: the pair stops being watched when
    /// its own last guard goes, even while other guards keep the `(ip,
    /// service)` subscription open, or the grace period keeps it alive.
    fn unregister_watch(&self, speaker_id: &SpeakerId, key: &'static str);

    /// The `(ip, service)` subscription was torn down: the grace period after
    /// its last guard expired. Every guard on it has already been unregistered.
    fn subscription_ended(&self, ip: IpAddr, service: Service);
}

// ============================================================================
// Transport
// ============================================================================

/// What the pool subscribes and unsubscribes: one GENA subscription per
/// `(ip, service)`, driven through the worker's command queue.
///
/// Both methods run under the pool's lock (except the final teardown, which
/// runs on whichever thread drops the pool last), so they only enqueue: an
/// unbounded `send` never blocks, and the network call happens later on the
/// worker.
pub(crate) struct SonosTransport {
    command_tx: tokio_mpsc::UnboundedSender<Command>,
    registry: Arc<dyn WatchRegistry>,
}

impl Transport for SonosTransport {
    type Key = (IpAddr, Service);
    type Error = EventManagerError;

    fn subscribe(&self, &(ip, service): &Self::Key) -> Result<()> {
        self.command_tx
            .send(Command::Subscribe { ip, service })
            .map_err(|_| EventManagerError::WorkerDisconnected)
    }

    /// Unsubscribe, then tell the registry the subscription has ended.
    ///
    /// Both happen here, under the pool's lock, rather than after it, because
    /// `acquire_watch` registers only once its `lease` has returned. A lease
    /// racing this teardown therefore waits for the registry to hear of the
    /// end and registers after it, never before.
    fn unsubscribe(&self, &(ip, service): &Self::Key) -> Result<()> {
        let sent = self.command_tx.send(Command::Unsubscribe { ip, service });
        self.registry.subscription_ended(ip, service);
        sent.map_err(|_| EventManagerError::WorkerDisconnected)
    }
}

/// Where the pool reports a teardown that failed.
fn log_teardown_error(e: TeardownError<(IpAddr, Service), EventManagerError>) {
    let (ip, service) = e.key;
    match e.error {
        // The worker is gone, so nothing is renewed anyway: expected on drop.
        Some(error) => tracing::debug!(%ip, ?service, %error, "teardown not sent"),
        None => tracing::error!(
            %ip,
            ?service,
            "teardown panicked (WatchRegistry::subscription_ended?); \
             the registry may be stale for that service"
        ),
    }
}

// ============================================================================
// WatchGuard
// ============================================================================

/// RAII guard holding one subscription ref count and one watch of its
/// `(speaker_id, key)` pair.
///
/// Each guard represents exactly one reference. When dropped, it unregisters
/// its pair at once, then decrements the ref count. If that reaches zero, a
/// 50ms grace period starts — if no new `watch()` arrives, the UPnP
/// subscription is torn down.
///
/// Not `Clone`, not `Copy`. Each guard is one hold. The guard also keeps the
/// worker's command channel open, so the worker outlives the manager for as
/// long as any guard does.
#[must_use = "dropping the guard immediately starts the grace period"]
pub struct WatchGuard {
    lease: Option<Lease<SonosTransport>>,
    pair: (SpeakerId, &'static str),
    registry: Arc<dyn WatchRegistry>,
    clock: Arc<Clock>,
    commands: tokio_mpsc::UnboundedSender<Command>,
}

impl std::fmt::Debug for WatchGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchGuard")
            .field("lease", &self.lease)
            .field("pair", &self.pair)
            .finish_non_exhaustive()
    }
}

impl Drop for WatchGuard {
    /// Unregister the pair, then release the lease, on a clock brought up to
    /// date first so its grace period counts from now, then wake the worker:
    /// it may be sleeping towards a later teardown, or none.
    fn drop(&mut self) {
        self.registry.unregister_watch(&self.pair.0, self.pair.1);
        self.clock.sync();
        drop(self.lease.take());
        let _ = self.commands.send(Command::Nudge);
    }
}

// Compile-time assertion: WatchGuard must be Send
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<WatchGuard>();
};

// ============================================================================
// SonosEventManager
// ============================================================================

/// Sync-first event manager for Sonos devices
///
/// Provides a fully synchronous API while managing async event subscriptions
/// in a background thread. All methods are blocking.
pub struct SonosEventManager {
    pool: Pool<SonosTransport>,
    registry: Arc<dyn WatchRegistry>,
    clock: Arc<Clock>,
    commands: tokio_mpsc::UnboundedSender<Command>,
    _worker: JoinHandle<()>,
}

impl SonosEventManager {
    /// Create a SonosEventManager and spawn its worker thread, returning it with
    /// the stream of events from every subscription.
    ///
    /// `registry` is told of every watch as it is acquired, and of every
    /// service whose subscription is torn down. The receiver is the one
    /// consumer of events: iterating it blocks until the next event, and ends
    /// once the worker has shut down.
    ///
    /// This is a synchronous operation - no `.await` required. It cannot fail:
    /// the worker builds its runtime and callback server on its own thread, and
    /// logs and exits if either fails, after which every `acquire_watch`
    /// returns [`EventManagerError::WorkerDisconnected`].
    pub fn new(registry: Arc<dyn WatchRegistry>) -> (Self, mpsc::Receiver<EnrichedEvent>) {
        Self::with_config(registry, Config::default())
    }

    pub(crate) fn with_config(
        registry: Arc<dyn WatchRegistry>,
        config: Config,
    ) -> (Self, mpsc::Receiver<EnrichedEvent>) {
        let (command_tx, command_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();
        let clock = Arc::new(Clock::new());
        let worker = spawn_event_worker(command_rx, event_tx, Arc::clone(&clock), config);
        (
            Self::assemble(command_tx, registry, worker, clock, |pool| pool),
            event_rx,
        )
    }

    fn assemble(
        command_tx: tokio_mpsc::UnboundedSender<Command>,
        registry: Arc<dyn WatchRegistry>,
        worker: JoinHandle<()>,
        clock: Arc<Clock>,
        configure: impl FnOnce(sublease::Builder<SonosTransport>) -> sublease::Builder<SonosTransport>,
    ) -> Self {
        // The channel closes once the manager, every guard and the pool's state
        // are gone: after the pool's last teardown has been enqueued, which the
        // worker then drains before it exits.
        let transport = SonosTransport {
            command_tx: command_tx.clone(),
            registry: Arc::clone(&registry),
        };
        // The worker drives this timer from its loop: no timer thread.
        let builder = Pool::builder(transport)
            .grace(GRACE_PERIOD)
            .timer(clock.timer.clone())
            .on_error(log_teardown_error);
        Self {
            pool: configure(builder).build(),
            registry,
            clock,
            commands: command_tx,
            _worker: worker,
        }
    }

    /// Acquire a watch on a property, returning an RAII guard.
    ///
    /// Takes a lease on the `(ip, service)` subscription, subscribing if this
    /// is the first one and cancelling a pending teardown if one is in its
    /// grace period. Then registers the `(speaker_id, key)` pair in the
    /// [`WatchRegistry`] so that change events are forwarded for it.
    ///
    /// The order is load-bearing: a teardown reports the end of the
    /// subscription under the pool's lock (see `SonosTransport`), and `lease`
    /// takes that lock, so registering *after* it means the registry never
    /// hears of the end after this registration.
    ///
    /// # Errors
    ///
    /// [`EventManagerError::WorkerDisconnected`] if a subscription was needed
    /// and the worker is gone. Nothing is registered or held in that case.
    pub fn acquire_watch(
        &self,
        speaker_id: &SpeakerId,
        property_key: &'static str,
        ip: IpAddr,
        service: Service,
    ) -> Result<WatchGuard> {
        let lease = self.pool.lease((ip, service))?;
        self.registry
            .register_watch(speaker_id, property_key, service);
        Ok(WatchGuard {
            lease: Some(lease),
            pair: (speaker_id.clone(), property_key),
            registry: Arc::clone(&self.registry),
            clock: Arc::clone(&self.clock),
            commands: self.commands.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use sublease::ManualTimer;

    const IP: &str = "192.168.1.100";
    /// Bounds every wait, so a regression fails instead of hanging.
    const PATIENCE: Duration = Duration::from_secs(5);

    /// A manager with no worker: the test holds the command queue instead, so
    /// it can assert exactly what was sent, and the virtual clock.
    fn manager_with(
        registry: Arc<dyn WatchRegistry>,
    ) -> (
        SonosEventManager,
        tokio_mpsc::UnboundedReceiver<Command>,
        ManualTimer,
    ) {
        let (command_tx, command_rx) = tokio_mpsc::unbounded_channel();
        let timer = ManualTimer::new();
        let manager = SonosEventManager::assemble(
            command_tx,
            registry,
            std::thread::spawn(|| {}),
            Arc::new(Clock::new()),
            |pool| pool.timer(timer.clone()),
        );
        (manager, command_rx, timer)
    }

    fn sent(rx: &mut tokio_mpsc::UnboundedReceiver<Command>) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|cmd| match cmd {
                Command::Subscribe { service, .. } => Some(format!("sub {service:?}")),
                Command::Unsubscribe { service, .. } => Some(format!("unsub {service:?}")),
                Command::Nudge => None,
            })
            .collect()
    }

    fn watch(manager: &SonosEventManager, key: &'static str, service: Service) -> WatchGuard {
        manager
            .acquire_watch(
                &SpeakerId::new("RINCON_123"),
                key,
                IP.parse().unwrap(),
                service,
            )
            .unwrap()
    }

    /// Records the order of registry calls.
    #[derive(Default)]
    struct OrderingRegistry {
        events: Mutex<Vec<&'static str>>,
    }

    impl OrderingRegistry {
        fn events(&self) -> Vec<&'static str> {
            self.events.lock().unwrap().clone()
        }
    }

    impl WatchRegistry for OrderingRegistry {
        fn register_watch(&self, _: &SpeakerId, _: &'static str, _: Service) {
            self.events.lock().unwrap().push("register");
        }
        fn unregister_watch(&self, _: &SpeakerId, _: &'static str) {
            self.events.lock().unwrap().push("release");
        }
        fn subscription_ended(&self, _: IpAddr, _: Service) {
            self.events.lock().unwrap().push("end");
        }
    }

    /// An `OrderingRegistry` whose `subscription_ended` reports that it has started,
    /// then parks until the test releases it: a teardown held open on demand.
    /// Parks only the first time, so later teardowns (pool drop) run freely.
    struct ParkingRegistry {
        log: OrderingRegistry,
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl ParkingRegistry {
        /// The registry, a receiver that fires when `subscription_ended` is entered,
        /// and a sender that lets it finish.
        fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let registry = Arc::new(Self {
                log: OrderingRegistry::default(),
                entered: Mutex::new(entered_tx),
                release: Mutex::new(Some(release_rx)),
            });
            (registry, entered_rx, release_tx)
        }
    }

    impl WatchRegistry for ParkingRegistry {
        fn register_watch(&self, id: &SpeakerId, key: &'static str, service: Service) {
            self.log.register_watch(id, key, service);
        }
        fn unregister_watch(&self, id: &SpeakerId, key: &'static str) {
            self.log.unregister_watch(id, key);
        }
        fn subscription_ended(&self, ip: IpAddr, service: Service) {
            let _ = self.entered.lock().unwrap().send(());
            let release = self.release.lock().unwrap().take();
            if let Some(release) = release {
                let _ = release.recv_timeout(PATIENCE);
            }
            self.log.subscription_ended(ip, service);
        }
    }

    /// Arm a teardown for one RenderingControl watch and start expiring it on
    /// another thread; returns once that thread is parked inside `subscription_ended`.
    fn park_a_teardown(
        manager: &SonosEventManager,
        timer: ManualTimer,
        entered: &mpsc::Receiver<()>,
    ) -> std::thread::JoinHandle<()> {
        drop(watch(manager, "volume", Service::RenderingControl));
        timer.advance_silently(GRACE_PERIOD);
        let expiry = std::thread::spawn(move || timer.fire_due());
        entered
            .recv_timeout(PATIENCE)
            .expect("the teardown never reached the registry");
        expiry
    }

    /// Two watches on one service share one subscription. Each guard releases
    /// its own pair as it drops; the teardown waits out the grace period and
    /// then both unsubscribes and reports the end.
    #[test]
    fn test_shared_subscription_torn_down_after_grace() {
        let registry = Arc::new(OrderingRegistry::default());
        let (manager, mut rx, timer) = manager_with(registry.clone());

        let volume = watch(&manager, "volume", Service::RenderingControl);
        let mute = watch(&manager, "mute", Service::RenderingControl);
        drop(volume);
        assert_eq!(registry.events(), ["register", "register", "release"]);
        drop(mute);

        timer.advance(GRACE_PERIOD / 2);
        assert_eq!(sent(&mut rx), ["sub RenderingControl"]);
        assert_eq!(
            registry.events(),
            ["register", "register", "release", "release"]
        );

        timer.advance(GRACE_PERIOD);
        assert_eq!(sent(&mut rx), ["unsub RenderingControl"]);
        assert_eq!(
            registry.events(),
            ["register", "register", "release", "release", "end"]
        );
    }

    /// The acceptance gate: a re-acquire racing an expiry must end up
    /// subscribed *and registered*.
    ///
    /// The teardown is parked inside `subscription_ended` while the re-acquire
    /// starts. Its `lease` blocks on the pool's lock until the teardown has
    /// finished, then subscribes afresh and registers last, whatever the
    /// scheduling. Registering before the lease lets it land during the sleep,
    /// so the registry hears the old subscription end after the new watch began.
    #[test]
    fn test_expiry_racing_reacquire_keeps_the_watch_registered() {
        let (registry, entered, release) = ParkingRegistry::new();
        let (manager, mut rx, timer) = manager_with(registry.clone());
        let manager = Arc::new(manager);

        let expiry = park_a_teardown(&manager, timer, &entered);
        let reacquire = {
            let manager = Arc::clone(&manager);
            std::thread::spawn(move || watch(&manager, "volume", Service::RenderingControl))
        };
        std::thread::sleep(Duration::from_millis(20));
        release.send(()).unwrap();

        expiry.join().unwrap();
        let reacquired = reacquire.join().unwrap();
        assert_eq!(
            registry.log.events(),
            ["register", "release", "end", "register"]
        );
        assert_eq!(
            sent(&mut rx),
            [
                "sub RenderingControl",
                "unsub RenderingControl",
                "sub RenderingControl"
            ]
        );
        drop(reacquired);
    }

    /// Dropping the manager while a teardown is mid-flight must neither block
    /// nor panic: the teardown finishes on its own thread, exactly once.
    #[test]
    fn test_manager_drop_during_teardown() {
        let (registry, entered, release) = ParkingRegistry::new();
        let (manager, mut rx, timer) = manager_with(registry.clone());

        let expiry = park_a_teardown(&manager, timer, &entered);
        let start = std::time::Instant::now();
        drop(manager);
        assert!(start.elapsed() < Duration::from_secs(1));

        release.send(()).unwrap();
        assert!(expiry.join().is_ok(), "the teardown thread must not panic");
        assert_eq!(registry.log.events(), ["register", "release", "end"]);
        assert_eq!(
            sent(&mut rx),
            ["sub RenderingControl", "unsub RenderingControl"]
        );
    }

    /// A key still in its grace period when the manager drops is torn down,
    /// and its `Unsubscribe` is queued *before* the channel closes, so the
    /// worker drains it rather than exiting first.
    #[test]
    fn test_drop_tears_down_keys_in_grace() {
        let registry = Arc::new(OrderingRegistry::default());
        let (manager, mut rx, _timer) = manager_with(registry.clone());

        drop(watch(&manager, "volume", Service::RenderingControl));
        drop(manager);

        assert_eq!(
            sent(&mut rx),
            ["sub RenderingControl", "unsub RenderingControl"]
        );
        assert!(
            matches!(
                rx.try_recv(),
                Err(tokio_mpsc::error::TryRecvError::Disconnected)
            ),
            "the channel must close once the last teardown is queued"
        );
        assert_eq!(registry.events(), ["register", "release", "end"]);
    }

    /// A registry whose first `subscription_ended` panics. The backtrace is expected.
    #[derive(Default)]
    struct PanickingRegistry {
        calls: AtomicUsize,
    }

    impl WatchRegistry for PanickingRegistry {
        fn register_watch(&self, _: &SpeakerId, _: &'static str, _: Service) {}
        fn unregister_watch(&self, _: &SpeakerId, _: &'static str) {}
        fn subscription_ended(&self, ip: IpAddr, service: Service) {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("registry panic on {ip}:{service:?} (expected by this test)");
            }
        }
    }

    /// One panicking registry callback costs one teardown, not the timer.
    #[test]
    fn test_registry_panic_costs_one_teardown() {
        let registry = Arc::new(PanickingRegistry::default());
        let (manager, mut rx, timer) = manager_with(registry.clone());

        drop(watch(&manager, "volume", Service::RenderingControl));
        drop(watch(&manager, "playback_state", Service::AVTransport));
        timer.advance(GRACE_PERIOD);
        assert_eq!(registry.calls.load(Ordering::SeqCst), 2);

        // Still usable: the next teardown runs too.
        drop(watch(&manager, "volume", Service::RenderingControl));
        timer.advance(GRACE_PERIOD);
        assert_eq!(registry.calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            sent(&mut rx).len(),
            6,
            "three subscribes, three unsubscribes"
        );
    }

    /// A failed subscribe holds nothing and registers nothing.
    #[test]
    fn test_acquire_with_worker_gone_registers_nothing() {
        let registry = Arc::new(OrderingRegistry::default());
        let (manager, rx, _timer) = manager_with(registry.clone());
        drop(rx);

        let result = manager.acquire_watch(
            &SpeakerId::new("RINCON_123"),
            "volume",
            IP.parse().unwrap(),
            Service::RenderingControl,
        );
        assert!(matches!(result, Err(EventManagerError::WorkerDisconnected)));
        assert!(registry.events().is_empty());
    }

    /// The real constructor: a worker that also drives the pool's timer. The watch
    /// is on loopback, so the worker's SUBSCRIBE never leaves the machine. It goes
    /// to port 1400, so it holds the lock the fake-speaker tests take: otherwise it
    /// would consume a SID another test scripted.
    #[test]
    fn test_new_smoke() {
        let _port = crate::SPEAKER_PORT_LOCK.blocking_lock();
        let registry = Arc::new(OrderingRegistry::default());
        let (manager, events) = SonosEventManager::new(registry.clone());

        let guard = manager
            .acquire_watch(
                &SpeakerId::new("RINCON_123"),
                "volume",
                IpAddr::from([127, 0, 0, 1]),
                Service::RenderingControl,
            )
            .unwrap();
        drop(guard);
        let deadline = std::time::Instant::now() + PATIENCE;
        while registry.events().len() < 3 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(registry.events(), ["register", "release", "end"]);

        // Hold the port lock until the worker has exited: the registry hears of
        // the end when the grace period ends, before the registration's task has
        // necessarily sent its SUBSCRIBE, which would otherwise reach the next
        // test's fake speaker. The receiver disconnects once the worker has closed
        // its registrations and shut down.
        drop(manager);
        let deadline = std::time::Instant::now() + PATIENCE;
        loop {
            match events.recv_timeout(Duration::from_millis(50)) {
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                _ => assert!(
                    std::time::Instant::now() < deadline,
                    "the worker did not exit"
                ),
            }
        }
    }

    /// A NOTIFY reaches the event receiver through the real worker: the speaker sends
    /// it to the callback URL the worker subscribed with, and it comes out of the
    /// receiver as a UPnP event.
    #[test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    fn test_notify_reaches_the_event_receiver() {
        use crate::fake_speaker::{FakeSpeaker, RenewReply};
        use std::io::{Read, Write};

        let _port = crate::SPEAKER_PORT_LOCK.blocking_lock();
        let Some(speaker) = FakeSpeaker::bind(&["uuid:rc"], 1800, RenewReply::Grant(1800)) else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no fake speaker can be bound");
            return;
        };
        let (manager, events) = SonosEventManager::new(Arc::new(OrderingRegistry::default()));
        let guard = manager
            .acquire_watch(
                &SpeakerId::new("RINCON_123"),
                "volume",
                IpAddr::from([127, 0, 0, 1]),
                Service::RenderingControl,
            )
            .unwrap();

        let deadline = std::time::Instant::now() + PATIENCE;
        let callback = loop {
            if let Some(url) = speaker.callback_url() {
                break url;
            }
            assert!(std::time::Instant::now() < deadline, "no SUBSCRIBE arrived");
            std::thread::sleep(Duration::from_millis(5));
        };
        // `http://<ip>:<port>`, with or without a path.
        let (host, path) = callback
            .trim_start_matches("http://")
            .split_once('/')
            .unwrap_or((callback.trim_start_matches("http://"), ""));
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;&lt;InstanceID val="0"&gt;&lt;Volume channel="Master" val="25"/&gt;&lt;/InstanceID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;
        let mut stream = std::net::TcpStream::connect(host).expect("callback server");
        write!(
            stream,
            "NOTIFY /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: text/xml\r\n\
             NT: upnp:event\r\nNTS: upnp:propchange\r\nSID: uuid:rc\r\nSEQ: 0\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response:?}");

        let event = events
            .recv_timeout(PATIENCE)
            .expect("the NOTIFY must come out of the event receiver");
        assert_eq!(event.service, Service::RenderingControl);
        assert!(
            matches!(
                event.event_source,
                crate::EventSource::UPnPNotification { .. }
            ),
            "{:?}",
            event.event_source
        );

        // Unsubscribe while the speaker and the port lock are still held, so the
        // UNSUBSCRIBE cannot reach the next test's speaker.
        drop(guard);
        let deadline = std::time::Instant::now() + PATIENCE;
        while !speaker
            .requests()
            .iter()
            .any(|r| r == "UNSUBSCRIBE uuid:rc")
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            speaker
                .requests()
                .iter()
                .any(|r| r == "UNSUBSCRIBE uuid:rc"),
            "{:?}",
            speaker.requests()
        );
    }

    // ------------------------------------------------------------------------
    // Through the real worker
    // ------------------------------------------------------------------------

    use crate::fake_speaker::{FakeSpeaker, RenewReply, Script};
    use crate::registration::machine::Timing;
    use crate::worker::WORKER_THREAD;

    const LOOPBACK: [u8; 4] = [127, 0, 0, 1];
    const VOLUME_NOTIFY: &str = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;&lt;InstanceID val="0"&gt;&lt;Volume channel="Master" val="25"/&gt;&lt;/InstanceID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;

    /// A real manager whose registrations fall back, retry and poll within
    /// milliseconds.
    fn fast_manager(
        registry: Arc<dyn WatchRegistry>,
    ) -> (SonosEventManager, mpsc::Receiver<EnrichedEvent>) {
        SonosEventManager::with_config(
            registry,
            Config {
                timing: Timing {
                    first_notify: Duration::from_millis(400),
                    poll_interval: Duration::from_millis(50),
                    poll_max: Duration::from_millis(200),
                    retry_base: Duration::from_millis(50),
                    retry_max: Duration::from_millis(200),
                },
                ..Config::default()
            },
        )
    }

    fn watch_on(manager: &SonosEventManager, service: Service) -> WatchGuard {
        manager
            .acquire_watch(
                &SpeakerId::new("RINCON_123"),
                "volume",
                IpAddr::from(LOOPBACK),
                service,
            )
            .unwrap()
    }

    /// Poll `cond` until it holds, for up to [`PATIENCE`].
    fn eventually(cond: impl Fn() -> bool) -> bool {
        let deadline = std::time::Instant::now() + PATIENCE;
        while std::time::Instant::now() < deadline {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Send a NOTIFY for `sid` to `callback` (`http://host:port[/path]`) and return
    /// the response's status line.
    fn send_notify(callback: &str, sid: &str) -> String {
        use std::io::{BufRead, BufReader, Write};
        let callback = callback.trim_start_matches("http://");
        let (host, path) = callback.split_once('/').unwrap_or((callback, ""));
        let mut stream = std::net::TcpStream::connect(host).expect("callback server");
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        write!(
            stream,
            "NOTIFY /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: text/xml\r\n\
             NT: upnp:event\r\nNTS: upnp:propchange\r\nSID: {sid}\r\nSEQ: 0\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{VOLUME_NOTIFY}",
            VOLUME_NOTIFY.len()
        )
        .unwrap();
        let mut status = String::new();
        BufReader::new(stream).read_line(&mut status).unwrap();
        status
    }

    /// Records each registry call with the thread it ran on and when.
    #[derive(Default)]
    struct ThreadRegistry {
        calls: Mutex<Vec<(&'static str, Option<String>, std::time::Instant)>>,
    }

    impl WatchRegistry for ThreadRegistry {
        fn register_watch(&self, _: &SpeakerId, _: &'static str, _: Service) {
            self.record("register");
        }
        fn unregister_watch(&self, _: &SpeakerId, _: &'static str) {
            self.record("release");
        }
        fn subscription_ended(&self, _: IpAddr, _: Service) {
            self.record("end");
        }
    }

    impl ThreadRegistry {
        fn record(&self, call: &'static str) {
            let thread = std::thread::current().name().map(str::to_owned);
            self.calls
                .lock()
                .unwrap()
                .push((call, thread, std::time::Instant::now()));
        }
        fn ended(&self) -> Option<(Option<String>, std::time::Instant)> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .find(|(call, ..)| *call == "end")
                .map(|(_, thread, at)| (thread.clone(), *at))
        }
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

    /// The grace-period teardown runs on the worker's own thread, which drives the
    /// pool's timer, and after the grace period, not before. There is no timer
    /// thread.
    #[test]
    fn test_grace_teardown_runs_on_the_worker_thread() {
        let _port = crate::SPEAKER_PORT_LOCK.blocking_lock();
        let speaker = speaker_or_skip!(Script::new(&["uuid:t"], 1800, RenewReply::Grant(1800)));
        let registry = Arc::new(ThreadRegistry::default());
        let (manager, _events) = SonosEventManager::new(registry.clone());

        let guard = watch_on(&manager, Service::RenderingControl);
        assert!(eventually(|| speaker.requests().len() == 1));
        let released = std::time::Instant::now();
        drop(guard);

        assert!(eventually(|| registry.ended().is_some()), "never torn down");
        let (thread, at) = registry.ended().unwrap();
        assert_eq!(thread.as_deref(), Some(WORKER_THREAD));
        let after = at - released;
        assert!(
            after >= GRACE_PERIOD && after < Duration::from_secs(1),
            "torn down {after:?} after release; the grace period is {GRACE_PERIOD:?}"
        );
        assert!(eventually(|| speaker
            .requests()
            .contains(&"UNSUBSCRIBE uuid:t".to_string())));
    }

    /// A SUBSCRIBE that hangs holds up nothing else: another service on the same
    /// speaker still subscribes and delivers, and the callback server keeps
    /// answering. The worker used to await each SUBSCRIBE in turn.
    #[test]
    fn test_stalled_subscribe_does_not_hold_up_another_service() {
        let _port = crate::SPEAKER_PORT_LOCK.blocking_lock();
        let mut script = Script::new(&["uuid:rc"], 1800, RenewReply::Grant(1800));
        script.stall = Some("AVTransport");
        let speaker = speaker_or_skip!(script);
        let (manager, events) = fast_manager(Arc::new(OrderingRegistry::default()));

        let av = watch_on(&manager, Service::AVTransport);
        assert!(eventually(|| speaker
            .requests()
            .iter()
            .any(|r| r.starts_with("STALLED"))));
        let started = std::time::Instant::now();
        let rc = watch_on(&manager, Service::RenderingControl);
        assert!(eventually(|| speaker
            .requests()
            .contains(&"SUBSCRIBE uuid:rc".to_string())));
        let status = send_notify(&speaker.callback_url().unwrap(), "uuid:rc");
        assert!(status.starts_with("HTTP/1.1 200"), "{status:?}");
        let event = events
            .recv_timeout(PATIENCE)
            .expect("the NOTIFY must arrive");
        assert_eq!(event.service, Service::RenderingControl);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?} behind the stalled SUBSCRIBE",
            started.elapsed()
        );

        speaker.release();
        drop((av, rc));
        drop(manager);
    }

    /// A closed registration stops talking to the speaker: no more SUBSCRIBE retries
    /// or polls once it has been torn down. One that keeps polling after its last
    /// holder left is the leak a queued polling start used to cause.
    #[test]
    fn test_closed_registration_falls_silent() {
        let _port = crate::SPEAKER_PORT_LOCK.blocking_lock();
        let mut script = Script::new(&[], 1800, RenewReply::Grant(1800));
        script.refuse_subscribes = usize::MAX;
        let speaker = speaker_or_skip!(script);
        let registry = Arc::new(OrderingRegistry::default());
        let (manager, _events) = fast_manager(registry.clone());

        let guard = watch_on(&manager, Service::RenderingControl);
        // Retrying SUBSCRIBEs and polling.
        assert!(eventually(|| speaker
            .requests()
            .iter()
            .any(|r| r.starts_with("POST"))));
        drop(guard);
        assert!(eventually(|| registry.events().contains(&"end")));

        std::thread::sleep(Duration::from_millis(300)); // anything in flight lands
        let settled = speaker.requests().len();
        std::thread::sleep(Duration::from_millis(500)); // many poll and retry periods
        assert_eq!(
            speaker.requests().len(),
            settled,
            "still talking after teardown: {:?}",
            &speaker.requests()[settled..]
        );
        drop(manager);
    }

    /// Dropping every holder and the manager together still unsubscribes, and the
    /// worker then exits: the event receiver disconnects. The UNSUBSCRIBEs go out
    /// together from the registrations' tasks, not one after another on the worker's
    /// thread (which is what dropping a live subscription does), so two slow ones
    /// take the time of one.
    #[test]
    fn test_drop_unsubscribes_and_exits() {
        const SLOW: Duration = Duration::from_millis(400);
        let _port = crate::SPEAKER_PORT_LOCK.blocking_lock();
        let mut script = Script::new(&["uuid:av", "uuid:rc"], 1800, RenewReply::Grant(1800));
        script.slow_unsubscribe = SLOW;
        let speaker = speaker_or_skip!(script);
        let (manager, events) = fast_manager(Arc::new(OrderingRegistry::default()));
        let av = watch_on(&manager, Service::AVTransport);
        let rc = watch_on(&manager, Service::RenderingControl);
        assert!(eventually(|| speaker.requests().len() == 2));

        let dropped = std::time::Instant::now();
        drop((av, rc, manager));
        let deadline = std::time::Instant::now() + PATIENCE;
        loop {
            match events.recv_timeout(Duration::from_millis(20)) {
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                _ => assert!(
                    std::time::Instant::now() < deadline,
                    "the worker never exited"
                ),
            }
        }
        let mut unsubscribed: Vec<_> = speaker
            .requests()
            .into_iter()
            .filter(|r| r.starts_with("UNSUBSCRIBE"))
            .collect();
        unsubscribed.sort();
        assert_eq!(unsubscribed, ["UNSUBSCRIBE uuid:av", "UNSUBSCRIBE uuid:rc"]);
        assert!(
            dropped.elapsed() < SLOW * 2,
            "shutdown took {:?}: the UNSUBSCRIBEs ran one after another",
            dropped.elapsed()
        );
    }
}
