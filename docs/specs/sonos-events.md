# sonos-events Specification

Directory `sonos-events/`, published as `sonos-sdk-events`, lib name `sonos_events`.

---

## 1. Purpose & Motivation

### 1.1 Problem Statement

Sonos speakers report state changes through UPnP eventing (GENA): the host SUBSCRIBEs to a
service with a callback URL, and the speaker sends an HTTP NOTIFY to that URL whenever the
service's state changes. Turning that into a stream of state updates a synchronous application
can use means solving several problems at once:

1. **Inbound HTTP.** The host has to run an HTTP server reachable from every speaker, parse
   UPnP's NOTIFY method and its SID/NT/NTS headers, and route each body to the subscription it
   belongs to. The endpoint is unauthenticated and LAN-reachable, so it must bound everything it
   buffers.
2. **Subscriptions that die.** A subscription has a granted lifetime and must be renewed. A
   speaker that rebooted, or a host that slept past the lifetime, has forgotten the SID, and
   renewing it can never succeed.
3. **Events that never arrive.** Firewalls, NAT and VPN interfaces can stop NOTIFYs reaching
   the host. A system that only waits for events then shows stale state forever, and one that
   gives up on events too eagerly polls every idle speaker.
4. **Subscription sharing and churn.** Several watchers of properties on one
   `(speaker, service)` must share one GENA subscription. An immediate-mode UI drops and
   re-acquires every handle each frame; without a grace period that is an UNSUBSCRIBE and a
   SUBSCRIBE per frame.
5. **Sync callers over async I/O.** `sonos-state` and `sonos-sdk` are synchronous, but the
   callback server, renewal timers and polling loops are naturally asynchronous.

This crate solves all five behind a small synchronous facade: one background thread running
one current-thread Tokio runtime that owns the callback server, the subscriptions and the
polling fallback, and a reference-counted `acquire_watch` / `WatchGuard` API in front of it.
Both UPnP NOTIFYs and polls produce sonos-api's state type for the service, delivered as one
stream of `EnrichedEvent`s.

### 1.2 Design Goals

| Priority | Goal | Rationale |
|----------|------|-----------|
| P0 | Reference-counted subscription lifecycle with a grace period | Subscribe on the first watcher, unsubscribe 50 ms after the last, survive per-frame churn |
| P0 | Watched set ordered against teardown | A re-acquire racing a teardown must end up subscribed *and* registered |
| P0 | Transparent event/polling switching | The consumer receives updates whatever the network does, with no code path per source |
| P0 | Poll only on hard evidence that events cannot be delivered | A healthy idle speaker is silent; treating silence as failure polls every idle speaker |
| P0 | Bounded resource use under hostile input | The NOTIFY endpoint is unauthenticated; input validation and buffer caps are the only defence |
| P1 | Sync API over an async core | `sonos-state` and `sonos-sdk` are sync |
| P1 | Complete event context | Every event names its registration, speaker, service, source and observation instant |
| P1 | Small public surface | Only what `sonos-state` uses is public, so rustc's dead-code lint sees everything else |
| P1 | Own as little concurrency code as possible | The refcount, grace period and teardown race live in [`sublease`](https://crates.io/crates/sublease), which tests them on its own |

### 1.3 Non-Goals

- **Direct end-user API.** Internal crate; users go through `sonos-sdk`. Its one consumer is
  `sonos-state`.
- **Event filtering, state storage, per-subscriber fan-out.** `sonos-state`'s job. This crate
  hands one multiplexed receiver to one consumer.
- **Device control.** `sonos-api` sends commands. This crate only subscribes, renews,
  unsubscribes and polls.
- **Device discovery.** `sonos-discovery`'s job; `sonos-state` maps speaker IPs to IDs.
- **XML parsing of event bodies.** Delegated to sonos-api's event processor.
- **Authentication or HTTPS on the callback endpoint.** UPnP eventing has neither. This makes
  input validation and resource bounding the only defence (§10), not an oversight.
- **Runtime tuning.** Production always runs on the default configuration; there are no presets
  or public knobs (§12).
- **Operational statistics.** Lifecycle is visible through `tracing`, not through counters.

### 1.4 Success Criteria

- [x] The first `WatchGuard` for an `(ip, service)` pair sends exactly one `Subscribe`; further
      guards for the pair send nothing
- [x] The last guard dropping sends `Unsubscribe` after the grace period, unless re-acquired first
- [x] A re-acquire racing a teardown registers after the teardown's unregister, never before
- [x] A failed acquire holds nothing and registers nothing
- [x] A NOTIFY sent to the callback URL comes out of the event receiver
- [x] A subscription with no first NOTIFY within 15 s polls; one that delivered its first NOTIFY
      never polls for being idle
- [x] A subscription the speaker forgot (RENEW answered 412, or expired) is resubscribed
- [x] Invalid NOTIFYs are rejected with the right status; oversized bodies before being buffered
- [x] The pending-event buffer cannot grow without bound from unrecognised SIDs
- [x] Non-ASCII event payloads never panic the request handler
- [x] Dropping the broker stops every task it started and shuts the callback server down

---

## 2. Architecture

### 2.1 High-Level Design

```
 sonos-state (StateManager::start_events, PropertyHandle::watch via the SDK)
        │ acquire_watch() -> WatchGuard                 receiver from new()
        ▼                                                         ▲
 ┌──────────────────────────── SonosEventManager ─────────────────┼──────────┐
 │ sublease::Pool<SonosTransport>  key (IpAddr, Service), grace 50 ms,       │
 │   default timer thread, on_error -> tracing                    │          │
 │     │ subscribe / unsubscribe (under the pool lock: enqueue only)          │
 │     ▼                                                          │          │
 │ SonosTransport ── Command ──▶ tokio unbounded channel          │          │
 │   (+ WatchRegistry::unregister_watches_for_service on unsub)   │          │
 └──────────────────────────────────┬─────────────────────────────┼──────────┘
                                    ▼                             │
 ┌──────────── worker thread: one current-thread Tokio runtime ───┼──────────┐
 │ run_event_loop: one command at a time                          │          │
 │   Subscribe   -> EventBroker::register_speaker_service         │          │
 │   Unsubscribe -> EventBroker::unregister_speaker_service       │          │
 │                                                                │          │
 │ EventBroker                                                    │          │
 │  ├─ SpeakerServiceRegistry    (RegistrationId <-> (ip, service))          │
 │  ├─ SubscriptionManager       (SUBSCRIBE/RENEW/UNSUBSCRIBE, resubscribe)  │
 │  ├─ CallbackServer (axum) ─▶ EventRouter ─▶ NotificationPayload ─┐        │
 │  ├─ EventProcessor task  ◀──────────────────────────────────────┘        │
 │  │     record_event / on_event_received, parse, enrich ───────────┤       │
 │  ├─ FirewallDetectionCoordinator (per device, cached)              │       │
 │  ├─ EventDetector (per registration: first NOTIFY, lost, polling)  │       │
 │  │     PollingRequest ─▶ polling-request task ─▶ PollingScheduler   │       │
 │  ├─ PollingScheduler ─▶ PollingTask per registration ──────────────┤       │
 │  └─ renewal loop task                                              │       │
 │                                         std::sync::mpsc::Sender<EnrichedEvent>
 │ tokio blocking pool: every GENA call and every poll (ureq is blocking)     │
 └────────────────────────────────────────────────────────────────────────────┘
        ▲ NOTIFY (HTTP, port 3400-3500)        │ SUBSCRIBE/RENEW/UNSUBSCRIBE, polls (port 1400)
        │                                      ▼
                         Sonos speakers on the LAN
```

**Threads.** The caller's threads take the pool lock and enqueue commands; nothing else.
`sublease`'s timer thread runs grace-period teardowns, deliberately not on the worker runtime
so teardown timing does not depend on the broker's health. The worker thread runs the runtime,
whose tasks are the callback server, the UPnP processing task, the polling-request task, the
event detector's monitor, the renewal loop, the firewall coordinator's monitor, one task per
active poll, and the command loop itself. Tokio's blocking pool runs every blocking SOAP call.
The consumer (`sonos-state`'s event worker, a `std::thread`) blocks on the receiver.

**Design Rationale.** Everything that touches the network lives on one runtime owned by one
thread, so the sync callers above never see a runtime, an `.await` or a runtime handle. The
command channel is the only way in, and it is unbounded, so the sync side's `send` never blocks
and can run under the pool's lock. Events go out on a `std::sync::mpsc` channel that the
broker's tasks send to directly: `send` on it never blocks, so runtime tasks can call it, and
the consumer is a plain thread. Events therefore never wait behind a command: the command loop
awaits network I/O for one command at a time, while the broker's own tasks keep producing
events.

These were three crates (`callback-server`, `sonos-stream`, `sonos-event-manager`) until
0.12.x. The split put a public API at each boundary that had exactly one caller, and a second
event channel plus a forwarding task between the broker and the consumer. Merged, the boundary
APIs are crate-private, the broker sends straight to the consumer's `Sender`, and the public
surface is the eight types `sonos-state` names.

### 2.2 Module Structure

```
src/
├── lib.rs                  # The eight public re-exports; EventSender; test helpers
├── manager.rs              # SonosEventManager, WatchGuard, WatchRegistry, SonosTransport
├── manager_error.rs        # EventManagerError
├── worker.rs               # Worker thread, its runtime, Command, the command loop
├── broker.rs               # EventBroker: wires the components, registration, teardown
├── config.rs               # BrokerConfig: crate-private tunables (tests override them)
├── error.rs                # Broker, registry, polling, subscription, processing errors
├── registry.rs             # SpeakerServiceRegistry, RegistrationId, SpeakerServicePair
├── firewall.rs             # FirewallDetectionCoordinator, FirewallStatus
├── fake_speaker.rs         # #[cfg(test)] scripted speaker on 127.0.0.1:1400
├── callback/
│   ├── mod.rs
│   ├── server.rs           # CallbackServer: axum, NOTIFY extractor, address selection
│   ├── router.rs           # EventRouter, NotificationPayload, pending buffer
│   └── end_to_end_tests.rs # #[cfg(test)] real HTTP against the server
├── events/
│   ├── mod.rs
│   ├── types.rs            # EnrichedEvent, EventSource, EventData
│   └── processor.rs        # EventProcessor: NOTIFY -> EnrichedEvent
├── subscription/
│   ├── mod.rs
│   ├── manager.rs          # SubscriptionManager: GENA calls, renewal, resubscribe
│   └── event_detector.rs   # EventDetector: when a registration must poll
└── polling/
    ├── mod.rs
    ├── scheduler.rs        # PollingScheduler, PollingTask, ShutdownSignal
    └── strategies.rs       # DeviceStatePoller: one sonos-api state::poll per service
```

Every module is private. The crate root re-exports exactly the types `sonos-state` uses:

| Type | Defined in |
|------|------------|
| `SonosEventManager`, `WatchGuard`, `WatchRegistry` | `manager.rs` |
| `EventManagerError` | `manager_error.rs` |
| `EnrichedEvent`, `EventData`, `EventSource` | `events/types.rs` |
| `RegistrationId` | `registry.rs` |

The broker, callback server, router, firewall coordinator, detector, scheduler, poller and the
broker-side error enums are `pub(crate)`. Keeping them private is what lets rustc's dead-code
lint report anything only tests reach. `sonos-state` imports sonos-api's state types (for
example `RenderingControlState`) from `sonos_api` directly; this crate does not re-export them.

### 2.3 Key Types

#### `SonosEventManager` (public, `src/manager.rs`)

```rust
pub struct SonosEventManager {
    pool: Pool<SonosTransport>,
    registry: Arc<dyn WatchRegistry>,
    _worker: JoinHandle<()>,                      // detached, never joined
}

impl SonosEventManager {
    pub fn new(registry: Arc<dyn WatchRegistry>) -> (Self, mpsc::Receiver<EnrichedEvent>);
    pub fn acquire_watch(&self, speaker_id: &SpeakerId, property_key: &'static str,
                         ip: IpAddr, service: Service) -> Result<WatchGuard, EventManagerError>;
}
```

- `new(registry)` is infallible. It creates the command channel and the event channel, spawns
  the worker (`spawn_event_worker`, `src/worker.rs`), builds the pool, and returns the manager
  with the event receiver. The worker builds its runtime and broker on its own thread; if either
  fails it logs at `error` and exits, its command receiver and event sender drop, every later
  `acquire_watch` that needs a subscribe returns `WorkerDisconnected`, and the receiver ends.
- The registry is a constructor argument, so it is in place before any watch can be acquired.
  (It used to be installed afterwards through `set_watch_registry`, which left a window in which
  `acquire_watch` skipped `register_watch`.)
- The receiver is the one consumer of events, by construction. Iterating it blocks until the
  next event and ends once every sender is gone (the worker has dropped its broker).

The manager holds no command sender: the pool's transport owns the only one (§3.5).

**Ownership**: `sonos-state` creates it inside `StateManager::start_events`, within
`OnceLock::get_or_init`, so a `StateManager` builds at most one however many first `watch()`
calls race. The `OnceLock` is its only lasting owner.

#### `SonosTransport` (crate-private, `src/manager.rs`)

The `sublease::Transport` impl, keyed `(IpAddr, Service)`:

- `subscribe` sends `Command::Subscribe`.
- `unsubscribe` sends `Command::Unsubscribe`, **then** calls
  `WatchRegistry::unregister_watches_for_service`, and reports the send's result.

Both run under the pool's lock (except the final teardown, below), so they only enqueue: an
unbounded tokio `send`, never `ureq`, `block_on` or a bounded channel. The network call happens
later on the worker, which handles commands in FIFO order, so a `Subscribe`/`Unsubscribe` pair
for one key cannot invert.

The registry slot is an `Arc<OnceLock<..>>` shared by the manager and the transport, because
the transport is built with the pool and the registry is installed afterwards.

#### `WatchRegistry` (public trait, `src/manager.rs`)

```rust
pub trait WatchRegistry: Send + Sync + 'static {
    fn register_watch(&self, speaker_id: &SpeakerId, key: &'static str, service: Service);
    fn unregister_watches_for_service(&self, ip: IpAddr, service: Service);
}
```

Implemented by `StateWatchRegistry` in `sonos-state`. It is a trait so this crate does not
depend on `sonos-state`.

**Contract**: `unregister_watches_for_service` runs inside the pool's lock, on the timer
thread. The exception is the final teardown, once the manager and every `WatchGuard` are gone:
it runs without the lock (nothing is left to race it) on whichever thread dropped the last of
them. Implementations must be short and non-blocking, must not re-enter the manager, must never
drop a `WatchGuard` (both take the pool's lock, which is not reentrant), and must tolerate a
pair they know nothing about. A panic is caught by `sublease`, reported to the error sink and
costs that one teardown; a hang blocks every later lease and teardown.

#### `WatchGuard` (public, `src/manager.rs`)

```rust
#[derive(Debug)]
#[must_use = "dropping the guard immediately starts the grace period"]
pub struct WatchGuard { _lease: Lease<SonosTransport> }
```

One hold on one `(ip, service)` subscription. Dropping it drops its `sublease::Lease`; the last
drop arms a 50 ms teardown that a re-acquire cancels. The lease keeps the pool's state, and so
the transport's command sender, alive: the worker runs for as long as any guard does, even after
the manager is dropped, and events keep reaching the receiver `new()` returned.
`Debug` shows the lease's key. `Send` (asserted at compile time), not `Clone`. `sonos-state`
re-exports it as `sonos_state::WatchGuard`, which is how `sonos-sdk` names it.

#### `EventBroker` (crate-private, `src/broker.rs`)

```rust
pub(crate) struct EventBroker {
    registry: Arc<SpeakerServiceRegistry>,
    subscription_manager: Arc<SubscriptionManager>,
    callback_server: CallbackServer,
    event_router: Arc<EventRouter>,
    firewall_coordinator: Arc<FirewallDetectionCoordinator>,
    event_detector: Arc<EventDetector>,
    polling_scheduler: Arc<PollingScheduler>,
    background_tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl EventBroker {
    pub(crate) async fn new(event_sender: EventSender) -> BrokerResult<Self>;
    pub(crate) async fn register_speaker_service(&self, ip: IpAddr, service: Service)
        -> BrokerResult<RegistrationId>;
    pub(crate) async fn unregister_speaker_service(&self, id: RegistrationId) -> BrokerResult<()>;
}
```

The central coordinator. `new` must run inside a Tokio runtime; it calls the private
`with_config(BrokerConfig::default(), event_sender)`, which only tests call directly.
`with_config` builds the components in dependency order (the detector before the processor and
the subscription manager, which both report to it) and starts four background tasks: UPnP
processing, polling-request processing, the detector's monitor, and the renewal loop.

**Invariants**:
- Every background task the broker spawns is in `background_tasks` and is aborted on drop (§3.6)
- Registry, subscription manager, router, detector and scheduler agree about each registration
  (§5.2)

**Ownership**: created by the worker's command loop on the worker runtime and dropped when that
loop ends. Nothing else constructs one.

#### `EnrichedEvent` (public, `src/events/types.rs`)

```rust
#[derive(Debug, Clone)]
pub struct EnrichedEvent {
    pub registration_id: RegistrationId,
    pub speaker_ip: IpAddr,
    pub service: Service,
    pub event_source: EventSource,
    pub observed_at: Instant,
    pub event_data: EventData,
}
```

**Invariants**:
- `registration_id` is the registration the event was produced for
- `event_source` says whether it came from a UPnP NOTIFY or a poll
- `observed_at` is the monotonic instant the values were *observed*, and is what consumers order
  writes by. For a NOTIFY it is the arrival instant at the callback server's router
  (`NotificationPayload::received_at`); a buffered event replayed after late SID registration
  keeps its original arrival instant. For a poll it is the instant the poll *request* was
  issued, captured before `DeviceStatePoller::poll`: a poll response describes the device as of
  the request, exactly like `fetch()`. See [sonos-state.md](./sonos-state.md) §4.1a for the
  ordering rule these stamps feed. It is an `Instant`, not a `SystemTime`, because it exists only
  to be compared and only the monotonic clock makes that sound; there is no wall-clock timestamp

**Construction**: `EnrichedEvent::observed_at(registration_id, speaker_ip, service,
event_source, event_data, observed_at)` is the only constructor. It takes the instant explicitly
because neither source builds the event at the moment it observed the device; a constructor
that stamped "now" would be wrong on every production path. `sonos-state` uses it in its tests
and in `StateManager::record_test_delivery` (its `test-support` feature).

#### `EventSource` and `EventData` (public, `src/events/types.rs`)

```rust
pub enum EventSource {
    UPnPNotification { subscription_id: String },
    PollingDetection { poll_interval: Duration },
}

#[derive(Debug, Clone, PartialEq)]
pub enum EventData {
    AVTransport(AVTransportState),
    RenderingControl(RenderingControlState),
    ZoneGroupTopology(ZoneGroupTopologyState),
    GroupManagement(GroupManagementState),
    GroupRenderingControl(GroupRenderingControlState),
}
```

Each `EventData` variant carries a sonos-api *state* struct, not a raw event, so a NOTIFY
(`into_state()`) and a poll (`state::poll()`) converge on the same shape before they reach the
consumer. `PartialEq` is what the polling loop's change detection compares (§4.6).
`sonos-state` records `EventSource` per `(ip, service)` to report whether a watch is polling.

#### `RegistrationId` (public, `src/registry.rs`)

```rust
pub struct RegistrationId(u64);
```

Identifies one `(speaker_ip, service)` registration in the broker. IDs start at 1 and increase
monotonically for the broker's lifetime; zero is never issued. `RegistrationId::new` is public
so `sonos-state` can build events in tests and in `record_test_delivery`; `Display` renders
`reg-{n}`.

#### `EventManagerError` (public, `src/manager_error.rs`)

One variant, `WorkerDisconnected`: a `Subscribe` could not be enqueued because the worker is
gone.

#### `CallbackServer` (crate-private, `src/callback/server.rs`)

```rust
pub(crate) struct CallbackServer {
    base_url: String,                       // http://ip:port, the one advertised URL
    event_router: Arc<EventRouter>,
    _shutdown_tx: oneshot::Sender<()>,      // dropped with the server: the shutdown signal
}
```

`new(port_range, event_sender)` binds the first free port in the range, picks the local
address to advertise, starts serving and returns. `base_url()` is the only derivation of the
callback URL. `router()` hands out the router. `local_ip_for_speaker(ip)` reports which local
address, if any, shares a subnet with a speaker.

**Invariants**: the bound port listens for as long as the server exists; the port is not stored
separately because `base_url` already ends in it.

**Shutdown**: there is no `shutdown` method. Dropping `_shutdown_tx` completes the `oneshot`
that the serve task's `with_graceful_shutdown` future awaits, so the listener closes at once
and in-flight requests finish. Nothing is ever sent on the channel. The serve task's
`JoinHandle` is not kept: nothing needs to await the server's exit, and the task ends by itself
once shutdown completes.

#### `EventRouter` and `NotificationPayload` (crate-private, `src/callback/router.rs`)

```rust
pub(crate) struct EventRouter {
    state: Arc<RwLock<RouterState>>,
    event_sender: mpsc::UnboundedSender<NotificationPayload>,   // tokio, to the processor
}

struct RouterState {
    subscriptions: HashSet<String>,           // active SIDs
    pending: Vec<(String, String, Instant)>,  // (sid, body, arrival), capped
}

#[derive(Debug)]
pub(crate) struct NotificationPayload {
    pub subscription_id: String,   // SID header value
    pub event_xml: String,         // raw body, possibly malformed
    pub received_at: Instant,      // monotonic arrival instant
}
```

Both router fields live behind one lock so "is this SID registered?" and "buffer it" cannot
interleave with a registration.

**Invariants**:
- Events for registered SIDs are forwarded at once
- Events for unregistered SIDs are buffered and replayed by `register()`, carrying their
  original `received_at`
- Buffered events expire after `BUFFER_TTL` (5 s), swept on both `route_event()` and `register()`
- The buffer never exceeds `MAX_PENDING_EVENTS` (256); on overflow the oldest entry is dropped
- `unregister()` drops buffered events for its SID, so a later re-registration cannot replay them

`NotificationPayload` is not `Clone`: every payload is moved from the router through the
channel to its one consumer, so a body is never copied after decoding. `received_at` is taken
in `route_event` before the router's lock, so waiting on the lock is not counted as part of the
observation.

#### `FirewallDetectionCoordinator` (crate-private, `src/firewall.rs`)

```rust
pub(crate) struct FirewallDetectionCoordinator {
    device_states: Arc<RwLock<HashMap<IpAddr, DeviceFirewallState>>>,
    event_wait_timeout: Duration,
    timeout_task: tokio::task::JoinHandle<()>,   // aborted on drop
}

pub(crate) enum FirewallStatus { Unknown /* default */, Accessible, Blocked }
```

Methods: `new(event_wait_timeout)` (spawns the timeout monitor, so needs a runtime),
`on_first_subscription`, `on_event_received`, `is_tracking`, `cancel_detection`,
`get_device_status`.

**Invariants**:
- Each device IP has at most one detection state
- A detection finishes `Accessible` (an event arrived) or `Blocked` (the wait ran out); there is
  no error outcome, because detection only waits
- A finished status is cached for the coordinator's lifetime, unless evicted at the cap
- At most `MAX_TRACKED_DEVICES` (100) devices are tracked
- The timeout monitor runs until the coordinator is dropped; its `Drop` aborts it. The task holds
  only the state map, so nothing else would stop it, and a dropped `JoinHandle` only detaches

The wait is the broker's `first_event_timeout` (15 s). Caching is unconditional and the cap is a
constant: a household has at most 32 players.

#### `EventDetector` (crate-private, `src/subscription/event_detector.rs`)

Owns, per registration, a `MonitoredRegistration`: the current SID's `Delivery` state, the
pair, `polling_reason: Option<PollingReason>` (`Some` means polling is active and a `Stop` is
owed), and the polling-start retry state. It sends `PollingRequest { registration_id,
speaker_service_pair, action: Start | Stop, reason }` on a tokio unbounded channel to the
broker's polling-request task. §3.4 gives its rules.

#### `SubscriptionManager` (crate-private, `src/subscription/manager.rs`)

Holds the `SonosClient`, the callback URL, the active subscriptions
(`RegistrationId -> Arc<ManagedSubscriptionWrapper>` behind a tokio `RwLock`), the router and
the detector, and a `Notify` that wakes the renewal loop when a subscription is added. Each
`ManagedSubscriptionWrapper` wraps sonos-api's `ManagedSubscription` in an `Arc` (so its
blocking calls can move to the blocking pool) together with its registration, pair and a private
`RetryState`. §3.3 gives renewal and resubscribe.

#### `PollingScheduler` and `PollingTask` (crate-private, `src/polling/scheduler.rs`)

`PollingScheduler` holds `active_tasks: RwLock<HashMap<RegistrationId, PollingTask>>`, the
shared `DeviceStatePoller`, a clone of the `EventSender`, the interval, the backoff cap and the
concurrency cap. A `PollingTask` is one spawned loop plus its `ShutdownSignal`; dropping it
aborts the loop. §4.5–4.7.

---

## 3. Code Flow

### 3.1 Primary Flow: a watch subscribes

```
SonosEventManager::acquire_watch                        src/manager.rs
  1. pool.lease((ip, service))?
       first lease          -> SonosTransport::subscribe -> Command::Subscribe
       lease during grace   -> cancels the pending teardown, sends nothing
       lease racing a committing teardown -> blocks on the pool lock until
                               unsubscribe (send + unregister) has returned, then subscribes afresh
  2. registry.register_watch(speaker_id, key, service)
  3. Ok(WatchGuard { _lease })
        │
        ▼  (worker thread)
run_event_loop                                          src/worker.rs
  Command::Subscribe -> EventBroker::register_speaker_service
                        Ok(id)  -> registration_ids[(ip, service)] = id
                        Err(e)  -> warn "failed to register speaker service; no events or
                                   polling for it"
```

**The order of 1 and 2 is the one load-bearing rule of the facade.** A teardown unregisters the
whole service under the pool's lock, and `lease` takes that lock, so registering after the lease
means a registration can never land in between and be wiped by a teardown already in flight.
Registering first would leave a live guard and a live subscription whose pair is unwatched
(`test_expiry_racing_reacquire_keeps_the_watch_registered`). Leasing first also means a failed
`Subscribe` rolls back completely: nothing is held or registered
(`test_acquire_with_worker_gone_registers_nothing`).

A `Subscribe` the broker fails to register (the registry is full, or SUBSCRIBE and the polling
fallback both failed) leaves the lease held with no registration behind it. The worker logs at
`warn`; the matching `Unsubscribe` later finds no registration and logs at `debug`.

#### `register_speaker_service` (`src/broker.rs`)

1. **Registry insert.** `SpeakerServiceRegistry::register` returns `(id, was_duplicate)`,
   deciding the verdict inside the write lock that performs the insert. A duplicate returns the
   existing ID at once and does nothing else.
2. **First registration for the device?** `count_for_speaker(ip) <= 1`. If so,
   `warn_if_speaker_unreachable` (§4.4).
3. **Firewall detection** starts *before* the SUBSCRIBE, for the device's first registration or
   for any registration whose device `is_tracking` reports untracked (an earlier detection was
   cancelled after its SUBSCRIBE failed): the speaker sends its initial NOTIFY as soon as the
   subscription exists, and detection started later would miss it.
4. **SUBSCRIBE** via `SubscriptionManager::create_subscription`, on the blocking pool. The
   wrapper is stored and the renewal loop woken.
5. **On success**: register the registration with the `EventDetector`, *then* register the SID
   with the `EventRouter`, then `activate_eager_polling` if the device is already known to be
   `Blocked` (§4.3). The detector-before-router order matters: the speaker sends its initial
   NOTIFY at once, and one routed before the detector knew the registration would go unrecorded,
   leaving a healthy subscription waiting for a first NOTIFY that had already come and gone.
6. **On a failed SUBSCRIBE**: log at `info` ("UPnP subscription failed; falling back to
   polling"), cancel the detection this call started (no event can arrive without a
   subscription, so the timer would blame a firewall that is not there), and start polling. If
   polling cannot start either (the concurrency cap is full), remove the registration and return
   `BrokerError::Polling`. Such a registration is never registered with the detector: no UPnP
   event can arrive to stop its polling, so it polls until unregistered.

**Why the duplicate short-circuit is load-bearing.** Falling through would SUBSCRIBE again and
get a **new** SID, and `create_subscription`'s insert would overwrite the wrapper holding the
old one. The superseded SID would be unnameable by any code path yet stay in the router's active
set for the process lifetime, and a later unregister would release only the newest. Deciding the
verdict under the insert's own lock is what makes it race-free: a check-then-register pair in the
caller would report two concurrent first registrations as both new, and a check after the insert
would answer `true` for every registration. The facade's refcount means the worker never sends a
duplicate `Subscribe` for a live key in practice; the broker does not rely on that.

**GENA calls never run on the runtime thread.** `SonosClient` is blocking `ureq`, so every
SUBSCRIBE, RENEW and UNSUBSCRIBE goes through `run_blocking` (`tokio::task::spawn_blocking`,
`src/subscription/manager.rs`), as polling does. Run inline, one request to an unreachable
speaker held the only runtime thread for the SOAP client's full connect or read timeout, and
because the callback server runs on the same runtime, NOTIFY intake stopped for every speaker.
For the same reason the subscription map's lock is released before any network call.
`test_stalled_subscribe_does_not_block_notify_intake` holds a SUBSCRIBE open against a speaker
on `127.0.0.1:1400` that never answers, and asserts the callback server still answers a NOTIFY
within 3 s.

**One callback URL.** `subscription_callback_url()` returns `CallbackServer::base_url()`
verbatim, and the `SubscriptionManager` is built from it. The broker once ran a second
route-to-8.8.8.8 probe and rebuilt `http://{ip}:{port}` by hand; two derivations can drift, and
a wrong one hands speakers an address they cannot reach. That failure is silent (events never
arrive) and misattributed (the detector reads the silence as a firewall).
`test_base_url_is_reused_not_rebuilt` pins byte equality.

### 3.2 Primary Flow: a NOTIFY becomes an event

```
Sonos speaker ── NOTIFY ──▶ axum, Router::new().fallback(handle_notify)    src/callback/server.rs
                              NotifyRequest extractor: method, size, headers, body
                              handle_notify: lossy UTF-8 decode, trace preview
                          ──▶ EventRouter::route_event                     src/callback/router.rs
                              registered SID -> NotificationPayload on the tokio channel
                              unknown SID    -> pending buffer (replayed by register())
                          ──▶ EventProcessor::start_upnp_processing        src/events/processor.rs
                              process_upnp_notification: SID -> subscription (get_subscription_by_sid)
                              process_notification_for_registration:
                                EventDetector::record_event(registration)
                                FirewallDetectionCoordinator::on_event_received(ip)
                                sonos-api EventProcessor::process_upnp_event + into_state()
                                EnrichedEvent::observed_at(.., received_at)
                          ──▶ EventSender::send  ──▶  consumer's Receiver (from new())
```

**Step-by-step**:

1. **Method gate.** `req.method().as_str() != "NOTIFY"` → 404. It runs before anything looks at
   the body, so a bodiless browser GET gets 404 rather than 411. NOTIFY is not a standard verb,
   so it is not among `http::Method`'s constants and axum's `MethodFilter` cannot express it;
   comparing `as_str()` against a `&'static str` constructs no `Method` per request.
2. **Body size, enforced twice.** `declared_content_length()` refuses on the declared
   `Content-Length` before a body byte is read (413 over 64 KiB; 411 when absent or unparseable).
   `DefaultBodyLimit::max(MAX_NOTIFY_BODY_BYTES)` then caps the bytes actually read, so the
   ceiling holds even if the header check is changed or a `Content-Length` lies. §10.4.
3. **Headers.** `SID`, `NT` and `NTS` are read with `upnp_header()`; a present value that is not
   UTF-8 is 400.
4. **Header validation** (`validate_upnp_headers`) runs **before** the body is decoded to a
   `String`, so junk requests never pay for the second allocation. SID is required. NT and NTS
   are optional (some devices omit them) but each is checked **independently** when present:
   `NT` must be `upnp:event`, `NTS` must be `upnp:propchange`. A request carrying `NT: garbage`
   and no `NTS` is rejected.
5. **Decode and trace.** `String::from_utf8_lossy` makes the second copy (bounded by the cap).
   The trace preview uses `preview(&event_xml, TRACE_PREVIEW_BYTES)`, which snaps to a UTF-8 char
   boundary (§10.6).
6. **Route.** Registered SID: the payload goes on the channel. Unknown SID: buffered, after a TTL
   sweep and the cap check. The handler answers **200 OK** either way: a 404 could make the
   speaker cancel the subscription, and a buffered event is accepted, not rejected. A send to a
   closed channel is ignored (shutdown).
7. **Process.** The processor task looks the SID up across active subscriptions. An unknown SID
   (a subscription just removed) is dropped at `debug`. Otherwise
   `process_notification_for_registration` reports delivery to the detector — this is what
   confirms a subscription works, so it is never sent to polling for want of a first NOTIFY —
   reports the event to the firewall coordinator, parses with sonos-api, converts with
   `into_state()` (one `downcast` per `Service`), stamps the event with `received_at`, and sends
   it. A parse failure is logged at `warn` and the event dropped; a closed receiver at `debug`.

**Why `record_event` is load-bearing.** Without it no registration ever leaves
`AwaitingFirstEvent`, so *every* registration is sent to polling after `first_event_timeout` on
top of working UPnP events, and with no `Stop` ever constructed it never stops. Any refactor
that moves event handling must keep this call. `test_processor_records_event_with_detector`
drives `process_notification_for_registration` — the real path — with a real event body; a
test calling a thin delegator would not catch the call's deletion.

### 3.3 Secondary Flow: renewal and resubscribe

**Renewal is scheduled from each subscription's grant.** A subscription is due once half the
timeout the device granted has passed (sonos-api's `ManagedSubscription`; 900 s into the default
1800 s grant). The renewal loop (`spawn_subscription_renewal`, `src/broker.rs`) does not tick on
a fixed interval. Each pass calls `check_renewals`, then asks `next_renewal_due_in` for the
earliest due time and sleeps that long, clamped by `renewal_check_wait`:

- the **ceiling** is `renewal_threshold / 2` (150 s by default), also the wait when there are no
  subscriptions;
- the **floor** is `RENEWAL_CHECK_FLOOR`, 2 s, so the loop never spins. A grant shorter than
  about twice the floor can expire before it is renewed; Sonos grants what was asked for;
- a ceiling below the floor is raised to it rather than panicking in `clamp`.

The sleep is also cut short when `create_subscription` adds a subscription (the manager's
`subscription_added` `Notify`). Without that, a short grant created while the loop slept would
not be seen until the ceiling, by which time it had expired. `notify_one` keeps a permit, so a
subscription added while a check is running wakes the next sleep at once. A loop ticking every
150 s against a fixed 300 s margin would let a device granting less than about 300 s see its
subscription lapse between ticks, or renew it on every tick.

**Renewals run concurrently.** `check_renewals` collects the due wrappers under the read lock,
releases it, and runs their RENEWs on a `JoinSet`: N unreachable subscriptions cost one timeout,
not N.

**Failed renewals back off.** A subscription whose RENEW failed stays due, so the loop would
otherwise retry an unreachable speaker every 2 s. Each wrapper's `RetryState` records the
failure and sets the earliest next attempt to `retry_backoff(failures)` from now: 2 s, doubling,
capped at 150 s (`RETRY_BACKOFF_BASE`, `RETRY_BACKOFF_MAX`). `check_renewals` skips a wrapper
inside its backoff (`ready_to_renew`), and `next_renewal_due_in` counts it from the end of the
backoff (`next_attempt_in`), so the loop sleeps instead of waking at the floor. A successful
RENEW resets the state; a replacement wrapper starts fresh. Polling covers the speaker while it
is unreachable, so the slower retry costs only how soon events resume, at most 150 s.

**A dead SID is replaced, not retried forever.** A speaker that has forgotten a SID answers
every RENEW with `412 Precondition Failed`, so retrying can never succeed. A RENEW that fails
with 412, or fails after the subscription has expired, triggers a resubscribe
(`renewal_failure_action`); any other failure is retried once its backoff ends. The 412 reaches
this crate only as text inside `ApiError::NetworkError`, so `is_precondition_failed` matches
`HTTP 412` not followed by another digit; a typed variant on either upstream enum would be a
semver break. `replace_subscription`:

- runs the fresh SUBSCRIBE through `run_blocking` with no lock held;
- under the map's write lock, swaps the new wrapper in only if the registration still holds the
  *old* one (`Arc::ptr_eq`). If it was removed or replaced while the SUBSCRIBE was in flight,
  the new SID is UNSUBSCRIBEd on the blocking pool instead and the call reports
  `ResubscribeOutcome::Gone`;
- still under that lock, calls `EventDetector::resubscribed` (re-arming the first-NOTIFY check),
  *then* registers the new SID with the router and unregisters the old one. Re-arming after
  routing would race the new SID's initial NOTIFY, which arrives within about 100 ms, and
  overwrite it. Swapping the router under the map lock means a concurrent `remove_subscription`
  either runs first (no swap happens) or sees and releases the new SID; `remove_subscription`
  therefore unregisters the SID it actually removed, as well as the one the broker read
  beforehand;
- UNSUBSCRIBEs the old wrapper, best effort. `ManagedSubscription::unsubscribe` marks it
  inactive before any I/O, so its `Drop` never sends a blocking UNSUBSCRIBE from the runtime;
- logs at `warn`, once per resubscribe, with ip, service, old and new SID.

Resubscribes run concurrently on a second `JoinSet`, which is why `check_renewals` takes
`self: &Arc<Self>`: each task holds its own `Arc<SubscriptionManager>`. The same registration is
never resubscribed twice at once: each registration has one wrapper, and the renewal loop awaits
each `check_renewals` before the next. A successful resubscribe counts as a renewal in the
returned count.

A failed resubscribe calls `EventDetector::subscription_lost` (polling starts on the detector's
next check), is logged at `debug`, and is retried once its backoff ends, because the dead SID
stays in place and its next RENEW fails the same way.

The subscription manager holds the router (`with_event_router`) and the detector
(`with_event_detector`) because only it knows when a SID changes or a subscription is lost;
silence alone tells the detector nothing (§3.4).

### 3.4 Secondary Flow: polling fallback (start and stop)

```
 no first NOTIFY within first_event_timeout  ─┐
 subscription lost (resubscribe failed)       ├─▶ EventDetector::check ─▶ PollingRequest{Start}
 device known Blocked (at registration)  ─────┼─▶ activate_eager_polling ─▶ start + mark_polling_active
 SUBSCRIBE failed (at registration)  ─────────┴─▶ PollingScheduler::start_polling (irreversible)
                                                        │
                                                        ▼
                                         PollingTask::polling_loop ─▶ DeviceStatePoller::poll
                                                        │  state differs from last poll?
                                                        ▼
                                         EnrichedEvent { PollingDetection } ─▶ EventSender
 any NOTIFY for the registration ─▶ record_event ─▶ PollingRequest{Stop} ─▶ stop_polling
```

**The rule: poll only on hard evidence that events cannot be delivered.** A Sonos speaker sends a
NOTIFY only when state changes, so a healthy idle speaker is silent for as long as nothing
happens. The detector once switched a registration to polling after 30 s without a NOTIFY; in a
live run against six speakers every one of them polled every 5 s from about 40 s after startup
(some 72 extra SOAP calls a minute) and flapped back to events on each change. Each registration
now carries a private `Delivery` state for its *current* SID:

| `Delivery` | Set by | Polling due |
|------------|--------|-------------|
| `AwaitingFirstEvent(since)` | `register_subscription` (registration), `resubscribed` (new SID) | once `first_event_timeout` (15 s) has passed since `since` → `NoFirstEvent` |
| `Confirmed` | `record_event` (any NOTIFY) | never: silence from here is idleness |
| `Lost` | `subscription_lost` (resubscribe failed) | at once → `SubscriptionLost` |

UPnP sends an initial NOTIFY with the full state right after every SUBSCRIBE; in the live run
each arrived within about 100 ms. A SID with none after 15 s cannot deliver events: a firewall,
or a callback URL the speaker cannot reach. A successful resubscribe issues a new SID and re-arms
`AwaitingFirstEvent`, because a working old SID says nothing about the new one.

The cost: a speaker that silently stops delivering after its first NOTIFY is not noticed until
something else reveals it. For a reboot that is the next RENEW, due at half the grant (15 minutes
into the default 30): it is answered 412, and the resubscribe re-arms the check. A dead callback
server is never noticed (§14.1). Polling every idle speaker to cover those cases is what this
rule removed.

`PollingReason` is crate-private: `FirewallBlocked`, `NoFirstEvent`, `SubscriptionLost`.

**Entering polling.** `polling_reason` is set to `Some(..)` in exactly two places, and setting
it is what suppresses duplicate `Start`s:
- `EventDetector::check`, run by `start_monitoring`'s task every `first_event_timeout / 3` (at
  least 1 s), for each registration whose `Delivery` makes polling due. It decides and marks
  under one write lock, so a request is never sent twice;
- `mark_polling_active`, called by `activate_eager_polling` after a firewall-driven start
  (`FirewallBlocked`).

It is deliberately *not* set when the SUBSCRIBE failed: that registration has no detector entry
at all (§3.1 step 6).

**Leaving polling.** `record_event`, called for every NOTIFY:
1. sets `Delivery::Confirmed`, which is the only thing that keeps the check from sending a
   healthy subscription to polling once its first-NOTIFY wait is over;
2. clears any polling-start backoff;
3. if `polling_reason` is `Some`, takes it and sends `PollingRequest{Stop}` carrying the original
   reason. The request is built under the lock and sent after releasing it.

The polling-request task handles `Stop` with `PollingScheduler::stop_polling` and logs at `info`
("UPnP events resumed; polling stopped").

**Requests are handled in order on one task** (`spawn_polling_request_processing`): concurrent
handling could apply a `Start` and a `Stop` for one registration out of order.

**Stopping is prompt, and does not block unrelated callers.**

1. *Shutdown is signalled, not just flagged.* `ShutdownSignal` is an `AtomicBool` plus a
   `tokio::sync::Notify`, and every sleep in the loop goes through `sleep_or_shutdown`, a biased
   `select!` over the notify and the sleep. Reading a flag only at the top of the loop made a
   stop wait out the interval (5 s), a full poll (several sequential SOAP calls, each with a 5 s
   connect / 10 s read timeout) and the error backoff (up to 30 s): over a minute against an
   unreachable speaker. Now only the in-flight poll delays shutdown. `notify_one` rather than
   `notify_waiters` is deliberate: the latter is lost when no task is parked at that instant, so
   a stop issued mid-poll would let the *next* sleep run to completion.
2. *`stop_polling` does not hold `active_tasks` across the await.* `remove` takes the task out
   of the map first, so the write guard would protect nothing during `shutdown().await` while
   blocking every other accessor — `start_polling` for unrelated registrations included — and,
   since requests are handled by one task, every queued `Start`/`Stop` behind it. Releasing the
   guard is safe because the map no longer references the task; a racing `start_polling` for the
   same registration sees "not polling" and spawns a fresh task.

**Staleness rule for queued `Start`s.** A `Stop` must still await the in-flight poll, which
against an unreachable speaker is seconds, so the queue can fall behind. A `Start` queued behind
it can drain after its registration was unregistered. `start_polling` validates only "already
polling" and the cap, so it would spawn a task for a registration that exists nowhere, and
nothing could stop it: no subscription means no NOTIFY, the detector has no entry, and
`unregister_speaker_service` returns `NotFound` before reaching the scheduler. Only dropping the
broker would reap it. `handle_polling_request` therefore re-checks `registry.get_pair(..)`
immediately before starting and drops stale requests at `debug`.

**Failure handling.** If a requested `Start` fails (in practice, the cap is full), the handler
calls `EventDetector::polling_start_failed`. It clears `polling_reason`; left set, it would
suppress the check for the registration forever. It also backs the next attempt off:
`polling_retry_backoff` is one `first_event_timeout`, doubling, capped at
`MAX_POLLING_RETRY_BACKOFF` (600 s), because without the delay a full cap was re-requested on
every check for every registration over it. The first failure of a run logs at `error` and the
retries at `debug`. A successful start (`polling_started`) or any NOTIFY ends the run. A
successful start logs at `info` ("UPnP events unavailable; polling instead", with the reason).

### 3.5 Secondary Flow: release, unregister and teardown of the facade

**Release.** `WatchGuard::drop` drops the lease. On the last one `sublease` arms a 50 ms
deadline; its timer thread then calls `SonosTransport::unsubscribe` under the pool lock, which
enqueues `Unsubscribe` and clears the watched set for the service.

**Unregister** (`EventBroker::unregister_speaker_service`). The worker looks the registration ID
up in its `(ip, service)` map and calls the broker, which reads the subscription's SID *before*
anything removes it (it is needed to release the router) and passes it to
`teardown_registration`, which:

1. stops polling (`stop_polling`);
2. removes the subscription (`remove_subscription`: drops it from the map, unregisters the SID it
   removed from the router, UNSUBSCRIBEs on the blocking pool). A failure here is `debug`:
   normal when the speaker is gone or the registration only ever polled;
3. releases the SID it was given from the router, unconditionally — even if the UNSUBSCRIBE
   failed, routing that SID serves no purpose, and skipping it leaks the SID in the router's set
   for the process lifetime;
4. drops the detector entry;
5. drops the registry entry, returning the pair (`RegistryError::NotFound` for an unknown ID).

**Dropping the manager.** There is no `Drop` impl and no shutdown command. The transport holds
the only command sender, so the channel closes exactly when the pool's state is freed: once the
manager and every `WatchGuard` are gone, and any teardown in flight has returned. Freeing it
first tears down every key still in its grace period — enqueuing an `Unsubscribe` and calling
the registry for each — and only then drops the sender. The worker receives buffered commands
before it sees the channel close, so those teardowns reach the broker, provided the process
keeps running long enough: the worker thread is detached, not joined, so a process that exits
right after the drop can lose them, and the speaker then drops the subscription when its
timeout expires. When the channel closes the command loop ends and drops the broker (§3.6),
which drops the last event senders, so the consumer's receiver ends.

If the consumer drops its receiver first, the broker's sends start failing: the processor drops
each NOTIFY at `debug`, and each polling task exits at its next change. Commands are still
handled until the channel closes.

### 3.6 Secondary Flow: broker teardown by drop

There is no shutdown method. Dropping the `EventBroker` stops it:

1. **`Drop` aborts its four background tasks**: UPnP processing, polling-request processing, the
   detector's monitor and the renewal loop. Each holds `Arc`s to the components and waits on a
   channel or timer that never closes by itself, so a dropped `JoinHandle`, which only detaches,
   would leave them running for the life of the runtime. Aborting them is what releases the
   subscription manager and the polling scheduler.
2. **Polling tasks stop with the scheduler.** Dropping it drops each `PollingTask`, whose `Drop`
   aborts its loop. The loop notices a closed channel only when it has a change to send, so
   without the abort it would keep polling.
3. **The firewall coordinator's `Drop` aborts its timeout monitor.**
4. **The callback server shuts down gracefully**: listener closed, in-flight requests finished.
5. **Live subscriptions are released as the runtime reaps the aborted tasks.** When the last
   `Arc<SubscriptionManager>` goes, each `ManagedSubscription` still held is dropped, and its
   own `Drop` sends a blocking UNSUBSCRIBE on whichever runtime thread performs the drop.
6. **The consumer's receiver ends** once the queued events are delivered: the processor, the
   scheduler and every polling task held the senders, and all are gone.

In production step 5 almost never has anything to do: the worker drops the broker only after
the command channel closes, which happens after the pool's final teardowns have arrived, and
each teardown's `unregister_speaker_service` UNSUBSCRIBEs on the blocking pool.

Dropping is the only teardown because the broker has a single owner that drops it, and a
separate shutdown method would be a second path that production never takes.

### 3.7 Error Flow

```
[worker gone]           ──▶ Transport::subscribe Err       ──▶ EventManagerError::WorkerDisconnected ──▶ acquire_watch caller
[teardown send fails]   ──▶ sublease on_error              ──▶ debug "teardown not sent"
[registry panics]       ──▶ sublease on_error (no error)   ──▶ error "teardown panicked"
[runtime/broker init]   ──▶ worker logs error, exits       ──▶ later acquires: WorkerDisconnected; receiver ends
[registry full]         ──▶ RegistryError::RegistryFull    ──▶ BrokerError::Registry ──▶ worker warn
[SUBSCRIBE fails]       ──▶ SubscriptionError              ──▶ polling started       ──▶ continues
[… and polling fails]   ──▶ PollingError::TooManyTasks     ──▶ BrokerError::Polling  ──▶ worker warn
[NOTIFY malformed]      ──▶ NotifyRejection                ──▶ 404/400/411/413       ──▶ speaker
[XML parse]             ──▶ EventProcessingError::Parsing  ──▶ warn, event dropped    ──▶ continues
[poll fails]            ──▶ PollingError::Network          ──▶ backoff ≤ 30 s         ──▶ retried forever
[RENEW fails]           ──▶ SubscriptionError::RenewalFailed ─▶ backoff, or resubscribe on 412/expiry
```

**Error handling philosophy**: only `acquire_watch` can fail back to a caller, and only when the
worker is gone. Everything after the command is enqueued is logged and recovered from in the
background, because the caller is a sync UI that cannot do anything better with a network error
than the fallback already does.

A polling task never gives up. After a failed poll it waits `next_poll_delay`:
`interval * 2^errors`, capped at `max_polling_interval` (30 s) and never below `interval`. The
first failure of a run logs at `warn`, the retries at `debug`, and the first success after a run
logs "polling recovered" at `info` with the number of failed polls. It used to stop for good
after five failures in a row, which left the registration with no event source (and a dead task
in the scheduler map) until the process restarted. Stopping polling for a speaker the
subscription layer knows is unreachable, and leaving recovery to the resubscribe, was considered
and rejected: a registration whose *initial* SUBSCRIBE failed has no subscription to resubscribe,
so polling is its only route back.

---

## 4. Features

### 4.1 Feature: Reference counting and grace period

#### What

One GENA subscription per `(ip, service)` while any `WatchGuard` holds it; torn down 50 ms
after the last guard drops unless re-acquired.

#### Why

Many watchers share a subscription, a subscription nobody needs must end, and an
immediate-mode UI re-acquires its handles every frame.

#### How

Delegated to `sublease` (one `HashMap` plus a deadline `BTreeMap` behind one mutex, transport
called inside it). The manager owns none of: the refcount map, the pending-teardown map, a
cancellation token, or a timer. `sublease` guarantees strict subscribe/unsubscribe alternation
per key, that a cancel and an expiry cannot both win, and that a panicking `unsubscribe` is
contained. What this crate adds is the mapping onto commands and the ordering rule in §3.1.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| `sublease` pool | Hand-rolled refcount map, cancellation tokens and timer | The races (cancel vs. expiry, churn, exactly one winner) are tested once, in the crate that owns them |
| Timer on `sublease`'s own thread | Timer on the worker runtime | Teardown timing must not depend on the broker's health |
| Teardown is per service | Per property | It only runs once no guard holds the service, so clearing every watched pair for it is exact |

### 4.2 Feature: One callback endpoint

#### What

One HTTP server receives NOTIFYs from every speaker and service on any path, routing by the
SID header.

#### Why

A server per speaker or service would consume ports (each a firewall rule), repeat address
detection and multiply server infrastructure. The SID is the canonical UPnP identifier; the
path is arbitrary.

#### How

`Router::new().fallback(handle_notify)`: `fallback` is what makes the path arbitrary. Every
SUBSCRIBE carries `base_url()` as its callback, and the router distinguishes events by SID.

**Port selection.** `bind_in_range` binds each port of the range (3400–3500) on `0.0.0.0` in
order and keeps the first listener that succeeds; that listener is the one served. A failed bind
moves on (logged at `trace`); if every port fails, `new()` returns "No available port found in
range {start}-{end}". An earlier version probed with a throwaway `std::net::TcpListener`,
dropped it and bound again inside the spawned task; between the two binds another process, or a
second `new()` in this one, could take the port. Binding is the only availability check that
cannot go stale. `test_concurrent_creation_gets_distinct_ports` pins this.

**Readiness.** No ready signal is needed: the socket is listening as soon as `bind` returns,
before the serve task is spawned, so connections queue in its backlog. Once `new()` returns, a
caller may subscribe knowing events have somewhere to land.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Single endpoint, SID routing | Path-based routing (`/speaker1/avtransport`) | SID is the canonical key; the path is arbitrary |
| Sequential scan | Random port in range | Predictable; random could in theory never find the free one |
| Keep the listener that bound | Probe, then rebind | A probe's answer is stale the moment its listener drops |
| 100-port range | Ephemeral port | Keeps the port in an expected range for firewall rules |

### 4.3 Feature: Per-device firewall detection

#### What

For each device, whether NOTIFYs from it reach the host at all, decided from its first
subscription and cached for later registrations.

#### Why

Each subscription's own first-NOTIFY check (§3.4) already catches a firewall after 15 s. The
per-device cache lets every *later* registration for a device known to be blocked poll at once
instead of waiting out its own 15 s.

#### How

1. `register_speaker_service` calls `on_first_subscription(ip)` before the SUBSCRIBE. A finished
   status is returned as is. Otherwise it inserts (or restarts) `DeviceFirewallState { status:
   Unknown, started_at: now }`, first evicting an arbitrary entry if 100 are tracked.
2. The monitor checks every 1 s; an `Unknown` entry whose `started_at` is `event_wait_timeout`
   or more ago becomes `Blocked`, with a `warn` naming the device. The status change is the
   whole result: callers read it with `get_device_status`, nothing is pushed.
3. The processor calls `on_event_received(ip)` for every NOTIFY; an `Unknown` entry becomes
   `Accessible`. A finished status is left alone.
4. A failed SUBSCRIBE calls `cancel_detection(ip)`, which removes an `Unknown` entry and keeps a
   finished one. `is_tracking` lets the next registration for the device start detection again.
5. After a successful SUBSCRIBE, `EventDetector::evaluate_firewall_status` reads the cached
   status: `Blocked` starts polling at once and records `FirewallBlocked` with the detector, so
   the first event that does arrive stops it. `Accessible` and `Unknown` leave it to the
   per-subscription check, which uses the same 15 s wait.

A device that later sends events stays `Blocked` in the cache; the detector stops its polling
when they arrive. The cached verdict only decides whether a device's later registrations poll
at once. It is per device and cannot be re-armed for the new SID a resubscribe issues, which is
why the per-subscription check exists.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Event-based detection | Active probing of the callback port | Non-intrusive; uses the UPnP flow that has to happen anyway |
| Per-device tracking | Global status | Networks can be asymmetric |
| 15 s wait | 5 s | The initial NOTIFY normally takes ~100 ms; 15 s leaves margin for a slow device |
| Caller reads status | Push results over a channel | The only reader checks at registration; a push channel would cost a task |
| Fixed cap of 100, arbitrary eviction | Configurable LRU | A household has at most 32 players; the cap bounds only pathological input |
| Always on | A flag to disable it | Nothing ever disabled it |

### 4.4 Feature: Per-interface callback address selection

#### What

The advertised callback address is chosen by enumerating the host's IPv4 interfaces. Where a
target speaker is known, the interface whose subnet **actually contains** it is found using the
interface's real netmask.

| Function (`src/callback/server.rs`) | Role |
|----------|------|
| `usable_interfaces()` | IPv4 interfaces, excluding loopback, link-local, unspecified |
| `select_interface(&[(addr, netmask)], target)` | Pure: the interface containing `target`, most specific prefix first |
| `preferred_local_ip(&[(addr, netmask)])` | Target-less choice used for `base_url`: RFC 1918 first, then others, CGNAT (`100.64.0.0/10`) last, ties by address |
| `CallbackServer::local_ip_for_speaker(ip)` | `select_interface` over the real interfaces, for reachability diagnostics |

#### Why

The callback URL has to name an address the *speaker* can reach. The usual "connect a UDP socket
to a public address and read back the local end" trick names the default-route interface, which
with a VPN up is the tunnel, unreachable from any speaker. The failure is silent and
misattributed: the speaker accepts the SUBSCRIBE, has nowhere to deliver, and the detector
reads the silence as a firewall.

`sonos-discovery` binds SSDP per interface for the same reason, so discovery and event delivery
agree about which interface reaches a speaker.

#### How: the netmask is load-bearing

**Assuming /24 is wrong.** The network this SDK is developed against is one **/22**:

| Interface | Address | Netmask | Range |
|-----------|---------|---------|-------|
| `en1` | `192.168.4.32` | `255.255.252.0` | `192.168.4.0`–`192.168.7.255` |

Speakers sit on both `192.168.4.x` and `192.168.5.x` and are all reachable from that one
interface. A /24 comparison would call the `192.168.5.x` speakers off-net.
`test_selects_interface_across_22_subnet` fails under a /24 implementation.

`warn_if_speaker_unreachable` (`src/broker.rs`) runs on a device's first registration and warns
when `local_ip_for_speaker` finds no interface on the speaker's subnet: such a speaker cannot
reach `base_url` and will fall back to polling. It warns at most once per speaker per process
(a static set), because a device's first registration recurs every time all of its
registrations are torn down and re-made; repeats log at `debug`. IPv6 speakers are skipped.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Duplicate ~15 lines of interface filtering from `sonos-discovery/src/ssdp.rs` | Export it from `sonos-discovery` and depend on it | `sonos-events` does not depend on `sonos-discovery`; adding that edge for a filter predicate costs more than the copy |
| Real netmask from `if_addrs::Ifv4Addr::netmask` | Assume /24 | /24 is wrong on the project's own network |
| CGNAT ranked last | All interfaces equal | VPN tunnels (e.g. Tailscale) live there |
| Pure `select_interface` over `(addr, netmask)` | Operate on `if_addrs::Interface` | The /22 and VPN cases are provable offline with synthetic data |
| Most specific prefix wins | First match | Longest-prefix routing semantics |

### 4.5 Feature: Transparent event/polling switching

#### What

The consumer receives one stream of `EnrichedEvent`s whatever their source; `EventSource` says
which.

#### Why

Applications should not need a code path per source. That belongs in this layer.

#### How

The worker passes the consumer's `std::sync::mpsc::Sender<EnrichedEvent>` (`crate::EventSender`)
to `EventBroker::new`. The `EventProcessor` and the `PollingScheduler` each hold a clone, and
each `PollingTask` holds one. Both sources send straight to the consumer's receiver.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Broker sends to the consumer's std `Sender` | A tokio channel drained into a std channel by a forwarding task | Two channels and a task for one hop existed only because the broker and the facade were separate crates. std `send` never blocks, so runtime tasks can call it |
| Unbounded channel | Bounded with backpressure | Events must not be dropped, and a bounded `send` could block a runtime task |
| Source attribution | Hide the source | `sonos-state` reports `WatchMode::Polling` from it, and debugging needs it |
| One consumer | Multi-consumer fan-out | `sonos-state` fans out to its own subscribers ([sonos-state.md](sonos-state.md) §4.1b) |

### 4.6 Feature: Per-service polling

#### What

A poll reads the service's state through the same sonos-api state type a NOTIFY produces, so
polled and evented updates are interchangeable downstream.

#### How

`DeviceStatePoller` (`src/polling/strategies.rs`) is a crate-private enum:

```rust
pub(crate) enum DeviceStatePoller {
    Sonos(SonosClient),          // polls real speakers over SOAP
    #[cfg(test)]
    Fake(FakePoll),              // a closure, no network I/O
}
```

`poll_sonos` is one `match` over `Service` that picks the service's
`sonos_api::services::<service>::state::poll` and wraps its result in the matching `EventData`
variant, then runs it on `spawn_blocking`. A panicked blocking task becomes
`PollingError::TaskFailed`; an `ApiError` becomes `PollingError::Network`.

`GroupManagement` is action-only, with no Get operations, so it returns a constant all-`None`
`GroupManagementState` without touching the network: the first poll emits one event and no
change is detected after it. `sonos-state` ignores GroupManagement events.

One `match` rather than a trait object per service because the service set is the closed
`Service` enum: a missing arm is a compile error.

**Change detection is `PartialEq` on `EventData`.** The loop keeps the last polled state and
emits only when the new one differs. Comparing serialized JSON made a `RenderingControlState`
with several `other_channels` look changed on every poll, because a `HashMap` serializes in
arbitrary order.

**Observation stamping.** The loop captures `Instant::now()` immediately before
`DeviceStatePoller::poll` and passes it to `EnrichedEvent::observed_at`, so the event is ordered
by when the device was *read*. Stamping on return made a poll look one round trip newer than
the state it described — seconds against a slow speaker, enough to wrongly supersede a fresher
NOTIFY or local write. The capture stays below the interval sleep: hoisting it above would
backdate a legitimately newer poll into being dropped as stale.

### 4.7 Feature: Fixed polling interval

#### What

A polling task polls every `base_polling_interval` (5 s) for as long as it runs. After a failed
poll it backs off as in §3.7. `EventSource::PollingDetection { poll_interval }` always carries
the configured interval.

#### Why

An adaptive interval needs real per-task change tracking for a path that exists only while
events are blocked. An earlier adaptive scheme only ever sped up: it recomputed the interval only
when a poll saw a change, always passing "now" as the last-change time, so every change halved
the interval toward a 2 s floor and the "back off when idle" branch never ran.
`test_interval_stays_fixed_across_changes` pins the fixed interval.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Fixed interval | Adaptive with real last-change tracking | Simpler and predictable for a fallback |
| `max_polling_interval` caps the error backoff | Uncapped exponential backoff | Recovery is noticed within 30 s once a speaker answers |
| Retry failed polls forever | Give up after N failures | A task that gave up left its registration with no event source until restart |

---

## 5. Data Model

### 5.1 Core Data Structures

#### `BrokerConfig` (crate-private, `src/config.rs`)

Production always runs on `Default`; the struct exists so tests can pick an OS-assigned callback
port and polling intervals that never fire.

```rust
pub(crate) struct BrokerConfig {
    pub(crate) callback_port_range: (u16, u16),   // (3400, 3500)
    pub(crate) base_polling_interval: Duration,   // 5 s, fixed
    pub(crate) max_polling_interval: Duration,    // 30 s, cap on the error backoff
    pub(crate) max_concurrent_polls: usize,       // 50
    pub(crate) first_event_timeout: Duration,     // 15 s: first-NOTIFY wait and firewall wait
    pub(crate) max_registrations: usize,          // 1000
    pub(crate) renewal_threshold: Duration,       // 300 s: renewal loop sleeps at most half
}
```

Consumed by `EventBroker::with_config`, which hands each value to the component that uses it;
it is not stored on the broker.

#### `SpeakerServiceRegistry` (crate-private, `src/registry.rs`)

`by_id: HashMap<RegistrationId, SpeakerServicePair>` and `by_pair` in the other direction, both
inside one `Registrations` struct behind one `tokio::sync::RwLock`, so the two directions never
disagree. IDs come from an `AtomicU64` starting at 1. `register` enforces `max_registrations`
(`RegistryFull`); `count_for_speaker` scans `by_id`.

#### `DeviceFirewallState` (private, `src/firewall.rs`)

```rust
struct DeviceFirewallState {
    status: FirewallStatus,
    started_at: Instant,
}
```

Detection is finished once `status` is not `Unknown`; there is no separate flag. Created by
`on_first_subscription`; `status` set by `on_event_received` or the monitor; removed by
`cancel_detection` while `Unknown`, or evicted at the cap.

#### Pending buffer entry (private, `src/callback/router.rs`)

`(subscription_id, event_xml, received_at)`. `received_at` doubles as the TTL and eviction key.
Eviction picks the minimum timestamp rather than index 0, because `swap_remove` in `register()`
means index order does not track insertion order.

### 5.2 State Transitions

#### Registration

```
┌──────────────┐ register_speaker_service ┌──────────────────────────────────────┐
│ Unregistered │─────────────────────────▶│ Registered                           │
└──────────────┘                          │  SUBSCRIBE ok  -> UPnP (detector entry)
        ▲                                 │  SUBSCRIBE failed -> Polling, irreversible
        │                                 │                  (no detector entry)  │
        │ unregister_speaker_service      └──────────────────────────────────────┘
        └──────────────────────────────── (stop polling, UNSUBSCRIBE, release SID,
                                           drop detector and registry entries)

 UPnP  ── no first NOTIFY / lost / device Blocked ──▶  Polling (reversible)
 Polling (reversible) ── any NOTIFY ──▶ UPnP
```

**Invariants per state**:
- **Unregistered**: no registry entry, no subscription, no polling task, SID not in the router
- **UPnP**: an active subscription, no polling task, detector `polling_reason == None`.
  **Exactly one SID per registration is in the router.** A resubscribe keeps this by registering
  the new SID and unregistering the old one in the same critical section that swaps the
  subscription; a repeat registration of the pair returns the existing ID without subscribing
- **Polling, reversible**: a subscription exists but its SID had no first NOTIFY, was lost, or its
  device is `Blocked`. The detector entry has `polling_reason == Some(reason)`, and a NOTIFY stops
  polling
- **Polling, irreversible**: the SUBSCRIBE failed. There is no detector entry, so nothing can
  stop polling but unregistration
- **No source**: registered, but a polling start failed on a full cap and is backing off

#### `FirewallStatus`

```
               on_first_subscription()
                        │
                        ▼
                ┌─────────────┐  cancel_detection()  ┌──────────────┐
                │   Unknown   │─────────────────────▶│ Not tracked  │
                └─────────────┘                      └──────────────┘
                 │           │
 on_event_received()       timeout
                 ▼           ▼
          ┌──────────┐  ┌──────────┐
          │Accessible│  │ Blocked  │   (cached; evicted only at MAX_TRACKED_DEVICES)
          └──────────┘  └──────────┘
```

- **Not tracked**: `get_device_status` is `Unknown`, `is_tracking` is `false`
- **Unknown**: `started_at` less than the wait ago (or the monitor has not run since)
- **Accessible / Blocked**: final for the entry's lifetime

### 5.3 Serialization

| Format | Use Case | Library | Notes |
|--------|----------|---------|-------|
| UPnP propertyset XML | NOTIFY bodies | sonos-api's `EventProcessor` (`quick-xml`) | Passed through as a `String` until the processor |
| SOAP | Polls, GENA | `sonos-api` → `soap-client` | Never touched directly here |

---

## 6. Integration Points

### 6.1 Dependencies (Upstream)

| Crate | Purpose | Why This Dependency |
|-------|---------|---------------------|
| `sonos-api` | `SonosClient::subscribe`, `ManagedSubscription`, `EventProcessor`, per-service `state::poll` and state types, `Service`, `SpeakerId`, `ApiError` | Type-safe GENA and SOAP, shared with consumers |
| `sublease` 0.2 | `Pool`, `Lease`, `Transport`, `TeardownError`; `ManualTimer` in tests | The refcount, grace period and teardown race |
| `tokio` | Runtime, channels, `RwLock`/`Notify`, `JoinSet`, `spawn_blocking`, timers | Workspace features (`rt`, `sync`, `time`, `macros`) plus `net` for the listener |
| `axum` | The NOTIFY route | One route, so composition hardly matters; what does is a small tree, first-party `tower`/`hyper` alignment, and a `FromRequest` extractor that runs every gate before the handler with its own status. `default-features = false, features = ["tokio", "http1"]`: the defaults add HTTP/2 and extractors this route never uses. It also keeps `openssl-sys` out of the tree |
| `if-addrs` | IPv4 interfaces with netmasks | Address selection needs real netmasks (§4.4) |
| `thiserror` | Error derives | §7.1 |
| `tracing` | Logging | Lifecycle visibility (§11) |

Dev-dependencies: `reqwest` (the HTTP client for the end-to-end tests), and `tokio`'s `io-util`
and `rt-multi-thread`. `soap-client` is reached only through `sonos-api`. There is no
concurrent-map dependency: every shared structure is a `std` collection behind a tokio `RwLock`
or a `std::sync::Mutex` never held across an await.

### 6.2 Dependents (Downstream)

| Crate | How It Uses Us | API Stability Notes |
|-------|---------------|---------------------|
| `sonos-state` | `StateManager::start_events` creates the `SonosEventManager`, installs `StateWatchRegistry`, takes the event receiver and drains it on its event worker; re-exports `WatchGuard`. Decodes `EnrichedEvent`/`EventData`; records `EventSource` per pair; builds events with `EnrichedEvent::observed_at` and `RegistrationId::new` in tests and `record_test_delivery` | The only dependent. Changes are made in the same workspace commit |

`sonos-sdk` does not depend on this crate. It calls `acquire_watch` through
`StateManager::event_manager()` and names `WatchGuard` through `sonos_state::WatchGuard`.

### 6.3 External Systems

```
┌──────────────────┐  SUBSCRIBE / RENEW / UNSUBSCRIBE, SOAP polls  ┌──────────────┐
│   sonos-events   │──────────────── HTTP :1400 ──────────────────▶│ Sonos speaker│
│ (worker runtime) │◀─────────── HTTP NOTIFY :3400-3500 ───────────│  (UPnP)      │
└──────────────────┘                                               └──────────────┘
```

**Protocol**: UPnP GENA and SOAP over HTTP/1.1. NOTIFY headers: `SID` (required), `NT`
(`upnp:event`, optional, validated if present), `NTS` (`upnp:propchange`, optional, validated if
present), `Content-Length` (required). Body: propertyset XML up to 64 KiB.

**Authentication**: none; UPnP eventing has none.

**Responses we send**: 200 for every valid NOTIFY (buffered if the SID is not yet registered),
400 for bad headers, 411 for no `Content-Length`, 413 for oversized bodies, 404 for anything that
is not NOTIFY.

**Retry strategy**: subscriptions renew at half their grant; a forgotten SID is resubscribed;
failed renewals back off to 150 s; polls back off to 30 s and never give up. The callback server
does not retry anything: speakers do not expect it.

---

## 7. Error Handling

### 7.1 Error Types

The public error, in `src/manager_error.rs`:

```rust
#[derive(Error, Debug)]
pub enum EventManagerError {
    #[error("Background worker has disconnected")]
    WorkerDisconnected,
}
```

Crate-private, in `src/error.rs` (none `#[non_exhaustive]`, none crossing the public API):

```rust
pub(crate) enum BrokerError {
    Registry(#[from] RegistryError),
    Polling(#[from] PollingError),
    CallbackServer(String),       // no port in range could be bound, or no local IP found
}
pub(crate) enum RegistryError {
    NotFound(RegistrationId),     // unregister of an unknown ID
    RegistryFull { max_registrations: usize },
}
pub(crate) enum PollingError {
    Network(String),              // the poll's SOAP call failed
    TaskFailed(String),           // the blocking poll panicked, or the loop did not exit cleanly
    TooManyTasks { max_concurrent_tasks: usize },
}
pub(crate) enum SubscriptionError {
    CreationFailed(String), RenewalFailed(String), UnsubscribeFailed(String), NotFound,
}
pub(crate) enum EventProcessingError {
    Parsing(String), UnknownSubscription(String), ChannelClosed,
}
```

`BrokerError` reaches only the worker, which logs it. `SubscriptionError` and
`EventProcessingError` never leave their modules' callers: a failed SUBSCRIBE becomes a polling
fallback, and a failed event is logged and dropped. Every variant is constructed somewhere; a
variant nothing builds is deleted. `CallbackServer::new` returns `Result<Self, String>` with
"No available port found in range {start}-{end}" or "Failed to detect local IP address".

HTTP rejections are one private enum, `NotifyRejection`, the `FromRequest::Rejection` of the
`NotifyRequest` extractor. Each variant implements its own status, so there is no central
mapping and no catch-all 500:

| Variant | Status | Meaning |
|---------|--------|---------|
| `NotNotify` | 404 | Not a NOTIFY. Deliberately not 405, which would advertise the NOTIFY verb to a scanner |
| `InvalidUpnpHeaders` | 400 | Missing SID, bad NT/NTS, or a header value that is not UTF-8 |
| `BodyTooLarge(u64)` | 413 | Declared `Content-Length` over 64 KiB; logged at `warn` with the limit, because if a speaker sent it a real event was lost |
| `LengthRequired` | 411 | No parseable `Content-Length`, so the body cannot be bounded before reading |
| `UnreadableBody(BytesRejection)` | 413 or 400 | The read hit `DefaultBodyLimit`, or the connection failed part-way; axum's own mapping is reused |

A non-UTF-8 SID/NT/NTS is 400 because none of them can be valid without being text: it is a
malformed request, not a server fault.

### 7.2 Error Philosophy

| Principle | Implementation | Rationale |
|-----------|---------------|-----------|
| Graceful degradation | Polling on any evidence that events cannot arrive | Continuous operation over failure |
| One caller-visible error | `WorkerDisconnected` from `acquire_watch` | The sync caller cannot act on network errors better than the fallback does |
| Fail fast at startup | No port or no local IP fails `EventBroker::new`; the worker logs and exits | A broker that cannot receive events should not pretend to |
| Always 200 for a valid NOTIFY | Buffer unknown SIDs instead of 404 | A 404 can make a speaker cancel the subscription |
| Log first failures loudly, retries quietly | `warn`/`error` once per run, `debug` after | A long outage must not flood the log |

### 7.3 Error Recovery

| Error | Recoverable | Recovery Strategy |
|-------|-------------|-------------------|
| `EventManagerError::WorkerDisconnected` | No | The worker is gone. The SDK registers the watch directly with `sonos-state` and reports `WatchMode::Polling` with no subscription |
| `BrokerError::CallbackServer` | No | `EventBroker::new` fails; the worker logs and delivers no events |
| `SubscriptionError::CreationFailed` | Yes | Polling fallback |
| `SubscriptionError::RenewalFailed` | Yes | 412 or expired: resubscribe. Otherwise retried after a 2 s–150 s backoff |
| `PollingError::Network` | Yes | Backoff capped at 30 s, retried for as long as the registration exists |
| `PollingError::TooManyTasks` | Yes | At registration: `BrokerError::Polling`, registration removed. On a fallback start: retried after `polling_retry_backoff` |
| `EventProcessingError::Parsing` | Yes | `warn`, drop the event, continue |
| `EventProcessingError::UnknownSubscription` | Yes | `debug`, drop the event (a subscription just removed) |
| Pending-buffer eviction | Partial | The dropped event's state returns with the next NOTIFY or poll for that SID |
| Serve task error | No | Logged at `error`; the server stops. A subscription that had delivered its first NOTIFY goes silent rather than polling (§14.1) |
| Registry panic in teardown | Yes | Caught by `sublease`; one teardown lost, logged at `error` |

---

## 8. Testing Strategy

### 8.1 Testing Philosophy

```
                    ┌───────────────────┐
                    │  Integration/E2E  │  Through sonos-sdk and sonos-cli with real devices
                    └─────────┬─────────┘
              ┌───────────────┴───────────────┐
              │       Component Tests         │  Real worker / broker / callback server, and a
              │                               │  scripted speaker on 127.0.0.1:1400
              └───────────────┬───────────────┘
    ┌─────────────────────────┴─────────────────────────┐
    │                   Unit Tests                       │  Inline #[cfg(test)] modules
    └────────────────────────────────────────────────────┘
```

Every test is inline: the API they drive is crate-private, so there is no `tests/` directory and
there are no examples. 94 tests: `src/callback/server.rs` (14), `src/callback/router.rs` (12),
`src/broker.rs` (11), `src/polling/scheduler.rs` (11), `src/manager.rs` (8),
`src/subscription/event_detector.rs` (9), `src/callback/end_to_end_tests.rs` (9),
`src/firewall.rs` (6), `src/subscription/manager.rs` (6), `src/registry.rs` (4),
`src/events/processor.rs` (2), `src/polling/strategies.rs` (1), `src/error.rs` (1).

**Mutation-testing note.** These guards are only meaningful because they drive the real call
sites. A test that exercises a thin extracted helper can pass with the production call to that
helper deleted. When adding coverage, delete the call site and confirm the test fails. Every
test named below as "verified" was checked that way.

### 8.2 Facade tests (`src/manager.rs`)

Built with `SonosEventManager::assemble` and no worker: the test holds the command receiver and
asserts exactly what was sent, and injects `sublease::ManualTimer`, so nothing sleeps on the
grace period. Races are held open by a `ParkingRegistry` that parks inside `unregister` until the
test releases it, and every wait is bounded (`PATIENCE`, 5 s) so a regression fails rather than
hangs. Races `sublease` tests itself are not repeated.

| Test | Guards |
|------|--------|
| `test_shared_subscription_torn_down_after_grace` | One subscribe for two guards; teardown after the grace both unsubscribes and unregisters |
| `test_expiry_racing_reacquire_keeps_the_watch_registered` | The ordering rule in §3.1 (catches `register_watch` moving before `lease` whenever the re-acquire reaches `lease()` within the test's 20 ms window) |
| `test_manager_drop_during_teardown` | Dropping the manager mid-teardown neither blocks nor panics |
| `test_drop_tears_down_keys_in_grace` | Drop enqueues `Unsubscribe` for keys in grace before the channel closes |
| `test_registry_panic_costs_one_teardown` | A panicking registry costs one teardown; later ones still run |
| `test_acquire_with_worker_gone_registers_nothing` | A failed acquire rolls back |
| `test_new_smoke` | The real constructor, worker and default timer, watching on loopback (binds a callback port from 3400–3500). Holds `SPEAKER_PORT_LOCK`, because its SUBSCRIBE goes to `127.0.0.1:1400` and would otherwise consume a SID a fake-speaker test scripted |
| `test_notify_reaches_the_event_receiver` | End to end through the real worker: subscribe to a fake speaker, send a NOTIFY to the callback URL from its SUBSCRIBE, and read the event from the receiver `new()` returned as a `UPnPNotification`. Fails if the broker is handed a sender other than the one behind that receiver |

### 8.3 Broker, detector, subscription and polling tests

- [x] Registration duplicate verdict and capacity (`src/registry.rs`,
      `test_register_reports_duplicate_only_for_repeats`, `test_registration_limit`)
- [x] Polling interval stays fixed (`test_interval_stays_fixed_across_changes`); GroupManagement
      polling is stable and offline (`test_group_management_poll_is_stable_and_offline`)
- [x] Observation stamping: a NOTIFY carries its arrival instant
      (`test_enriched_event_carries_arrival_instant_not_processing_instant`); a poll carries the
      instant its request was issued (`test_polling_event_observed_before_its_request`,
      `test_polling_event_does_not_supersede_a_fresher_observation`,
      `test_newer_polling_event_still_supersedes`)
- [x] Polling fallback lifecycle, offline, one test per production call site, each verified:
  - `events::processor::tests::test_processor_records_event_with_detector` — the processor
    reports delivery, so a healthy registration never polls
  - `subscription::event_detector::tests::test_stop_emitted_when_events_resume_during_polling`
    — `Stop` is emitted exactly once when events resume
  - `broker::tests::test_unregister_releases_router_sid` — unregistration releases the SID
  - `broker::tests::test_eager_polling_is_recorded_with_detector` — firewall-driven polling is
    recorded, so a later event can stop it
  - `broker::tests::test_stale_start_does_not_spawn_polling_task` — a `Start` for an
    unregistered registration is dropped
  - `broker::tests::test_failed_start_clears_polling_marker` — a failed `Start` clears the marker
  - `test_failed_polling_start_backs_off_before_asking_again` and
    `test_polling_retry_backoff_doubles_up_to_the_cap` — a failed start is not re-requested on
    the next check
- [x] The fallback rule (§3.4). `check` takes the current time, so `check_after_for_test` shows
      what the monitor would do later without a real sleep. Each verified:
  - `test_idle_after_first_event_never_polls` — an hour of silence after a NOTIFY starts no
    polling. Fails if `record_event` restarts a clock instead of confirming delivery
  - `test_no_first_event_starts_polling` — polls once the wait is over, not before, and once
  - `test_resubscribe_rearms_first_event_check` — the new SID must prove itself; its first NOTIFY
    stops polling
  - `test_lost_subscription_polls_until_events_resume`
  - `test_monitor_runs_the_check`
  - `subscription::manager::tests::test_renewal_412_resubscribes_and_swaps_sid` also asserts the
    resubscribe re-arms the detector, and `test_failed_resubscribe_reports_subscription_lost`
    that a resubscribe answered 500 reports the subscription lost
  - `broker::tests::test_idle_subscription_stays_on_events_and_silent_one_polls` — through a
    real broker, its monitor and the callback server with a 300 ms wait: of two subscriptions on
    the fake speaker, the one sent a NOTIFY stays on events through 2.5 s of silence and the one
    sent none polls. The detector-before-router order in `register_speaker_service` is not
    covered: the race it closes cannot be forced from a test
- [x] Shutdown promptness (RFC 5737 TEST-NET-3 addresses; each verified):
  - `test_stop_polling_does_not_hold_lock_across_shutdown` — a concurrent
    `start_polling`/`is_polling` completes while a slow shutdown is in flight; asserts the
    stopper is not finished first, so it cannot pass vacuously
  - `test_shutdown_interrupts_pending_sleep` — a stop cuts short a 60 s sleep
  - `test_shutdown_signal_wakes_a_later_sleep` — pins `notify_one` over `notify_waiters`
- [x] Polling never gives up: `test_polling_survives_a_long_run_of_failures` (eight failures,
      then an answer), `test_next_poll_delay_backs_off_to_the_cap` (5, 10, 20, then 30 s)
- [x] Teardown by drop: `test_dropped_task_stops_polling`;
      `broker::tests::test_drop_unsubscribes_and_stops_tasks` (the receiver ends and the
      UNSUBSCRIBE is sent); `firewall::tests::test_drop_stops_timeout_monitor` (observed through
      a `Weak` to the state map, which only the monitor otherwise holds);
      `server::tests::test_drop_shuts_the_server_down`
- [x] Against the scripted speaker (each verified):
  - `test_duplicate_registration_does_not_resubscribe` — a duplicate returns the existing ID and
    the speaker sees one SUBSCRIBE; a second service on the same speaker is a new registration
  - `test_stalled_subscribe_does_not_block_notify_intake` (§3.1)
  - `test_renewal_failure_action` — 412 and expiry resubscribe; other failures, and `HTTP 4120`,
    retry
  - `test_renewal_412_resubscribes_and_swaps_sid` — the registration maps to the new SID, the
    old one is no longer found or routed, and is UNSUBSCRIBEd. The speaker grants 2 s and the
    test waits 1.1 s, past half the grant but short of expiry, so the resubscribe is due to the
    412
  - `test_resubscribe_after_removal_cancels_new_subscription` — the compare-and-swap; also pins
    that `remove_subscription` releases its SID from the router
- [x] Renewal scheduling (each verified): `test_renewal_check_wait` (floor, ceiling, no panic
      below the floor), `test_retry_backoff`, `test_failed_renewal_backs_off_before_retrying`
      (fails if `check_renewals` or `next_renewal_due_in` ignores the backoff, or the failure is
      not recorded), `test_renewal_loop_renews_short_grant_before_expiry` (a 6 s grant is renewed
      between 2.5 s and 6 s after the SUBSCRIBE)
- [x] Callback URL from one source: `test_base_url_is_reused_not_rebuilt`

### 8.4 Callback server tests

`src/callback/server.rs` and `src/callback/router.rs` (unit), `src/callback/end_to_end_tests.rs`
(real HTTP with a `reqwest` client and raw sockets):

- [x] Concurrent `new()` on one narrow range gets distinct ports
      (`test_concurrent_creation_gets_distinct_ports`, fails under probe-then-bind); a taken port
      is skipped (`test_skips_taken_port_in_range`); a fully taken range is an error
      (`test_whole_range_taken_is_an_error`)
- [x] Subnet containment across a /22 (`test_selects_interface_across_22_subnet`), most specific
      prefix (`test_selects_interface_on_target_subnet`), tunnel not chosen
      (`test_tunnel_interface_not_chosen_for_lan_target`), unusable addresses filtered
      (`test_unusable_addresses_are_filtered`), local IP detection (`test_detect_local_ip`)
- [x] Header validation, NT and NTS checked independently
      (`test_validate_upnp_headers_checks_nt_and_nts_independently`)
- [x] UTF-8-safe preview (`test_event_xml_preview_handles_multibyte_boundary`: 198 ASCII bytes
      then a codepoint spanning the cut)
- [x] Router: register and route, unregister, buffer and replay, TTL sweep on `register` and on
      `route_event` (`test_stale_entries_swept_on_route`), unregister drains, per-SID isolation,
      cap and drop-oldest (`test_pending_buffer_is_bounded`,
      `test_pending_buffer_evicts_oldest_first`), replay keeps the arrival instant
      (`test_replayed_event_keeps_original_arrival_instant`)
- [x] Firewall coordinator transitions (`test_first_subscription_starts_monitoring`,
      `test_event_received_marks_accessible`, `test_timeout_marks_blocked`,
      `test_cached_status_reused`, `test_cancel_detection_drops_only_unfinished_detections`)
- [x] End to end: event flow, concurrent subscriptions, dynamic registration, URL and port,
      malformed requests, NOTIFY-before-register replay, 413 for an oversized body, 400 for an
      invalid NT with no NTS, 411 for no `Content-Length`

### 8.5 Test Fixtures & Mocks

| Dependency | Strategy | Location |
|------------|----------|----------|
| Speaker GENA endpoint | `FakeSpeaker`: scripted HTTP responder on `127.0.0.1:1400`; per test, its SIDs, first grant and RENEW reply (`412`, `500`, or a grant). Records each request and the last `CALLBACK` URL | `src/fake_speaker.rs` |
| Speaker that never answers | `StallingSpeaker`: accepts and holds the connection | `src/broker.rs` tests |
| Polling | `DeviceStatePoller::Fake`, a closure returning scripted `EventData` | `src/polling/strategies.rs` |
| Grace-period clock | `sublease::ManualTimer` | `src/manager.rs` tests |
| Watch registry | `OrderingRegistry`, `ParkingRegistry`, `PanickingRegistry` | `src/manager.rs` tests |
| Network interfaces | Synthetic `(addr, netmask)` pairs into the pure selectors | `src/callback/server.rs` tests |
| Unreachable speaker | RFC 5737 TEST-NET-3 (`203.0.113.x`) | Throughout |
| `ManagedSubscription` | Only `FakeSpeaker` can produce one | Logic that would otherwise need one is extracted into functions taking collaborators explicitly — `teardown_registration`, `handle_polling_request`, `activate_eager_polling`, `process_notification_for_registration` |

**Port 1400.** The SOAP client always targets port 1400, so tests that bind a fake speaker there
cannot pick their own port. They hold `SPEAKER_PORT_LOCK` (`src/lib.rs`), and skip with a message
when the port is taken by something outside the test binary. They unregister (or drop their
guard and wait for the UNSUBSCRIBE) before releasing the lock: a dropped broker sends its
UNSUBSCRIBEs only as the runtime reaps its tasks, possibly to the next test's speaker.

**Callback ports.** Tests must not hardcode a range. `free_port_range()` binds `0.0.0.0:0`, records
the OS-assigned port and releases it. Hardcoded ranges were disjoint only within one test binary;
two concurrent `cargo test --workspace` runs raced on the low end of each range. Separate
`CARGO_TARGET_DIR`s do not help: the contended resource is the host's port space. The three
port-selection tests need a *block* of consecutive ports, from `free_port_block(len)` in
`src/callback/server.rs`: it draws from 20000–30999, below every OS ephemeral range (macOS hands
out ephemeral ports sequentially, so neighbouring tests' `bind(0)` calls landed inside a block
taken from that range), keeps blocks disjoint within a process with an atomic offset, starts at a
PID-derived base, and checks the block free by holding all of it at once.

### 8.6 Integration Tests

None in this crate. Behaviour against real speakers is exercised through `sonos-sdk` and the
`sonos-cli` application.

---

## 9. Performance

### 9.1 Performance Goals

| Metric | Target | Rationale |
|--------|--------|-----------|
| NOTIFY to consumer | < 100 ms | Real-time feel |
| Polling latency | interval + one poll | Fallback only |
| Memory per in-flight request | ≤ ~128 KiB | 64 KiB body plus one lossy-decode copy, under hostile input |
| Concurrent polling tasks | 50 | Bound load on speakers |

### 9.2 Critical Paths

1. **NOTIFY intake** (`handle_notify`, `EventRouter::route_event`). Header extraction is O(1).
   `route_event` takes the router's *write* lock, because the registered check and the buffering
   must be one critical section; at UPnP event rates that costs nothing. The body is copied once
   by `from_utf8_lossy`, bounded by the cap, and only after header validation.
2. **Processing** (`EventProcessor::process_upnp_notification`). The SID lookup scans every
   active subscription (O(subscriptions)); XML parsing is O(body).
3. **Registry**. O(1) lookups in either direction under one lock; `count_for_speaker` is a scan,
   run once per registration.

### 9.3 Resource Management

| Resource | Acquisition | Release |
|----------|-------------|---------|
| Worker thread and runtime | `SonosEventManager::new` | Command channel closes (manager and every guard gone); the thread is detached |
| `sublease` timer thread | Pool build | With the pool |
| GENA subscription | First lease for an `(ip, service)` | 50 ms after the last guard; on broker drop via `ManagedSubscription`'s `Drop` |
| Router SID | Subscription creation or resubscribe | Unregistration, resubscribe swap, `remove_subscription` |
| Polling task | Fallback trigger | `Stop` (events resumed), unregistration, or drop |
| Broker background tasks | Broker creation (four) | Aborted on drop |
| Callback port | Server creation | Server drop (graceful shutdown) |
| Firewall states | A device's first subscription | `cancel_detection`, eviction at 100, or coordinator drop |
| NOTIFY body buffer | Per request, ≤ 64 KiB | End of request |
| Pending buffer | Unknown SID, ≤ 256 entries | TTL, cap eviction, replay, or `unregister` |
| Event channel | `SonosEventManager::new` | Every sender gone: broker dropped and its tasks reaped |
| HTTP connections | `SonosClient` singleton | Pooled in `soap-client` |

---

## 10. Security Considerations

### 10.1 Threat Model

The callback server binds `0.0.0.0` and accepts NOTIFY on any path. UPnP eventing has no
authentication, so **any host on the LAN can reach the endpoint**, and the server cannot tell a
speaker from a hostile sender. Every unbounded buffer would be a memory-exhaustion primitive.

| Threat | Likelihood | Impact | Mitigation |
|--------|------------|--------|------------|
| Non-UPnP HTTP traffic | Medium | Low | Method and header gates before the body is decoded |
| Memory exhaustion via large body | Medium | High | 413 on declared or read size over 64 KiB; 411 without `Content-Length` (§10.4) |
| Memory exhaustion via pending buffer | Medium | High | 256-entry cap, drop-oldest, TTL sweep on every `route_event` (§10.5) |
| Panic via non-ASCII payload | Medium | Medium | `preview()` snaps to a char boundary (§10.6) |
| Spoofed SID | Low | Medium | Only registered SIDs are forwarded; the processor drops SIDs with no live subscription |
| Unbounded internal channels | Low | Medium | Gated by the size and buffer caps above |
| XML entity expansion | Low | Medium | Parsing is sonos-api's (`quick-xml`) |
| Resource exhaustion by registration | Low | Medium | `max_registrations` (1000), `max_concurrent_polls` (50) |

### 10.2 Sensitive Data

| Data | Sensitivity | Protection |
|------|-------------|------------|
| Subscription IDs | Low | Not secret; logged for debugging |
| Event XML, track metadata | Low | Playback state; passed through, not stored; bodies only at `trace` |
| Local and speaker IPs | Low | Logged for diagnostics |

### 10.3 Input Validation

| Input Source | Validation | Location |
|--------------|------------|----------|
| HTTP method | NOTIFY only, before anything reads the body | `NotifyRequest::from_request` |
| `Content-Length` | Present and ≤ 64 KiB | `declared_content_length` (declared) **and** `DefaultBodyLimit` (read) |
| `SID` | Present, UTF-8 | `validate_upnp_headers`, `upnp_header` |
| `NT` / `NTS` | If present, `upnp:event` / `upnp:propchange`, each checked independently | `validate_upnp_headers` |
| Event body | Size-capped; parsed by sonos-api | `EventProcessor` |
| SID routing | Must be registered (router) and live (processor) | `EventRouter::route_event`, `get_subscription_by_sid` |
| Registrations | Capacity, duplicates | `SpeakerServiceRegistry::register` |

Header validation must precede `String::from_utf8_lossy`: the decode allocates a second full copy,
so validating first means an invalid request costs only the capped buffered bytes.

### 10.4 Body Size Limit

`MAX_NOTIFY_BODY_BYTES = 64 * 1024`.

Without a limit the whole body is buffered and then copied again when decoded, so two concurrent
1 GB posts would be about 4 GB resident.

| Check | When | What it protects |
|-------|------|------------------|
| `declared_content_length()` | Before a body byte is read | Refuses a hostile declaration for free; turns an undeclared length into 411 |
| `DefaultBodyLimit::max(..)` | While reading | Caps the bytes actually read, even if a lying `Content-Length` gets past the first check or it is later changed |

Chunked bodies get 411 rather than being read: they declare no size, so there is nothing to
refuse up front. Real Sonos devices always send `Content-Length` and never chunk.

| Payload | Typical size |
|---------|--------------|
| Volume / Mute / TransportState propertyset | ~1–5 KB |
| `ZoneGroupTopology`, small household | ~2–5 KB |
| `ZoneGroupTopology`, 32 players (the Sonos maximum) | ~20–30 KB |

`ZoneGroupState` carries a double-escaped topology document with a UUID, `Location` URL and
`ZoneName` per player, a few hundred bytes each. 64 KiB is ~2x the worst case and ~10x typical
events, while capping a hostile request at ~128 KiB.

### 10.5 Pending Buffer Cap

`MAX_PENDING_EVENTS = 256`, drop-oldest; `BUFFER_TTL = 5 s`.

The buffer bridges the race between a SUBSCRIBE response and the `register()` that follows it,
during which the speaker's initial NOTIFY can arrive. `route_event` buffers *any* unrecognised
SID, and each entry holds a full body, so a sender spraying random SIDs would otherwise grow it
without bound. `route_event` sweeps and enforces the cap on every buffering operation, so cleanup
does not depend on `register()` ever being called.

Legitimate occupancy is 0–5 entries, so 256 cannot be reached by normal operation even when a
large household brings every subscription up at once. The newest entry is both the most current
state and the most likely to still have a `register()` coming, so the oldest is the cheapest to
lose.

### 10.6 UTF-8 Boundary Safety

Slicing a `&str` inside a multi-byte codepoint panics: 198 ASCII bytes followed by a 3-byte
codepoint make `&event_xml[..200]` panic. Event XML routinely carries non-ASCII track metadata,
so a naive trace preview was a request-handler panic any sender could trigger. `preview(s, max)`
walks the cut back to the nearest char boundary; it is a free function so it can be unit-tested.

---

## 11. Observability

### 11.1 Logging

| Level | What's Logged |
|-------|--------------|
| `error` | Worker could not build its runtime or broker ("no events will be delivered"); first failure of a run to start polling ("events for this service are lost until it recovers"); eager polling failed for a blocked device; callback serve task stopped with an error; a teardown panicked (`WatchRegistry`) |
| `warn` | Worker failed to register a pair; "speaker dropped its event subscription; resubscribed" (ip, service, old and new SID); "speaker is not on any local subnet", once per speaker; a device marked `Blocked`; "failed to process UPnP event; update dropped"; "polling failed; retrying with backoff", once per run; oversized NOTIFY body |
| `info` | Callback server listening (port); event worker started / shut down; "UPnP subscription failed; falling back to polling"; "UPnP events unavailable; polling instead" (with reason); "UPnP events resumed; polling stopped"; "polling recovered" |
| `debug` | Registration and unregistration steps; renewals and failed renewals; failed resubscribes; retries of failing polls and starts; stale polling starts dropped; teardown not sent; rejected NOTIFYs (bad headers, unreadable body); accepted events; buffering, eviction and replay; firewall detection steps; dropped events for unknown SIDs |
| `trace` | Each port that failed to bind; each NOTIFY's method, path, sizes and headers; event bodies (truncated by `preview()` past 200 bytes); event routing; polled state changes |

An ordinary failed renewal and a failed resubscribe stay at `debug`: both are retried after a
backoff and polling covers the gap. Fallbacks and recoveries are at `info` because neither cycles
for an idle speaker any more, so each is worth seeing.

### 11.2 Metrics

None. Every lifecycle transition is logged with its registration ID, speaker IP and service.
Counters nobody read cost locks on the hot path, and were removed.

### 11.3 Tracing

`tracing` events only; there are no spans. `handle_notify` is a named async fn, so
request-scoped spans would be one attribute.

---

## 12. Configuration

### 12.1 Configuration Options

None public. `EventBroker::new` always uses `BrokerConfig::default()` (§5.1):

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `callback_port_range` | `(u16, u16)` | `(3400, 3500)` | Ports tried for the callback server |
| `base_polling_interval` | `Duration` | 5 s | Polling interval (fixed) |
| `max_polling_interval` | `Duration` | 30 s | Cap on the poll error backoff |
| `max_concurrent_polls` | `usize` | 50 | Simultaneous polling tasks |
| `first_event_timeout` | `Duration` | 15 s | First-NOTIFY wait per subscription, and firewall wait per device |
| `max_registrations` | `usize` | 1000 | Registered `(ip, service)` pairs |
| `renewal_threshold` | `Duration` | 300 s | Twice the renewal loop's longest sleep |

The struct stays because tests need an OS-assigned callback port and polling intervals long
enough that a fallback task never polls.

Constants:

| Constant | Value | Where |
|----------|-------|-------|
| `GRACE_PERIOD` | 50 ms | `src/manager.rs` |
| `RENEWAL_CHECK_FLOOR` | 2 s | `src/broker.rs` |
| `RETRY_BACKOFF_BASE` / `RETRY_BACKOFF_MAX` | 2 s / 150 s | `src/subscription/manager.rs` |
| `MAX_POLLING_RETRY_BACKOFF` | 600 s | `src/subscription/event_detector.rs` |
| `MAX_NOTIFY_BODY_BYTES` | 64 KiB | `src/callback/server.rs` |
| `TRACE_PREVIEW_BYTES` | 200 | `src/callback/server.rs` |
| `MAX_PENDING_EVENTS` / `BUFFER_TTL` | 256 / 5 s | `src/callback/router.rs` |
| `MAX_TRACKED_DEVICES` | 100 | `src/firewall.rs` |

Firewall monitor tick: 1 s. Detector check: `first_event_timeout / 3`, at least 1 s.

### 12.2 Environment Variables

None.

---

## 13. Migration & Compatibility

### 13.1 API Stability

| API | Stability | Notes |
|-----|-----------|-------|
| `SonosEventManager::{new, acquire_watch}` | Internal | Shaped for `sonos-state`; changed in the same commit as it |
| `WatchGuard` | Internal | Re-exported by `sonos-state` |
| `WatchRegistry` | Internal | Contract in §2.3 |
| `EnrichedEvent`, `EventSource` | Internal | All fields public; `observed_at` is the only constructor |
| `EventData` | Internal | Grows a variant with each new evented service |
| `RegistrationId` | Internal | `new` and `Display` |
| `EventManagerError` | Internal | One variant, not `#[non_exhaustive]` |

### 13.2 Breaking Changes

**Policy**: an internal crate on the workspace version (`version.workspace = true`), published
only so `sonos-sdk` resolves. Breaking changes are made together with `sonos-state`.

### 13.3 Version History

| Version | Changes |
|---------|---------|
| next | `callback-server`, `sonos-stream` and `sonos-event-manager` merged into this crate; public surface cut to eight types; `EventIterator` and the worker's forwarding task removed; the broker sends to the consumer's `Sender` |

---

## 14. Known Limitations

### 14.1 Current Limitations

| Limitation | Impact | Workaround | Planned Fix |
|------------|--------|------------|-------------|
| **One callback URL for all subscriptions** | A household spanning genuinely different subnets gets a URL only one half can reach; the rest logs a warning and polls | Polling still delivers state, less promptly | **Named follow-up**: per-subscription callback URLs. `SubscriptionManager::callback_url` is one `String`, so this needs a signature change from `create_subscription` down; `select_interface` / `local_ip_for_speaker` are the pieces to consume. Moot on the dev network (one flat /22), but multi-subnet households are **not** supported today |
| Interface selection is address-based, not route-based | A speaker reachable only through a gateway is reported unreachable | Polling | Consult the routing table |
| A subscription that stops delivering after its first NOTIFY is not noticed by silence | A rebooted speaker is not updated until its next RENEW (half the grant, 15 min by default) is answered 412; a dead callback server is never noticed | None | Re-arm on a signal that a speaker restarted (e.g. topology change), not on silence |
| Commands are handled one at a time | A SUBSCRIBE to an unreachable speaker delays every later Subscribe/Unsubscribe by up to the SOAP client's timeout. Events and renewals are not delayed | None | Handle commands for different keys concurrently, keeping per-key order |
| A failed registration still holds the lease | The guard exists but nothing subscribes or polls for that pair until it is released and re-acquired | None | Report registration failure back to the facade |
| Registry callback runs under the pool lock | A slow registry stalls every lease and teardown | Contract on `WatchRegistry` | None |
| A failed `Unsubscribe` is forgotten | The speaker may hold the subscription until it expires | GENA subscriptions expire on their own | None |
| Dropping the broker with live subscriptions | Each `ManagedSubscription::drop` sends a blocking UNSUBSCRIBE on the runtime thread | Unregister first, as the worker does | None; the drop path is a backstop |
| Blocking SOAP client | A blocking-pool thread per poll and per GENA call | `spawn_blocking` everywhere | An async SOAP client |
| GroupManagement polling returns a constant empty state | Polling never surfaces GroupManagement state | None needed: action-only, ignored by `sonos-state` | Get operations upstream, if Sonos adds any |
| Chunked NOTIFY bodies rejected (411) | A device omitting `Content-Length` could not deliver events | None needed for Sonos | Revisit if such a device appears |

### 14.2 Technical Debt

| Debt Item | Location | Severity | Remediation Plan |
|-----------|----------|----------|------------------|
| SID lookup scans every subscription | `SubscriptionManager::get_subscription_by_sid` | Low | Index by SID if households ever hold hundreds of subscriptions |
| String errors from `CallbackServer::new` | `src/callback/server.rs` | Low | Typed variants inside `BrokerError` |
| No request-scoped spans | `handle_notify` | Low | `#[tracing::instrument]` |
| Per-module error enums | `src/error.rs` | Low | Each is raised and handled inside its module; revisit when those modules are rewritten |

---

## 15. Future Considerations

### 15.1 Planned Enhancements

| Enhancement | Priority | Rationale | Dependencies |
|-------------|----------|-----------|--------------|
| Per-subscription callback URL | P1 | Multi-subnet households | §14.1 |
| Async SOAP client | P1 | No blocking-pool thread per request | `sonos-api`, `soap-client` |
| Request-scoped spans | P2 | Correlate the log lines of one NOTIFY | None |
| Configurable callback URL | P2 | Docker and NAT setups where detection cannot work | None |
| Per-source-IP rate limiting | P3 | The caps bound memory per request, not request rate | None |

### 15.2 Open Questions

- [ ] **Device disappearance.** A registration persists while its speaker is gone (polling
      retries at most every 30 s). Should the layer above release watches after extended failure?

---

## Appendix

### A. Glossary

| Term | Definition |
|------|------------|
| Registration | One `(speaker_ip, service)` pair tracked by the broker, named by a `RegistrationId` |
| Lease / guard | One `WatchGuard` holding a `sublease::Lease` on an `(ip, service)` key |
| Grace period | The 50 ms after the last guard drops during which a re-acquire cancels the teardown |
| SID | Subscription identifier from the SUBSCRIBE response, carried in every NOTIFY's `SID` header |
| NOTIFY | The HTTP method UPnP uses for event callbacks |
| NT / NTS | Notification type (`upnp:event`) and sub-type (`upnp:propchange`) headers |
| First NOTIFY | The full-state NOTIFY a speaker sends right after each SUBSCRIBE |
| Enriched event | Service state plus registration, speaker, service, source and observation instant |
| Polling fallback | Reading a registration's state every 5 s when its NOTIFYs cannot arrive |

### B. References

- [UPnP Device Architecture 2.0](http://upnp.org/specs/arch/UPnP-arch-DeviceArchitecture-v2.0.pdf), §4 (Eventing)
- [`sublease`](https://crates.io/crates/sublease) — the pool the facade is built on
- [axum](https://docs.rs/axum/), [tokio](https://docs.rs/tokio/)
- [sonos-api specification](sonos-api.md) — `ManagedSubscription`, event parsing, `state::poll`
- [sonos-state specification](sonos-state.md) — `StateWatchRegistry`, the event worker, write ordering
