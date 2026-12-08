//! Sync-first Sonos Event Manager
//!
//! Provides a fully synchronous API for managing Sonos event subscriptions.
//! All async operations are hidden in a background worker thread; the
//! reference counting and the grace period are [`sublease`]'s.

use std::net::IpAddr;
use std::sync::{mpsc, Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use sublease::{Lease, Pool, TeardownError, Transport};
use tokio::sync::mpsc as tokio_mpsc;

use crate::EnrichedEvent;
use sonos_api::{Service, SpeakerId};

use crate::manager_error::{EventManagerError, Result};
use crate::worker::{spawn_event_worker, Command};

/// How long a `(ip, service)` subscription outlives its last [`WatchGuard`].
const GRACE_PERIOD: Duration = Duration::from_millis(50);

/// The registry is installed after construction (by `StateManager`), but the
/// transport that calls it is built with the pool, so both share this slot.
type RegistrySlot = Arc<OnceLock<Arc<dyn WatchRegistry>>>;

// ============================================================================
// WatchRegistry trait
// ============================================================================

/// Trait for managing the watched-property set.
///
/// Defined in sonos-event-manager, implemented by StateManager in sonos-state.
/// Bridges the two crates without circular dependencies.
///
/// # Implementor contract
///
/// [`unregister_watches_for_service`](WatchRegistry::unregister_watches_for_service)
/// runs **inside the subscription pool's lock**, on the pool's timer thread,
/// as part of tearing a subscription down. That is what orders it against a
/// concurrent `acquire_watch` (see [`SonosEventManager::acquire_watch`]).
/// The one exception is the pool's final teardown: once the manager and every
/// [`WatchGuard`] are gone, it runs without the lock (nothing is left to race
/// it) on whichever thread dropped the last of them.
/// Implementations must therefore be:
///
/// - short and non-blocking: no network or disk I/O, no sleeping, no waiting
///   on another thread;
/// - free of re-entry into `SonosEventManager`, and must never drop a
///   [`WatchGuard`] (both take the pool's lock, which is not reentrant);
/// - tolerant of being called for a `(ip, service)` pair they know nothing
///   about.
///
/// A **panic** is caught by the pool and logged, and costs only that one
/// teardown. A **hang** blocks every later subscribe and teardown.
pub trait WatchRegistry: Send + Sync + 'static {
    /// Register a property as watched (called during acquire_watch)
    fn register_watch(&self, speaker_id: &SpeakerId, key: &'static str, service: Service);

    /// Unregister all watched properties for a given service on a device.
    /// Called when the grace period expires and the subscription is actually torn down.
    fn unregister_watches_for_service(&self, ip: IpAddr, service: Service);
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
    registry: RegistrySlot,
}

impl Transport for SonosTransport {
    type Key = (IpAddr, Service);
    type Error = EventManagerError;

    fn subscribe(&self, &(ip, service): &Self::Key) -> Result<()> {
        self.command_tx
            .send(Command::Subscribe { ip, service })
            .map_err(|_| EventManagerError::WorkerDisconnected)
    }

    /// Unsubscribe, then clear the watched set for the service.
    ///
    /// Both happen here, under the pool's lock, rather than after it, because
    /// `acquire_watch` registers only once its `lease` has returned. A lease
    /// racing this teardown therefore waits for the unregister to finish and
    /// registers on top of it, instead of landing in between and being wiped.
    fn unsubscribe(&self, &(ip, service): &Self::Key) -> Result<()> {
        let sent = self.command_tx.send(Command::Unsubscribe { ip, service });
        if let Some(registry) = self.registry.get() {
            registry.unregister_watches_for_service(ip, service);
        }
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
            "teardown panicked (WatchRegistry::unregister_watches_for_service?); \
             the watched set may be stale for that service"
        ),
    }
}

// ============================================================================
// WatchGuard
// ============================================================================

/// RAII guard holding one subscription ref count.
///
/// Each guard represents exactly one reference. When dropped, the ref count is
/// decremented. If it reaches zero, a 50ms grace period starts — if no new
/// `watch()` arrives, the UPnP subscription is torn down.
///
/// Not `Clone`, not `Copy`. Each guard is one hold. The lease also keeps the
/// worker's command channel open, so the worker outlives the manager for as
/// long as any guard does.
#[derive(Debug)]
#[must_use = "dropping the guard immediately starts the grace period"]
pub struct WatchGuard {
    _lease: Lease<SonosTransport>,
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
    registry: RegistrySlot,
    /// Taken once, by [`take_events`](Self::take_events).
    event_rx: Mutex<Option<mpsc::Receiver<EnrichedEvent>>>,
    _worker: JoinHandle<()>,
}

impl SonosEventManager {
    /// Create a SonosEventManager and spawn its worker thread.
    ///
    /// This is a synchronous operation - no `.await` required. It cannot fail:
    /// the worker builds its runtime and event broker on its own thread, and
    /// logs and exits if either fails, after which every `acquire_watch`
    /// returns [`EventManagerError::WorkerDisconnected`].
    #[allow(
        clippy::new_without_default,
        reason = "spawns a thread and binds a callback port; not a plain value"
    )]
    pub fn new() -> Self {
        let (command_tx, command_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker = spawn_event_worker(command_rx, event_tx);
        Self::assemble(command_tx, event_rx, worker, |pool| pool)
    }

    fn assemble(
        command_tx: tokio_mpsc::UnboundedSender<Command>,
        event_rx: mpsc::Receiver<EnrichedEvent>,
        worker: JoinHandle<()>,
        configure: impl FnOnce(sublease::Builder<SonosTransport>) -> sublease::Builder<SonosTransport>,
    ) -> Self {
        let registry = RegistrySlot::default();
        // The transport holds the only command sender, so the channel closes
        // once the pool's state is gone: after its last teardown has been
        // enqueued, which the worker then drains before it exits.
        let transport = SonosTransport {
            command_tx,
            registry: Arc::clone(&registry),
        };
        let builder = Pool::builder(transport)
            .grace(GRACE_PERIOD)
            .on_error(log_teardown_error);
        Self {
            pool: configure(builder).build(),
            registry,
            event_rx: Mutex::new(Some(event_rx)),
            _worker: worker,
        }
    }

    /// Set the watch registry (called once by StateManager during initialization).
    ///
    /// Subsequent calls are no-ops.
    pub fn set_watch_registry(&self, registry: Arc<dyn WatchRegistry>) {
        let _ = self.registry.set(registry);
    }

    /// Acquire a watch on a property, returning an RAII guard.
    ///
    /// Takes a lease on the `(ip, service)` subscription, subscribing if this
    /// is the first one and cancelling a pending teardown if one is in its
    /// grace period. Then registers the `(speaker_id, key)` pair in the
    /// [`WatchRegistry`] so that change events are forwarded for it.
    ///
    /// The order is load-bearing: a teardown unregisters the whole service
    /// under the pool's lock (see `SonosTransport`), and `lease` takes that
    /// lock, so registering *after* it means this registration can never be
    /// wiped by a teardown already in flight.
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
        if let Some(registry) = self.registry.get() {
            registry.register_watch(speaker_id, property_key, service);
        }
        Ok(WatchGuard { _lease: lease })
    }

    /// Take the stream of events from every subscription.
    ///
    /// There is one consumer: the first call returns the receiver and every
    /// later call returns `None`. Iterating it blocks until the next event, and
    /// ends once the worker has shut down.
    pub fn take_events(&self) -> Option<mpsc::Receiver<EnrichedEvent>> {
        self.event_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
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
        let (_event_tx, event_rx) = mpsc::channel();
        let timer = ManualTimer::new();
        let manager =
            SonosEventManager::assemble(command_tx, event_rx, std::thread::spawn(|| {}), |pool| {
                pool.timer(timer.clone())
            });
        manager.set_watch_registry(registry);
        (manager, command_rx, timer)
    }

    fn sent(rx: &mut tokio_mpsc::UnboundedReceiver<Command>) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|cmd| match cmd {
                Command::Subscribe { service, .. } => format!("sub {service:?}"),
                Command::Unsubscribe { service, .. } => format!("unsub {service:?}"),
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
        fn unregister_watches_for_service(&self, _: IpAddr, _: Service) {
            self.events.lock().unwrap().push("unregister");
        }
    }

    /// An `OrderingRegistry` whose `unregister` reports that it has started,
    /// then parks until the test releases it: a teardown held open on demand.
    /// Parks only the first time, so later teardowns (pool drop) run freely.
    struct ParkingRegistry {
        log: OrderingRegistry,
        entered: Mutex<mpsc::Sender<()>>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl ParkingRegistry {
        /// The registry, a receiver that fires when `unregister` is entered,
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
        fn unregister_watches_for_service(&self, ip: IpAddr, service: Service) {
            let _ = self.entered.lock().unwrap().send(());
            let release = self.release.lock().unwrap().take();
            if let Some(release) = release {
                let _ = release.recv_timeout(PATIENCE);
            }
            self.log.unregister_watches_for_service(ip, service);
        }
    }

    /// Arm a teardown for one RenderingControl watch and start expiring it on
    /// another thread; returns once that thread is parked inside `unregister`.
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

    /// Two watches on one service share one subscription; the teardown waits
    /// out the grace period and then both unsubscribes and unregisters.
    #[test]
    fn test_shared_subscription_torn_down_after_grace() {
        let registry = Arc::new(OrderingRegistry::default());
        let (manager, mut rx, timer) = manager_with(registry.clone());

        let volume = watch(&manager, "volume", Service::RenderingControl);
        let mute = watch(&manager, "mute", Service::RenderingControl);
        drop(volume);
        drop(mute);

        timer.advance(GRACE_PERIOD / 2);
        assert_eq!(sent(&mut rx), ["sub RenderingControl"]);
        assert_eq!(registry.events(), ["register", "register"]);

        timer.advance(GRACE_PERIOD);
        assert_eq!(sent(&mut rx), ["unsub RenderingControl"]);
        assert_eq!(registry.events(), ["register", "register", "unregister"]);
    }

    /// The acceptance gate: a re-acquire racing an expiry must end up
    /// subscribed *and registered*.
    ///
    /// The teardown is parked inside `unregister` while the re-acquire starts.
    /// Its `lease` blocks on the pool's lock until the teardown has finished,
    /// then subscribes afresh and registers last, whatever the scheduling.
    /// Registering before the lease lets it land during the sleep, where the
    /// teardown then wipes it.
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
            ["register", "unregister", "register"]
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
        assert_eq!(registry.log.events(), ["register", "unregister"]);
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
        assert_eq!(registry.events(), ["register", "unregister"]);
    }

    /// A registry whose first unregister panics. The backtrace is expected.
    #[derive(Default)]
    struct PanickingRegistry {
        calls: AtomicUsize,
    }

    impl WatchRegistry for PanickingRegistry {
        fn register_watch(&self, _: &SpeakerId, _: &'static str, _: Service) {}
        fn unregister_watches_for_service(&self, ip: IpAddr, service: Service) {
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

    /// The real constructor: a worker and the default timer thread. The watch
    /// is on loopback, so the worker's SUBSCRIBE never leaves the machine. It goes
    /// to port 1400, so it holds the lock the fake-speaker tests take: otherwise it
    /// would consume a SID another test scripted.
    #[test]
    fn test_new_smoke() {
        let _port = crate::SPEAKER_PORT_LOCK.blocking_lock();
        let manager = SonosEventManager::new();
        let registry = Arc::new(OrderingRegistry::default());
        manager.set_watch_registry(registry.clone());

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
        while registry.events().len() < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(registry.events(), ["register", "unregister"]);
    }

    /// A NOTIFY reaches `take_events()` through the real worker: the speaker sends
    /// it to the callback URL the worker subscribed with, and it comes out of the
    /// receiver as a UPnP event.
    #[test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    fn test_notify_reaches_take_events() {
        use crate::fake_speaker::{FakeSpeaker, RenewReply};
        use std::io::{Read, Write};

        let _port = crate::SPEAKER_PORT_LOCK.blocking_lock();
        let Some(speaker) = FakeSpeaker::bind(&["uuid:rc"], 1800, RenewReply::Grant(1800)) else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no fake speaker can be bound");
            return;
        };
        let manager = SonosEventManager::new();
        manager.set_watch_registry(Arc::new(OrderingRegistry::default()));
        let events = manager.take_events().expect("first call");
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
            .expect("the NOTIFY must come out of take_events()");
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

    /// The event stream has one consumer.
    #[test]
    fn test_take_events_once() {
        let (manager, _rx, _timer) = manager_with(Arc::new(OrderingRegistry::default()));
        assert!(manager.take_events().is_some());
        assert!(manager.take_events().is_none());
    }
}
