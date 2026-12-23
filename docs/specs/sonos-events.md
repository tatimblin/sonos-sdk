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
- [x] A subscription with no NOTIFY within 1 s of its SUBSCRIBE polls for its first state at
      once, and one with none within 15 s reports its device silent; one that delivered its
      first NOTIFY never polls for being idle
- [x] A subscription the speaker forgot (RENEW answered 412, or expired) is resubscribed
- [x] Invalid NOTIFYs are rejected with the right status; oversized bodies before being buffered
- [x] The pending-event buffer cannot grow without bound from unrecognised SIDs
- [x] Non-ASCII event payloads never panic the request handler
- [x] A registration whose SUBSCRIBE fails polls meanwhile, and retries the SUBSCRIBE with
      backoff until it succeeds
- [x] Until it is closed, a registration is always subscribing, subscribed or polling
      (checked over every sequence of up to five inputs)
- [x] A SUBSCRIBE that never answers holds up no other registration and no NOTIFY
- [x] Dropping the manager and every guard unsubscribes every registration, stops the worker
      and ends the receiver

---

## 2. Architecture

### 2.1 High-Level Design

```
 sonos-state (StateManager::start_events, PropertyHandle::watch via the SDK)
        │ acquire_watch() -> WatchGuard                 receiver from new()
        ▼                                                         ▲
 ┌──────────────────────────── SonosEventManager ─────────────────┼──────────┐
 │ sublease::Pool<SonosTransport>  key (IpAddr, Service), grace 50 ms,       │
 │   timer: Clock's ManualTimer (driven by the worker), on_error -> tracing  │
 │     │ subscribe / unsubscribe (under the pool lock: enqueue only)          │
 │     ▼                                                          │          │
 │ SonosTransport ── Command ──▶ tokio unbounded channel ◀── Nudge from      │
 │   (+ WatchRegistry::subscription_ended on unsub)               WatchGuard::drop
 └──────────────────────────────────┬─────────────────────────────┼──────────┘
                                    ▼                             │
 ┌──────── thread "sonos-events": one current-thread Tokio runtime ┼─────────┐
 │ worker loop (src/worker.rs), one select! over:                 │          │
 │   commands     Subscribe   -> spawn a registration task       │          │
 │                Unsubscribe -> ToTask::Close                    │          │
 │   task msgs    Bind / Unbind SID, Silent device, Finished      │          │
 │   NOTIFYs      SID -> (ip, service) -> ToTask::Notify          │          │
 │   lease timer  Clock::timer.fire_due(): grace-period teardowns │          │
 │                                                                │          │
 │ CallbackServer (axum) ─▶ EventRouter ─▶ NotificationPayload ─▶ worker     │
 │                                                                │          │
 │ registration task, one per (ip, service)  src/registration/task.rs        │
 │   Machine::handle(Input, now) -> Vec<Action>                   │          │
 │   parse NOTIFY / diff poll ─▶ EnrichedEvent ───────────────────┘          │
 │                              std::sync::mpsc::Sender<EnrichedEvent>       │
 │ tokio blocking pool: every GENA call and every poll (ureq is blocking)     │
 └────────────────────────────────────────────────────────────────────────────┘
        ▲ NOTIFY (HTTP, port 3400-3500)        │ SUBSCRIBE/RENEW/UNSUBSCRIBE, polls (port 1400)
        │                                      ▼
                         Sonos speakers on the LAN
```

**Threads.** The caller's threads take the pool lock and enqueue commands; a dropped
`WatchGuard` also syncs the pool's clock and sends a `Nudge`. The worker thread, named
`sonos-events`, runs the runtime: the callback server's serve task, the worker loop, one task
per registration, and one short-lived task per poll. Grace-period teardowns run on the worker
thread too, when its loop fires the pool's `ManualTimer`, so there is no timer thread. Tokio's
blocking pool runs every blocking SOAP call. The consumer (`sonos-state`'s event worker, a
`std::thread`) blocks on the receiver.

**Design Rationale.** Everything that touches the network lives on one runtime owned by one
thread, so the sync callers above never see a runtime, an `.await` or a runtime handle. The
command channel is the only way in, and it is unbounded, so the sync side's `send` never blocks
and can run under the pool's lock. The worker never awaits network I/O: it spawns and closes
registration tasks, routes NOTIFYs to them by SID, and fires teardowns. Each registration's
task owns its subscription, its renewals and its polling fallback, so nothing about a
registration is shared or locked, and a slow speaker holds up only its own task. The decisions
are made by a pure state machine (`src/registration/machine.rs`) that does no I/O and reads no
clock, so every transition is tested as a table. Events go out on a `std::sync::mpsc` channel
that each task sends to directly: `send` on it never blocks, so runtime tasks can call it, and
the consumer is a plain thread.

These were three crates (`callback-server`, `sonos-stream`, `sonos-event-manager`) until
0.13.0. The split put a public API at each boundary that had exactly one caller, and a second
event channel plus a forwarding task between the producers and the consumer. Merged, the
boundary APIs are crate-private, the producers send straight to the consumer's `Sender`, and
the public surface is the eight types `sonos-state` names.

After the merge, the runtime still held an `EventBroker` that wired together a registration
registry, a subscription manager with a shared renewal loop, an event detector, a per-device
firewall coordinator and a polling scheduler, each with its own lock and background task, while
`sublease` ran a timer thread of its own and the worker awaited each command's SUBSCRIBE in
turn. The state of one registration was spread over four of those structures. They are
replaced by one state machine and one task per registration, and a worker that only routes.

### 2.2 Module Structure

```
src/
├── lib.rs                  # The eight public re-exports; EventSender; test helpers
├── manager.rs              # SonosEventManager, WatchGuard, WatchRegistry, SonosTransport
├── manager_error.rs        # EventManagerError
├── worker.rs               # Worker thread and loop, Command, Clock, Config
├── error.rs                # PollingError
├── fake_speaker.rs         # #[cfg(test)] scripted speaker on 127.0.0.1:1400
├── registration/
│   ├── mod.rs              # RegistrationId
│   ├── machine.rs          # Machine, Input, Action, Timing: one registration's state
│   └── task.rs             # The task that runs a Machine and performs its Actions
├── callback/
│   ├── mod.rs
│   ├── server.rs           # CallbackServer: axum, NOTIFY extractor, address selection
│   ├── router.rs           # EventRouter, NotificationPayload, pending buffer
│   └── end_to_end_tests.rs # #[cfg(test)] real HTTP against the server
├── events/
│   ├── mod.rs
│   ├── types.rs            # EnrichedEvent, EventSource, EventData
│   └── processor.rs        # convert_api_event_data: sonos-api event -> EventData
└── polling/
    ├── mod.rs
    └── strategies.rs       # DeviceStatePoller: one sonos-api state::poll per service
```

Every module is private. The crate root re-exports exactly the types `sonos-state` uses:

| Type | Defined in |
|------|------------|
| `SonosEventManager`, `WatchGuard`, `WatchRegistry` | `manager.rs` |
| `EventManagerError` | `manager_error.rs` |
| `EnrichedEvent`, `EventData`, `EventSource` | `events/types.rs` |
| `RegistrationId` | `registration/mod.rs` |

The worker, the registration task and machine, the callback server, router, poller and
`PollingError` are `pub(crate)`. Keeping them private is what lets rustc's dead-code lint
report anything only tests reach. `sonos-state` imports sonos-api's state types (for example
`RenderingControlState`) from `sonos_api` directly; this crate does not re-export them.

### 2.3 Key Types

#### `SonosEventManager` (public, `src/manager.rs`)

```rust
pub struct SonosEventManager {
    pool: Pool<SonosTransport>,
    registry: Arc<dyn WatchRegistry>,
    clock: Arc<Clock>,                                  // the pool's timer, shared with the worker
    commands: tokio_mpsc::UnboundedSender<Command>,     // cloned into each WatchGuard
    _worker: JoinHandle<()>,                            // detached, never joined
}

impl SonosEventManager {
    pub fn new(registry: Arc<dyn WatchRegistry>) -> (Self, mpsc::Receiver<EnrichedEvent>);
    pub fn acquire_watch(&self, speaker_id: &SpeakerId, property_key: &'static str,
                         ip: IpAddr, service: Service) -> Result<WatchGuard, EventManagerError>;
}
```

- `new(registry)` is infallible. It creates the command channel, the event channel and the
  `Clock`, spawns the worker (`spawn_event_worker`, `src/worker.rs`) with `Config::default()`,
  builds the pool on the clock's `ManualTimer`, and returns the manager with the event
  receiver. The worker builds its runtime and callback server on its own thread; if either
  fails it logs at `error` and exits, its command receiver and event sender drop, every later
  `acquire_watch` that needs a subscribe returns `WorkerDisconnected`, and the receiver ends.
- `with_config(registry, config)` is the crate-private constructor tests use to pass fast
  `Timing`.
- The registry is a constructor argument, so it is in place before any watch can be acquired.
  (It used to be installed afterwards through `set_watch_registry`, which left a window in which
  `acquire_watch` skipped `register_watch`.)
- The receiver is the one consumer of events, by construction. Iterating it blocks until the
  next event and ends once every sender is gone (the worker has shut down and its registration
  tasks have ended).

The command channel has three kinds of sender: the pool's transport, the manager, and every
`WatchGuard`. It closes once all are gone (§3.5).

**Ownership**: `sonos-state` creates it inside `StateManager::start_events`, within
`OnceLock::get_or_init`, so a `StateManager` builds at most one however many first `watch()`
calls race. The `OnceLock` is its only lasting owner.

#### `SonosTransport` (crate-private, `src/manager.rs`)

The `sublease::Transport` impl, keyed `(IpAddr, Service)`:

- `subscribe` sends `Command::Subscribe`.
- `unsubscribe` sends `Command::Unsubscribe`, **then** calls
  `WatchRegistry::subscription_ended`, and reports the send's result.

Both run under the pool's lock (except the final teardown, below), so they only enqueue: an
unbounded tokio `send`, never `ureq`, `block_on` or a bounded channel. The network call happens
later, in a registration task. The worker handles commands in FIFO order, so a
`Subscribe`/`Unsubscribe` pair for one key cannot invert: an `Unsubscribe` closes the running
task, and a later `Subscribe` for the key spawns a new one while the old one finishes its
UNSUBSCRIBE.

#### `WatchRegistry` (public trait, `src/manager.rs`)

```rust
pub trait WatchRegistry: Send + Sync + 'static {
    fn register_watch(&self, speaker_id: &SpeakerId, key: &'static str, service: Service);
    fn unregister_watch(&self, speaker_id: &SpeakerId, key: &'static str);
    fn subscription_ended(&self, ip: IpAddr, service: Service);
}
```

`acquire_watch` calls `register_watch` once per guard, and each guard's `Drop` calls
`unregister_watch` for its own `(speaker_id, key)`, at once. A pair therefore stops being
watched when its last guard goes, even while another guard (another property of the same
service) keeps the `(ip, service)` subscription open, or the grace period keeps it alive.
`subscription_ended` reports the teardown itself, after every guard on the key has been
unregistered.

Implemented by `StateWatchRegistry` in `sonos-state`. It is a trait so this crate does not
depend on `sonos-state`.

**Contract**: `subscription_ended` runs inside the pool's lock, on the event
worker's thread, which fires the pool's timer. The exception is the final teardown, once the
manager and every `WatchGuard` are gone: it runs without the lock (nothing is left to race it)
on whichever thread dropped the last of them. `unregister_watch` runs, outside the lock, on
whichever thread drops a `WatchGuard`. Implementations must be short and non-blocking,
must not re-enter the manager, must never drop a `WatchGuard` (both take the pool's lock, which
is not reentrant), and must tolerate a pair they know nothing about. A panic is caught by
`sublease`, reported to the error sink and costs that one teardown; a hang blocks every later
lease and teardown, and the event worker with them.

#### `WatchGuard` (public, `src/manager.rs`)

```rust
#[must_use = "dropping the guard immediately starts the grace period"]
pub struct WatchGuard {
    lease: Option<Lease<SonosTransport>>,
    pair: (SpeakerId, &'static str),
    registry: Arc<dyn WatchRegistry>,
    clock: Arc<Clock>,
    commands: tokio_mpsc::UnboundedSender<Command>,
}
```

One hold on one `(ip, service)` subscription and one watch of its `(speaker_id, key)` pair.
`Debug` is written by hand, since the registry is not `Debug`. `Drop` calls
`WatchRegistry::unregister_watch` for the pair, syncs the clock to now, drops the lease, and
sends `Command::Nudge`. The last drop for a key arms a 50 ms teardown on the pool's timer
that a re-acquire cancels; syncing first makes the 50 ms count from the drop rather than from
whenever the worker last woke, and the nudge wakes the worker, which may be sleeping towards a
later deadline or none. The guard's command sender keeps the channel open, so the worker runs
for as long as any guard does, even after the manager is dropped, and events keep reaching the
receiver `new()` returned. `Send` (asserted at compile time), not `Clone`. `sonos-state`
re-exports it as `sonos_state::WatchGuard`, which is how `sonos-sdk` names it.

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
    pub notify_body: Option<String>,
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
- `notify_body` is the NOTIFY body the event was parsed from, `None` for a poll. The registration
  task moves `NotificationPayload::event_xml` into it after parsing, so it costs no copy.
  sonos-state reads every variable out of it for its diagnostics stream, and only for a speaker
  someone watches diagnostics on (see [sonos-state.md](./sonos-state.md) §4.7). Keeping the body
  rather than a parsed variable list is what keeps that parse off the path when nobody asked

**Construction**: `EnrichedEvent::observed_at(registration_id, speaker_ip, service,
event_source, event_data, observed_at)` is the only constructor; it leaves `notify_body`
`None`, and the registration task sets it on a NOTIFY's event. It takes the instant explicitly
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
#[non_exhaustive]
pub enum EventData {
    AVTransport(AVTransportState),
    RenderingControl(RenderingControlState),
    ZoneGroupTopology(ZoneGroupTopologyState),
    GroupManagement(GroupManagementState),
    GroupRenderingControl(GroupRenderingControlState),
    DeviceProperties(DevicePropertiesState),
    AlarmClock(AlarmClockState),
    HTControl(HTControlState),
    ContentDirectory(ContentDirectoryState),
    AudioIn(AudioInState),
    Queue(QueueState),
}
```

Each `EventData` variant carries a sonos-api *state* struct, not a raw event, so a NOTIFY
(`into_state()`) and a poll (`state::poll()`) converge on the same shape before they reach the
consumer. `PartialEq` is what a registration's poll change detection compares (§4.6).
`sonos-state` records `EventSource` per `(ip, service)` to report whether a watch is polling.

`EventData` is `#[non_exhaustive]` (since 0.15), so a variant for a new service is not a
breaking change; `sonos-state`'s `decode_event` has a wildcard arm that decodes it to nothing
and logs at `debug` until the service gets its own arm.

#### `RegistrationId` (public, `src/registration/mod.rs`)

```rust
pub struct RegistrationId(u64);
```

Identifies one registration task. The worker numbers the tasks it spawns from 1 upward for its
lifetime (`next_id`, `src/worker.rs`), so a key that is torn down and registered again gets a
new ID; zero is never issued. `RegistrationId::new` is public so `sonos-state` can build events
in tests and in `record_test_delivery`; `Display` renders `reg-{n}`.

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
    event_sender: mpsc::UnboundedSender<NotificationPayload>,   // tokio, to the worker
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

#### `Machine`, `Input`, `Action` and `Timing` (crate-private, `src/registration/machine.rs`)

```rust
pub(crate) struct Machine {
    timing: Timing,
    subscription: Subscription,   // None { retry_at } | Pending | Live { .. } | Closed (§5.1)
    failures: u32,                // consecutive failed SUBSCRIBEs or RENEWs, for the backoff
    polling: Polling,             // Off | On { next: Option<Instant>, errors }
    gena_busy: bool,              // a SUBSCRIBE, RENEW or UNSUBSCRIBE is in flight
    closing: bool,                // Close was handled
}

impl Machine {
    pub(crate) fn new(timing: Timing, now: Instant) -> Self;
    pub(crate) fn handle(&mut self, input: Input, now: Instant) -> Vec<Action>;
    pub(crate) fn next_deadline(&self) -> Option<Instant>;
    pub(crate) fn is_finished(&self) -> bool;
}
```

One registration's state, as a pure state machine. `handle` takes an input and the current
instant and returns the actions to carry out; it does no I/O and reads no clock.
`next_deadline` is the earliest instant at which a `Tick` has something to do (a SUBSCRIBE
retry, a RENEW, the first-poll or silent-report time of a SID with no NOTIFY yet, or a poll),
or `None`.

| `Input` | Meaning |
|---------|---------|
| `Start { blocked }` | The registration starts. `blocked` is the worker's hint that the device already missed a first NOTIFY (§4.3) |
| `Subscribed { sid, renew_in }` | A SUBSCRIBE returned this SID; renew after `renew_in` |
| `SubscribeFailed` | A SUBSCRIBE failed |
| `Renewed { renew_in }` | A RENEW succeeded |
| `RenewFailed { gone }` | A RENEW failed; `gone` means the speaker no longer knows the SID (412, or the subscription had expired) |
| `Unsubscribed` | An UNSUBSCRIBE finished, whatever its result |
| `Notified { sid }` | A NOTIFY arrived carrying this SID |
| `Polled` / `PollFailed` | A poll returned the service's state, or failed |
| `Tick` | The time `next_deadline` reported has come |
| `Restarted` | The device's BootSeq changed in a topology event: renew, or retry the SUBSCRIBE, now (§3.3) |
| `Close` | The last holder let go |

| `Action` | Meaning |
|----------|---------|
| `Subscribe`, `Renew(sid)`, `Unsubscribe(sid)` | Send that GENA request |
| `Bind(sid)`, `Unbind(sid)` | Start or stop routing NOTIFYs for the SID to this registration |
| `Deliver` | Deliver the NOTIFY just reported, as an event |
| `StartPolling`, `StopPolling` | Polling turns on (forget the last polled state) or off |
| `Poll` | Read the service's state |
| `DeliverPolled` | Deliver the state just polled, if it changed |
| `ReportSilent` | Tell the worker the device missed its first-NOTIFY deadline (once per SID) |

`Timing` holds the tunables; production uses `Timing::default()`:

| Field | Default | Use |
|-------|---------|-----|
| `first_poll` | 1 s | How long after a successful SUBSCRIBE the first NOTIFY may take before polling starts, first poll at once |
| `first_notify` | 15 s | How long after a successful SUBSCRIBE the first NOTIFY may take before the device is reported silent |
| `poll_interval` | 5 s | Polling interval while polls succeed |
| `poll_max` | 30 s | Longest polling interval after repeated poll failures |
| `retry_base` | 2 s | First retry delay after a failed SUBSCRIBE or RENEW |
| `retry_max` | 150 s | Longest retry delay |

`retry_backoff(n)` is `retry_base * 2^(n-1)`, capped at `retry_max` (2, 4, 8 … 150 s).
`poll_delay(errors)` is `poll_interval * 2^errors`, capped at `poll_max` and never below
`poll_interval` (5, 10, 20, then 30 s).

**Invariants**:
- Until `Close`, the registration is always subscribing (`Pending`), subscribed (`Live`) or
  polling. `is_covered` (test-only) states it, and `never_held_with_nothing` checks it (§8.2)
- At most one GENA request is in flight (`gena_busy`), so a RENEW can never race the
  UNSUBSCRIBE of the same SID, and a SUBSCRIBE retry never overlaps a RENEW
- After `Close` nothing new starts. A SUBSCRIBE that lands afterwards is UNSUBSCRIBEd at once
  and never bound. The machine is finished once no GENA request and no poll is in flight

**Ownership**: one per registration task, never shared, so it has no lock.

#### Registration task (crate-private, `src/registration/task.rs`)

```rust
pub(crate) async fn run(key: (IpAddr, Service), id: RegistrationId, blocked: bool,
                        env: Env, inbox: mpsc::UnboundedReceiver<ToTask>);

pub(crate) enum ToTask { Notify(NotificationPayload), Close }
pub(crate) enum FromTask {
    Bind { key: Key, sid: String },
    Unbind { sid: String },
    Silent { ip: IpAddr },
    Finished { key: Key, id: RegistrationId },
}
```

One Tokio task per `(ip, service)`, spawned by the worker. It owns the `Machine`, the live
`Arc<ManagedSubscription>`, the last polled `EventData`, a sonos-api `EventProcessor`, and at
most one GENA request handle and one poll handle. Its loop performs the pending actions, ends
if the machine is finished, and otherwise waits on whichever comes first: a message in its
inbox (not read once closing; a closed inbox counts as `Close`), the GENA result, the poll
result, or `next_deadline` (a `Tick`). It feeds the result to `Machine::handle` with
`Instant::now()` and goes round again. On exit it sends `FromTask::Finished`.

`Env` is what every task gets from the worker, cloned: the `SonosClient`, the callback URL,
the shared `DeviceStatePoller`, the consumer's `EventSender`, a sender to the worker, and the
`Timing`.

| `Action` | What the task does |
|----------|--------------------|
| `Subscribe` | `SonosClient::subscribe(ip, service, callback_url)` on `spawn_blocking` |
| `Renew` | `ManagedSubscription::renew()` on `spawn_blocking`, also reporting whether `expires_at()` has passed |
| `Unsubscribe` | Takes the subscription and calls `unsubscribe()` on `spawn_blocking`; always reports `Unsubscribed`, since the machine waits for it |
| `Bind` / `Unbind` | `FromTask::Bind` / `FromTask::Unbind` to the worker |
| `Deliver` | Parses the pending NOTIFY and sends the event (§3.2) |
| `StartPolling` / `StopPolling` | Forgets the last polled state / logs |
| `Poll` | Spawns a task that stamps `Instant::now()` and awaits `DeviceStatePoller::poll` |
| `DeliverPolled` | Send the poll result `Task::polled` held back, if the state changed since the last one sent |
| `ReportSilent` | `FromTask::Silent { ip }` to the worker |

A GENA request that panics counts as a failed one (`gena_panicked`), and a poll task that
panics as `PollFailed`, so the machine never waits on either forever.

#### Worker, `Command`, `Clock` and `Config` (crate-private, `src/worker.rs`)

```rust
pub(crate) enum Command {
    Subscribe { ip: IpAddr, service: Service },     // first lease on the key
    Unsubscribe { ip: IpAddr, service: Service },   // last lease released, grace over
    Nudge,                                          // a lease was released
}

pub(crate) struct Clock { pub(crate) timer: ManualTimer, synced: Mutex<Instant> }

pub(crate) struct Config {
    pub(crate) callback_port_range: (u16, u16),     // (3400, 3500)
    pub(crate) timing: Timing,                      // Timing::default()
}
```

`spawn_event_worker` starts a thread named `sonos-events` (`WORKER_THREAD`) that builds a
current-thread runtime and runs the worker loop on it. Failing to spawn the thread panics, as
`std::thread::spawn` does. The loop owns, with no lock:

- the `CallbackServer` and its `EventRouter`;
- `registrations: HashMap<(IpAddr, Service), Running>`, each holding the task's inbox and ID;
- `sids: HashMap<String, (IpAddr, Service)>`, the SIDs tasks have bound;
- `silent: HashSet<IpAddr>`, devices that missed a first-NOTIFY deadline (§4.3);
- a `JoinSet` of the registration tasks, and the next `RegistrationId`.

`Clock` is the lease pool's clock. The pool runs on a `sublease::ManualTimer` (0.2.1), which
moves only when told to. `Clock::sync` advances it by the real time since the last sync
(`advance_silently`, which runs nothing). The worker syncs at the top of every loop pass, reads
`next_due()`, sleeps until then, syncs again and calls `fire_due()`, which runs the due
teardowns on the worker thread.

**Invariant**: the worker never awaits network I/O. It awaits only its channels, the timer
sleep, task joins and, in `Bind`/`Unbind`, the router's lock.

**Shutdown** (§3.6): when the command channel closes it sends `Close` to every registration,
waits up to `SHUTDOWN_PATIENCE` (2 s) for their UNSUBSCRIBEs, then drops the callback server.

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
  3. Ok(WatchGuard { lease, clock, commands })
        │
        ▼  (worker thread)
worker loop                                             src/worker.rs
  Command::Subscribe -> key already running? debug "already registered", nothing more
                        warn_if_speaker_unreachable(ip)            (§4.4)
                        blocked = silent.contains(ip)              (§4.3)
                        spawn task::run(key, id, blocked, env, inbox)
        │
        ▼  (registration task)
task::run                                               src/registration/task.rs
  Machine::handle(Start { blocked }) -> [Subscribe] (+ StartPolling, first poll now, if blocked)
  SUBSCRIBE on spawn_blocking
    Ok  -> Subscribed { sid, renew_in } -> Bind(sid) -> FromTask::Bind
             worker: sids[sid] = key, then EventRouter::register(sid)
           renewal due after renew_in; no NOTIFY by 1 s: poll now; by 15 s: ReportSilent
    Err -> SubscribeFailed -> StartPolling (first poll in 5 s); SUBSCRIBE retried after
           retry_backoff (§3.4)
```

**The order of 1 and 2 is the one load-bearing rule of the facade.** A teardown unregisters the
whole service under the pool's lock, and `lease` takes that lock, so registering after the lease
means a registration can never land in between and be wiped by a teardown already in flight.
Registering first would leave a live guard and a live subscription whose pair is unwatched
(`test_expiry_racing_reacquire_keeps_the_watch_registered`). Leasing first also means a failed
`Subscribe` rolls back completely: nothing is held or registered
(`test_acquire_with_worker_gone_registers_nothing`).

**There is no failed registration.** Once the worker has the `Subscribe`, a task exists for
the key until it is closed, and that task is always subscribing, subscribed or polling. A
SUBSCRIBE that fails polls and is retried (§3.4).

**The SID is mapped before the router learns it.** On `Bind` the worker inserts the SID into
`sids` and only then calls `EventRouter::register`, which replays any NOTIFY the router
buffered for that SID. The speaker sends its initial NOTIFY as soon as the subscription exists,
often before the SUBSCRIBE response has been handled; the router's buffer holds it (§10.5), and
the replay finds the SID already mapped.

**The worker's requests skip sonos-api's unreachable memo.** `Env::client` and the
`DeviceStatePoller` are `SonosClient::new().always_attempting()` clients: a speaker in the memo
is still asked, and the outcome still updates the memo every other client reads. Registration
retries are already paced (SUBSCRIBE backoff up to 150 s, polls up to 30 s), and with the memo
in the way the first SUBSCRIBE or poll after a speaker came back failed at once, and its failure
grew the backoff. A `ManagedSubscription` keeps the client that created it, so RENEWs and
UNSUBSCRIBEs skip the check too.

**GENA calls never run on the worker's loop.** `SonosClient` is blocking `ureq`, so every
SUBSCRIBE, RENEW and UNSUBSCRIBE runs on `tokio::task::spawn_blocking` from its registration
task, as polls do. The worker only spawns the task and moves on. A request to an unreachable
speaker therefore holds one blocking-pool thread and its own registration, nothing else; the
worker used to await each SUBSCRIBE in turn, so one dead speaker delayed every later command.
`test_stalled_subscribe_does_not_hold_up_another_service` (`src/manager.rs`) stalls the
AVTransport SUBSCRIBE on the fake speaker and asserts that RenderingControl on the same speaker
still subscribes, the callback server answers its NOTIFY, and the event arrives within 3 s.

**One callback URL.** The worker builds `Env::callback_url` from `CallbackServer::base_url()`
verbatim, and every task's SUBSCRIBE carries it. The broker once ran a second route-to-8.8.8.8
probe and rebuilt `http://{ip}:{port}` by hand; two derivations can drift, and a wrong one hands
speakers an address they cannot reach. That failure is silent (events never arrive) and
misattributed (it looks like a missing first NOTIFY).

### 3.2 Primary Flow: a NOTIFY becomes an event

```
Sonos speaker ── NOTIFY ──▶ axum, Router::new().fallback(handle_notify)    src/callback/server.rs
                              NotifyRequest extractor: method, size, headers, body
                              handle_notify: lossy UTF-8 decode, trace preview
                          ──▶ EventRouter::route_event                     src/callback/router.rs
                              registered SID -> NotificationPayload on the tokio channel
                              unknown SID    -> pending buffer (replayed by register())
                          ──▶ worker: route_notify                         src/worker.rs
                              sids[SID] -> key; clear the device's silent mark
                              ToTask::Notify to the key's task
                          ──▶ registration task                            src/registration/task.rs
                              Machine: Notified { sid } -> Deliver if sid is the live SID
                                                           (+ StopPolling if polling)
                              sonos-api EventProcessor::process_upnp_event
                              convert_api_event_data (downcast + into_state)  src/events/processor.rs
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
7. **Route to the registration.** The worker looks the SID up in `sids`. A SID no task has
   bound is dropped at `debug` ("NOTIFY for an unbound SID dropped"). Otherwise the worker
   clears the device's silent mark (§4.3) and forwards the payload to the task for the key.
   Between a `Close` and the task's `Unbind` the key is no longer in `registrations`, so a
   NOTIFY in that window is dropped.
8. **Process.** The task hands its machine `Notified { sid }`. Only a NOTIFY on the live SID
   produces `Deliver`; one for any other SID (the old SID after a resubscribe, say) is ignored.
   The first NOTIFY on a SID marks it heard, which is what keeps the registration off polling
   however long the speaker is then idle, and stops polling if it was on. `Deliver` parses the
   body with sonos-api's `EventProcessor`, converts it with `convert_api_event_data` (one
   `downcast` per `Service`, then `into_state()`), stamps the event with `received_at`, and
   sends it. A parse failure is logged at `warn` ("unparsable NOTIFY dropped") and the event
   dropped; a closed receiver is ignored. `Service` is `#[non_exhaustive]`, so
   `convert_api_event_data` ends in a wildcard arm: a service with no `EventData` variant yet
   fails there and its NOTIFYs take that same path.

### 3.3 Secondary Flow: renewal and resubscribe

**Renewal is scheduled from each subscription's grant.** After every SUBSCRIBE and RENEW the
task reads `ManagedSubscription::renewal_due_in()` from sonos-api, which is due once half the
granted timeout has passed, and hands it to the machine
as `renew_in`. Each registration keeps its own `renew_at` and renews on a `Tick`; there is no
shared renewal loop and so no floor or ceiling on its sleep. A short grant is renewed at half
its length (`a_short_grant_renews_at_half_its_length`).

**The grant is 300 s** (`task::GRANT_SECONDS`, passed to `subscribe_with_timeout`; sonos-api's
own default stays 1800 s). Sonos grants exactly what is asked, from 1 s to a day, and answers in
2.5–30 ms, so a RENEW every 150 s per registration costs about 0.2 requests a second for eight
speakers on four services. Short, because the RENEW is what finds a rebooted speaker (below and
§3.4): at 300 s it comes within 150 s, against 900 s at 1800 s
(`subscribes_with_a_short_grant`). Never ask for `Second-infinite`: Sonos answers `Second-0` and
the SID is dead at once (412 on RENEW and UNSUBSCRIBE).

**A restarted speaker is renewed at once.** Every topology event, NOTIFY or poll, lists each
member's BootSeq with its device-description `location`. The task reports `(ip, BootSeq)` pairs
to the worker (`FromTask::BootSeqs`, `a_topology_event_reports_boot_seqs`), which keeps each
device's last value. When one changes (a first sighting is not a change), the worker sends
`ToTask::Restarted` to every registration on that device and no other
(`a_boot_seq_change_restarts_that_devices_registrations`). The machine's `Input::Restarted` moves
`renew_at` to now on a live SID, or `retry_at` to now while backing off before a SUBSCRIBE; a
SUBSCRIBE already in flight, a RENEW already out, or a closing registration is left alone. A
speaker that really rebooted answers that RENEW 412 and is resubscribed as below
(`a_restart_renews_now`); one whose BootSeq rose without forgetting the SID (BootSeq also
counts network rejoins) renews successfully and keeps it
(`a_restart_that_kept_the_sid_renews_and_carries_on`). Only `ZoneGroupMember`s are reported:
`<Satellite>` BootSeqs are not parsed, which costs nothing, since no registration is ever opened
on a satellite (they refuse RenderingControl SUBSCRIBE with 503, serve no AVTransport, and have
no `Speaker` handle in sonos-sdk). This only helps while some topology
subscription is live, which today means something watches `GroupMembership` (the sonos-cli
speakers screen does); otherwise the 300 s grant is the bound.

**Renewals are independent.** Each registration sends its own RENEW from its own task, so N
unreachable speakers cost N blocking-pool threads waiting in parallel, not N timeouts in turn.
Within one registration only one GENA request is in flight at a time.

**Failed renewals back off.** A RENEW that fails for any reason but a forgotten SID
(`RenewFailed { gone: false }`) reschedules the RENEW `retry_backoff(failures)` later: 2 s,
doubling, capped at 150 s. It does not poll: the subscription may well still be live
(`a_failed_renewal_backs_off_without_polling`, in both the machine and the task tests). A
successful RENEW or SUBSCRIBE resets the failure count.

**A dead SID is replaced at once.** A speaker that has forgotten a SID (it rebooted, or the
host slept past the grant) answers every RENEW with `412 Precondition Failed`, so retrying can
never succeed. The task reports `gone` when the RENEW fails with `ApiError::HttpStatus(412)`,
or when the subscription's `expires_at()` has passed. Both are checked on the blocking pool,
next to the call, before the error is flattened to text for the machine. On `gone`:

- the task logs at `warn` ("subscription lost; resubscribing") and sends a best-effort
  UNSUBSCRIBE for the old subscription on the blocking pool. It is not tracked as the GENA
  request; doing it also marks the old `ManagedSubscription` inactive, so dropping it later
  sends nothing;
- the machine emits `Unbind(old_sid)` and `Subscribe`, and the subscription becomes `Pending`;
- the new SID is bound on `Subscribed` and re-arms the first-poll and silent-report times,
  because a working old SID says nothing about the new one
  (`resubscribing_rearms_the_first_notify_check`);
- polling starts only if that SUBSCRIBE fails (`a_failed_resubscribe_polls`), and the
  SUBSCRIBE is then retried with backoff like any failed one.

`a_forgotten_sid_is_resubscribed` drives this against the fake speaker: a 412 to the RENEW, a
second SUBSCRIBE, the new SID bound in place of the old, and no polling. It also counts the
requests for the old SID (one SUBSCRIBE, one RENEW), so it fails if only the 2 s grant's expiry,
rather than the 412, triggered the resubscribe.

### 3.4 Secondary Flow: polling fallback (start and stop)

```
 Start { blocked: true }  (the worker's silent hint) ──┐  first poll at once
 SUBSCRIBE failed (first, retry or resubscribe) ───────┼─▶ Action::StartPolling  first poll in 5 s
 no NOTIFY on the live SID 1 s after its SUBSCRIBE ────┘  first poll at once
 still none 15 s after its SUBSCRIBE ─▶ Action::ReportSilent (once; polling carries on)
                                                        │
                                                        ▼
            Tick at the next poll ─▶ Action::Poll ─▶ DeviceStatePoller::poll (spawn_blocking)
                                                        │  state differs from the last poll?
                                                        ▼
                                         EnrichedEvent { PollingDetection } ─▶ EventSender
 NOTIFY on the live SID ─▶ Notified ─▶ Deliver + StopPolling
```

**The rule: poll only on hard evidence that events cannot be delivered.** A Sonos speaker sends a
NOTIFY only when state changes, so a healthy idle speaker is silent for as long as nothing
happens. An earlier detector switched a registration to polling after 30 s without a NOTIFY; in
a live run against six speakers every one of them polled every 5 s from about 40 s after
startup (some 72 extra SOAP calls a minute) and flapped back to events on each change. The
machine tracks, per SID, whether its first NOTIFY has arrived (`Heard`):

| State | Set by | Polling |
|-------|--------|---------|
| `Live`, `Heard::Waiting { poll_at, report_at, reported }` | `Subscribed` (every new SID) | At `poll_at` (1 s after the SUBSCRIBE returned), if not already polling: `StartPolling`, first poll at once. At `report_at` (15 s), once: `ReportSilent`, and polling goes on |
| `Live`, `Heard::Yes` | `Notified` on the live SID | Never for silence (`idle_after_the_first_notify_never_polls`) |
| `None { retry_at }` | `SubscribeFailed` | On, first poll in 5 s; the SUBSCRIBE is retried at `retry_at` |
| `Pending` | `Start`, a retry, or a `gone` RENEW | Unchanged |

UPnP sends an initial NOTIFY with the full state right after every SUBSCRIBE; in the live run
each arrived within about 100 ms. One that has not come within 1 s may yet come, but the
consumer is waiting for a first state, so the registration polls for it at once and every 5 s
after, and the subscription is kept: renewals go on, and its first NOTIFY, however late, stops
polling. A SID with none after 15 s cannot deliver events: a firewall, or a callback URL the
speaker cannot reach. Then the device is reported silent, once, so the worker's next
registration for it polls from the start (§4.3).

Before, polling began only at 15 s and its first poll went out 5 s later, so a speaker behind a
firewall showed no state for 20 s after a watch began, and one whose NOTIFY was late but came
showed none until it did. The cost of the change is the polls a late-but-working speaker gets
between 1 s and its NOTIFY: one SOAP request per 5 s for a few seconds. A NOTIFY on time, which
is nearly every one, still costs no poll (`first_state_within_a_second_whenever_the_notify_comes`
runs a NOTIFY at 0.3, 3 and 21 s and none at all).

The cost: a speaker that silently stops delivering after its first NOTIFY is not noticed until
something else reveals it. For a reboot that is a BootSeq change in a topology event, when one is
subscribed, or else the next RENEW, due at half the 300 s grant: it is answered 412, and the
resubscribe re-arms the check (§3.3). GENA `SEQ` cannot help here: a rebooted speaker sends
nothing on the SID it forgot, so there is no gap to see. A dead callback
server is never noticed (§14.1). Polling every idle speaker to cover those cases is what this
rule removed.

**Entering polling.** `start_polling` does nothing if polling is already on, so the three
triggers never stack. Where the first poll goes out depends on the trigger: at once for a
missing first NOTIFY and for the silent hint, since in both the consumer has no state yet and
the speaker answers polls; one `poll_interval` (5 s) after a failed SUBSCRIBE, which usually
means the speaker cannot be reached, so a poll at once would fail too.
`StartPolling` makes the task forget the last polled state, so the first poll of each run is
delivered even if it matches what an earlier run last saw.

**A failed SUBSCRIBE is retried until it succeeds (L7).** `SubscribeFailed` turns polling on
and schedules the next SUBSCRIBE `retry_backoff(failures)` later: 2, 4, 8 … 150 s, for as long
as the registration lives. A SUBSCRIBE that then succeeds leaves polling on until its first
NOTIFY proves events work. A speaker that was unreachable when first watched therefore moves
back to events once it answers (`a_failed_subscribe_polls_and_is_retried_until_events_flow`,
`a_refused_subscribe_polls_then_retries_into_events`). Before, a failed first SUBSCRIBE polled
for the life of the registration with no way back to events.

**Leaving polling.** Only a NOTIFY on the live SID stops polling (`a_notify_stops_polling`);
one on another SID does not (`a_notify_on_another_sid_is_ignored`). A poll result that
lands after polling stopped is dropped: the task holds each result until the machine answers
`Polled` with `DeliverPolled`, which it does only while polling is on
(`a_poll_that_lands_after_events_resume_is_dropped`).

**A speaker that answers polls again is resubscribed at once.** With no subscription
(`None { retry_at }`), a successful poll after one or more failed ones means the speaker is
back, and the backoff before the next SUBSCRIBE may have grown to 150 s while it was gone. The
machine sends the SUBSCRIBE now and resets `failures`, so a SUBSCRIBE that fails again retries
2 s later (`recovered_polls_resubscribe_at_once`). A poll that succeeds with no failure before
it changes nothing: those SUBSCRIBEs fail for a reason other than reachability, and the backoff
stands.

**Polling never gives up (L2).** A failed poll (`debug`, "poll failed; backing off") schedules
the next one `poll_delay(errors)` later: 10, 20, then 30 s. A successful poll resets it to 5 s.
There is no cap on how many registrations poll at once: each polls from its own task.

### 3.5 Secondary Flow: release, close and teardown

**Release.** `WatchGuard::drop` syncs the clock, drops the lease and sends `Nudge`. On the last
lease for a key `sublease` schedules a teardown 50 ms out on the `ManualTimer`. The nudge wakes
the worker, which reads `next_due()`, sleeps until then, syncs the clock and calls `fire_due()`.
On the worker thread, under the pool's lock, `SonosTransport::unsubscribe` enqueues
`Command::Unsubscribe` and clears the watched set for the service. A lease taken within the
50 ms cancels the teardown. `test_grace_teardown_runs_on_the_worker_thread` asserts the
registry's unregister runs on the `sonos-events` thread and not before the grace period.

**Close.** On `Command::Unsubscribe` the worker removes the key from `registrations` and sends
the task `ToTask::Close`. The machine:

1. emits `StopPolling` if polling, and schedules no further poll;
2. if no GENA request is in flight, emits `Unbind` and `Unsubscribe` for the live SID, if any;
3. otherwise waits for the request: a SUBSCRIBE that lands is UNSUBSCRIBEd at once and never
   bound; a RENEW, or a SUBSCRIBE that failed, triggers step 2 when it returns
   (`close_during_subscribe_unsubscribes_what_lands`, `close_during_renewal_waits_for_it`,
   `close_waits_out_a_stalled_subscribe`);
4. waits for a poll in flight and drops its result
   (`close_waits_for_a_poll_in_flight_and_drops_it`).

The task stops reading its inbox once closing, so later NOTIFYs are dropped. It ends once
nothing is in flight and sends `Finished`. A failed UNSUBSCRIBE is logged at `debug` and
forgotten: the speaker drops the subscription when it expires. A new `Subscribe` for the same
key while the old task is still closing spawns a new task with a new `RegistrationId`; the two
do not share anything. `test_closed_registration_falls_silent` asserts that a closed
registration sends no more SUBSCRIBE retries or polls.

**Dropping the manager.** There is no `Drop` impl and no shutdown command. The command channel
closes when its last sender goes: the manager's, every guard's, and the pool transport's, which
is freed with the pool's state once the manager and every guard are gone. Freeing it first
tears down every key still in its grace period, enqueuing an `Unsubscribe` and calling the
registry for each, on whichever thread dropped last, and only then drops the sender. The worker
receives buffered commands before it sees the channel close, so those teardowns close their
registrations (`test_drop_tears_down_keys_in_grace`).

If the consumer drops its receiver first, the tasks' sends fail and are ignored. Registrations
keep running until they are closed.

### 3.6 Secondary Flow: worker shutdown

When the command channel closes the worker loop ends, and the worker:

1. sends `Close` to every registration still in `registrations`;
2. for up to `SHUTDOWN_PATIENCE` (2 s), keeps handling task messages and joining tasks. The
   UNSUBSCRIBEs go out concurrently from the tasks, so two slow ones take the time of one
   (`test_drop_unsubscribes_and_exits`, with the fake speaker's `slow_unsubscribe`);
3. abandons any task still running, with a `warn` ("registrations still unsubscribing at
   shutdown; abandoned");
4. drops the callback server: the listener closes at once and in-flight requests finish;
5. logs "event worker shut down" and returns. The runtime is dropped with the thread, and with
   it the last `EventSender`, so the consumer's receiver ends once the queued events are read.

The worker thread is detached, not joined, so a process that exits right after dropping the
last guard can lose the UNSUBSCRIBEs; the speaker then drops each subscription when its timeout
expires.

### 3.7 Error Flow

```
[worker gone]           ──▶ Transport::subscribe Err        ──▶ EventManagerError::WorkerDisconnected ──▶ acquire_watch caller
[teardown send fails]   ──▶ sublease on_error               ──▶ debug "teardown not sent"
[registry panics]       ──▶ sublease on_error (no error)    ──▶ error "teardown panicked"
[runtime/server init]   ──▶ worker logs error, exits        ──▶ later acquires: WorkerDisconnected; receiver ends
[SUBSCRIBE fails]       ──▶ Input::SubscribeFailed          ──▶ poll, and retry the SUBSCRIBE (2 s to 150 s)
[RENEW fails, 412/exp.] ──▶ Input::RenewFailed{gone: true}  ──▶ resubscribe at once
[RENEW fails, other]    ──▶ Input::RenewFailed{gone: false} ──▶ retry the RENEW (2 s to 150 s), no polling
[GENA task panics]      ──▶ counted as that request failing ──▶ as above
[UNSUBSCRIBE fails]     ──▶ debug                           ──▶ forgotten; expires on the speaker
[NOTIFY malformed]      ──▶ NotifyRejection                 ──▶ 404/400/411/413 ──▶ speaker
[NOTIFY, unbound SID]   ──▶ worker drops it                 ──▶ debug
[XML parse]             ──▶ warn "unparsable NOTIFY dropped" ──▶ continues
[poll fails]            ──▶ PollingError ──▶ Input::PollFailed ──▶ backoff ≤ 30 s, retried forever
```

**Error handling philosophy**: only `acquire_watch` can fail back to a caller, and only when the
worker is gone. Everything after the command is enqueued is logged and recovered from in the
background, because the caller is a sync UI that cannot do anything better with a network error
than the fallback already does.

Nothing in a registration gives up. SUBSCRIBE, RENEW and poll each retry with a capped backoff
until the registration is closed. The previous design stopped in three places: a polling task
once quit after five failures in a row, a failed first SUBSCRIBE polled with no way back to
events, and a polling start refused by the 50-task cap left the registration with no source.
Each left a registration silent or stuck until the process restarted.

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
contained. What this crate adds is the mapping onto commands, the ordering rule in §3.1, and the clock:
the pool runs on a `sublease::ManualTimer` that the worker advances and fires from its loop
(§3.5), so grace-period teardowns run on the worker thread.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| `sublease` pool | Hand-rolled refcount map, cancellation tokens and timer | The races (cancel vs. expiry, churn, exactly one winner) are tested once, in the crate that owns them |
| Timer driven by the worker's loop (`ManualTimer`) | `sublease`'s own timer thread | One thread fewer. The worker never awaits network I/O, so it is free to fire a teardown on time |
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

### 4.3 Feature: First-NOTIFY deadline and the silent-device hint

#### What

A subscription with no NOTIFY 1 s after its SUBSCRIBE returned polls for its first state, first
poll at once, keeping the subscription. One with none after 15 s is reported silent. The worker
remembers a silent device, so its next registration polls from the start, first poll at once,
while it subscribes.

#### Why

UPnP sends an initial full-state NOTIFY right after every SUBSCRIBE, so a SID with none after
15 s cannot deliver events: a firewall, or a callback URL the speaker cannot reach. Waiting
for silence after that point would poll every idle speaker (§3.4). The consumer, though, is
waiting for a first state from the moment it watches, and the 15 s were all spent showing
nothing; polling from 1 s gives it one then. Remembering the device saves its later
registrations, for other services, even that second.

#### How

1. `Subscribed` sets `Heard::Waiting { poll_at: now + first_poll, report_at: now +
   first_notify, reported: false }` for the new SID (`src/registration/machine.rs`).
2. A NOTIFY on that SID sets `Heard::Yes`, and stops polling if it was on.
3. A `Tick` at `poll_at` with polling off emits `StartPolling` and, in the same tick, `Poll`.
   A `Tick` at `report_at` emits `ReportSilent` and sets `reported`, so it goes out once per
   SID, whether or not polling was already on for another reason
   (`no_first_notify_polls_and_reports_the_device`).
4. The task sends `FromTask::Silent { ip }`, and the worker adds the IP to `silent`
   (`src/worker.rs`).
5. A later `Command::Subscribe` for that IP, for any service, starts its task with
   `Start { blocked: true }`: it subscribes and polls at once, first poll at once
   (`start_on_a_blocked_device_polls_at_once`). Its own first NOTIFY stops the polling.
6. `route_notify` removes the IP from `silent` for every NOTIFY it routes from the device,
   and calls `SonosClient::mark_reachable` for it: the NOTIFY proves the speaker is up, so a
   connect failure sonos-api's memo recorded earlier no longer fails requests to it at once
   (`a_notify_clears_the_silent_hint`). A NOTIFY on an unknown SID does neither.

This replaces the per-device `FirewallDetectionCoordinator` (an
`Unknown`/`Accessible`/`Blocked` cache with its own monitor task and a 100-device cap) and the
`EventDetector`'s per-registration check task. The deadline is one field of the machine,
reached through `next_deadline` like any other; the hint is one set on the worker.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Deadline per SID, in the machine | A monitor task scanning every registration | No task and no lock; the deadline is one more `next_deadline` |
| Silent hint cleared by any NOTIFY from the device | A verdict cached for the process lifetime | A device that starts delivering is believed at once |
| Keep the subscription while polling | Drop it | Its first NOTIFY, if late, returns the registration to events |
| Poll for the first state at 1 s | Poll only once the device is judged silent | The initial NOTIFY normally takes ~100 ms, so 1 s rarely costs a poll; waiting cost every firewalled watch 20 s with no state |
| Report silent at 15 s | 5 s | The silent mark makes every later registration on the device poll; 15 s leaves margin for a slow device before marking it |
| Event-based detection | Active probing of the callback port | Uses the UPnP flow that has to happen anyway |
| Per-device hint | Global status | Networks can be asymmetric |
| No cap on the silent set | A fixed cap with eviction | One entry per device the consumer watched that missed a deadline; a household has at most 32 players |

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
misattributed: the speaker accepts the SUBSCRIBE, has nowhere to deliver, and the registration
reads the silence as a missing first NOTIFY and polls.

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

`warn_if_speaker_unreachable` (`src/worker.rs`) runs for every registration the worker spawns
and warns when `local_ip_for_speaker` finds no interface on the speaker's subnet: such a speaker
cannot reach `base_url` and will fall back to polling. It warns at most once per speaker per
process (a static set), because a device's registrations are torn down and re-made as watches
come and go; repeats log nothing. IPv6 speakers are skipped.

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

The worker puts the consumer's `std::sync::mpsc::Sender<EnrichedEvent>` (`crate::EventSender`)
in the `Env` every registration task gets. A task sends NOTIFY events and polled events alike
straight to it, with `EventSource::UPnPNotification { subscription_id }` or
`EventSource::PollingDetection { poll_interval }`.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Tasks send to the consumer's std `Sender` | A tokio channel drained into a std channel by a forwarding task | Two channels and a task for one hop existed only because the producers and the facade were separate crates. std `send` never blocks, so runtime tasks can call it |
| Unbounded channel | Bounded with backpressure | Events must not be dropped, and a bounded `send` could block a runtime task |
| Source attribution | Hide the source | `sonos-state` reports `WatchMode::Polling` from it, and debugging needs it |
| One consumer | Multi-consumer fan-out | `sonos-state` fans out to its own subscribers ([sonos-state.md](sonos-state.md) §4.1b) |

### 4.6 Feature: Per-service polling

#### What

A poll reads the service's state through the same sonos-api state type a NOTIFY produces, so
polled and evented updates are interchangeable downstream.

#### How

`DeviceStatePoller` (`src/polling/strategies.rs`) is a crate-private enum, one shared by every
task through `Env`:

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
`PollingError::TaskFailed`; an `ApiError` becomes `PollingError::Network`. `Service` is
`#[non_exhaustive]`, so the `match` ends in a wildcard arm that returns
`PollingError::Unsupported(service)` without any request: a new service polls nothing, and the
task logs the failure at `debug` and backs off, until it gets its own arm.

`GroupManagement` is action-only, with no Get operations, so it returns a constant all-`None`
`GroupManagementState` without touching the network: the first poll of a run emits one event
and no change is detected after it. `sonos-state` ignores GroupManagement events.

`DeviceProperties` polls with `GetZoneAttributes`, which fills the zone name, icon and
configuration, plus `GetLEDState` and `GetButtonLockState` (optional: `None` when they fail).
Those two are not evented, so only a poll carries them. No action returns the other variables
(bonding, battery text, microphone, settings counters), so they poll as `None` and change only
through NOTIFYs.

`AlarmClock` polls with one `ListAlarms` request and keeps only its `CurrentAlarmListVersion`,
the evented `AlarmListVersion`. sonos-state fetches the list itself when that version moves.

`HTControl` polls with one `GetIRRepeaterState` request. No action returns `TOSLinkConnected`,
so it polls as `None`. Only home-theater speakers serve HTControl; on any other speaker both
SUBSCRIBE (503) and the poll (HTTP 500) fail and keep retrying, which is why sonos-sdk gives
such a speaker no HTControl handle to watch.

`ContentDirectory` polls with three requests: `GetSystemUpdateID`, and a one-object `Browse`
of `FV:2` and of `SQ:` whose `UpdateID`s it reports as `ContainerUpdateIDs`
`FV:2,<n>,SQ:,<m>`, the form a NOTIFY uses. No action returns `FavoritesUpdateID` or
`SavedQueuesUpdateID`, so they poll as `None`. Each number is the speaker's own version of
the container, not the household counter (speakers in one household answered 3 and 4 for
`FV:2` with `FavoritesUpdateID` at 4, and 2 and 3 for `SQ:`), but it moves on every edit of
that list, so sonos-state falls back to it and a watched favorites or playlists list keeps
refreshing under polling.

`AudioIn` polls with one `GetLineInLevel` request. No action returns `LineInConnected`, so it
polls as `None`. Only speakers with a line-in jack serve AudioIn; the others fail the same way
as for HTControl, and sonos-sdk gives them no AudioIn handle.
`Queue` polls with one request, a one-object ContentDirectory `Browse` of `Q:0`: its `UpdateID`
is the same queue version a Queue NOTIFY carries in `QueueID` 0's `UpdateID`, so a watched
queue is read again when it moves whether events or polls deliver it. Satellites serve neither
service, but Queue is per-coordinator and a satellite is never one.

One `match` rather than a trait object per service because the service set is the
`Service` enum. It is `#[non_exhaustive]`, so a missing arm is not a compile error: it falls
into the wildcard above.

**Change detection is `PartialEq` on `EventData`.** The task keeps the last polled state
(`Task::last_polled`, cleared at each `StartPolling`) and sends an event only when the new one
differs. Comparing serialized JSON made a `RenderingControlState` with several
`other_channels` look changed on every poll, because a `HashMap` serializes in arbitrary order.

**Observation stamping.** The `Poll` action's task captures `Instant::now()` immediately before
awaiting `DeviceStatePoller::poll` and passes it to `EnrichedEvent::observed_at`, so the event
is ordered by when the device was *read*. Stamping on return made a poll look one round trip
newer than the state it described, which against a slow speaker is seconds: enough to wrongly
supersede a fresher NOTIFY or local write (`polled_events_are_stamped_before_their_request`).

### 4.7 Feature: Fixed polling interval

#### What

A polling registration polls every `poll_interval` (5 s) for as long as polling is on. After a
failed poll it backs off as in §3.4. `EventSource::PollingDetection { poll_interval }` always
carries the configured interval.

#### Why

An adaptive interval needs real per-registration change tracking for a path that exists only
while events are not arriving. An earlier adaptive scheme only ever sped up: it recomputed the
interval only when a poll saw a change, always passing "now" as the last-change time, so every
change halved the interval toward a 2 s floor and the "back off when idle" branch never ran.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Fixed interval | Adaptive with real last-change tracking | Simpler and predictable for a fallback |
| `poll_max` caps the error backoff | Uncapped exponential backoff | Recovery is noticed within 30 s once a speaker answers |
| Retry failed polls forever | Give up after N failures | A poller that gave up left its registration with no event source until restart |

---

## 5. Data Model

### 5.1 Core Data Structures

#### Machine state (private, `src/registration/machine.rs`)

```rust
enum Subscription {
    None { retry_at: Instant },   // no subscription; a SUBSCRIBE is due at retry_at
    Pending,                      // a SUBSCRIBE is in flight
    Closed,                       // torn down after Close; never subscribes again
    Live {
        sid: String,
        renew_at: Instant,
        renewing: bool,           // a RENEW is in flight
        heard: Heard,
    },
}

enum Heard {
    Waiting { deadline: Instant }, // no NOTIFY yet on this SID; poll from deadline
    Yes,                           // a NOTIFY has arrived on this SID
}

enum Polling {
    Off,
    On {
        next: Option<Instant>,    // when the next poll goes out; None while one is in flight
        errors: u32,              // consecutive poll failures, for the backoff
    },
}
```

`Machine::new` starts at `None { retry_at: now }` with polling off; `Start` moves it to
`Pending` at once. The `Machine` struct (§2.3) adds `failures`, `gena_busy` and `closing`.

#### `Timing` and `Config` (crate-private)

`Timing` (`src/registration/machine.rs`) and `Config` (`src/worker.rs`) are in §2.3 and §12.
Production always runs on their defaults; they exist so tests can use an OS-assigned callback
port and fallbacks, retries and polls that happen within milliseconds.

#### Worker maps (private, `src/worker.rs`)

`registrations: HashMap<(IpAddr, Service), Running>` (the task's inbox and `RegistrationId`),
`sids: HashMap<String, (IpAddr, Service)>` and `silent: HashSet<IpAddr>`, all local to the
worker loop. A key is in `registrations` from its `Subscribe` to its `Unsubscribe`; a SID is in
`sids` from its task's `Bind` to its `Unbind`.

#### Pending buffer entry (private, `src/callback/router.rs`)

`(subscription_id, event_xml, received_at)`. `received_at` doubles as the TTL and eviction key.
Eviction picks the minimum timestamp rather than index 0, because `swap_remove` in `register()`
means index order does not track insertion order.

### 5.2 State Transitions

A registration's state is the product of two parts, the subscription and polling, kept in
one `Machine` (`src/registration/machine.rs`).

#### Subscription

```
                    Start
 ┌──────────────────┐   ┌─────────────────────────────┐   SubscribeFailed   ┌──────────────────┐
 │ None (new)       │──▶│ Pending                     │────────────────────▶│ None { retry_at }│
 └──────────────────┘   │ (SUBSCRIBE in flight)       │◀────────────────────│ (backing off;    │
                        └─────────────────────────────┘  Tick at retry_at   │  polling is on)  │
                          │                    ▲                            └──────────────────┘
          Subscribed      │                    │ RenewFailed { gone: true }
          (Bind sid)      ▼                    │ (Unbind old sid, SUBSCRIBE at once)
                        ┌─────────────────────────────┐
                        │ Live { sid, renew_at,       │──┐ Tick at renew_at: Renew(sid)
                        │        renewing, heard }    │◀─┘ Renewed / RenewFailed { gone: false }
                        └─────────────────────────────┘    (renew_at = renew_in / backoff)

 Close, from any state ─▶ Closed   (once no GENA request is in flight: Unbind + Unsubscribe the
                                    live SID, if any; a SUBSCRIBE landing later is UNSUBSCRIBEd)
```

#### Polling

```
            SubscribeFailed (next = +5 s), Start { blocked: true }
            or 1 s with no NOTIFY on the live SID (next = now)
 ┌─────┐ ──────────────────────────────────────────────▶ ┌─────────────────────────┐
 │ Off │                                                  │ On { next, errors }     │──┐ Tick at next: Poll
 └─────┘ ◀────────────────────────────────────────────── └─────────────────────────┘◀─┘ Polled: errors = 0, next = +5 s
            Notified on the live SID, or Close                                         PollFailed: errors += 1,
            (Close waits for a poll in flight)                                           next = +poll_delay(errors)
```

#### Subscription × Polling

| Subscription | Polling off | Polling on |
|--------------|-------------|------------|
| `Pending` | Subscribing: the first attempt, or a resubscribe after a `gone` RENEW | Subscribing while polling: a blocked start, or a retry after a failure |
| `None { retry_at }` | Unreachable: a failed SUBSCRIBE always turns polling on | Polling; the SUBSCRIBE is retried at `retry_at` |
| `Live`, `Heard::Waiting` | Subscribed, under 1 s ago: first poll and silent report armed | Polling until this SID's first NOTIFY (blocked start, retried SUBSCRIBE, or 1 s passed); the silent report goes out at 15 s unless already sent |
| `Live`, `Heard::Yes` | On events, idle or not | Unreachable: the NOTIFY that set `Yes` also stopped polling |
| `Closed` | Finished once no GENA request is in flight | Waiting for the poll in flight, whose result is dropped |

**Invariant** (`Machine::is_covered`): until `Close`, the registration is never in
`None` with polling off, so it is always subscribing, subscribed or polling.
`never_held_with_nothing` checks it after every input of every sequence of up to five inputs
drawn from a ten-input alphabet (every input but `Start` and `Close`, including results
nothing asked for), each
20 s after the last and followed by a `Tick`, starting both blocked and not: over 200,000
sequences.

**Other invariants**:
- **Exactly one SID per registration is bound.** `Bind` happens only on `Subscribed`, and the
  task reports that only for the one SUBSCRIBE it has in flight, which is never sent while live;
  the old SID is unbound before a resubscribe and at `Close`
- **One GENA request at a time.** `gena_busy` is set by every `Subscribe`, `Renew` and
  `Unsubscribe` and cleared by its result
- **Nothing after `Close`.** `handle` routes every input through `handle_closing`, which starts
  no SUBSCRIBE, RENEW or poll

### 5.3 Serialization

| Format | Use Case | Library | Notes |
|--------|----------|---------|-------|
| UPnP propertyset XML | NOTIFY bodies | sonos-api's `EventProcessor` (`quick-xml`) | Passed through as a `String` until the registration task parses it |
| SOAP | Polls, GENA | `sonos-api` (its private `soap` module) | Never touched directly here |

---

## 6. Integration Points

### 6.1 Dependencies (Upstream)

| Crate | Purpose | Why This Dependency |
|-------|---------|---------------------|
| `sonos-api` | `SonosClient::subscribe`, `ManagedSubscription`, `EventProcessor`, per-service `state::poll` and state types, `Service`, `SpeakerId`, `ApiError` | Type-safe GENA and SOAP, shared with consumers |
| `sublease` 0.2.1 | `Pool`, `Lease`, `Transport`, `TeardownError`, `ManualTimer` (with `next_due()`, new in 0.2.1, which the worker sleeps towards) | The refcount, grace period and teardown race, on a timer the worker drives |
| `tokio` | Runtime, channels, `RwLock` (the router), `JoinSet`, `spawn_blocking`, timers | Workspace features (`rt`, `sync`, `time`, `macros`) plus `net` for the listener |
| `axum` | The NOTIFY route | One route, so composition hardly matters; what does is a small tree, first-party `tower`/`hyper` alignment, and a `FromRequest` extractor that runs every gate before the handler with its own status. `default-features = false, features = ["tokio", "http1"]`: the defaults add HTTP/2 and extractors this route never uses. It also keeps `openssl-sys` out of the tree |
| `if-addrs` | IPv4 interfaces with netmasks | Address selection needs real netmasks (§4.4) |
| `thiserror` | Error derives | §7.1 |
| `tracing` | Logging | Lifecycle visibility (§11) |

Dev-dependencies: `reqwest` (the HTTP client for the end-to-end tests), and `tokio`'s `io-util`.
HTTP to the speakers goes only through `sonos-api`. There is no
concurrent-map dependency: the worker's maps and each registration's state are owned by one
task and unlocked; the router's state is behind one tokio `RwLock`, and the clock's last sync
behind a `std::sync::Mutex` never held across an await.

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

**Retry strategy**: subscriptions renew at half their grant; a forgotten SID is resubscribed at
once; failed SUBSCRIBEs and RENEWs back off from 2 s to 150 s and never give up; polls back off
to 30 s and never give up. The callback server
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

The one crate-private error enum, in `src/error.rs`:

```rust
pub(crate) enum PollingError {
    Network(String),              // the poll's SOAP call failed
    TaskFailed(String),           // the blocking poll panicked
    Unsupported(Service),         // poll_sonos has no arm for this service yet
}
pub(crate) type PollingResult<T> = Result<T, PollingError>;
```

It never leaves the registration task, which turns it into `Input::PollFailed`. GENA results
are carried inside the task as `Result<_, String>` (`Gena` in `src/registration/task.rs`) and
turned straight into machine inputs. A RENEW's `gone` flag is decided before that, from the
typed `ApiError` (§3.3). `CallbackServer::new` returns `Result<Self, String>` with "No available port found in
range {start}-{end}" or "Failed to detect local IP address"; the worker logs it and exits.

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
| Never give up | SUBSCRIBE, RENEW and poll retry with capped backoff until `Close` | A registration that stops retrying has no event source until restart |
| One caller-visible error | `WorkerDisconnected` from `acquire_watch` | The sync caller cannot act on network errors better than the fallback does |
| Fail fast at startup | No port or no local IP fails `CallbackServer::new`; the worker logs and exits | A worker that cannot receive events should not pretend to |
| Always 200 for a valid NOTIFY | Buffer unknown SIDs instead of 404 | A 404 can make a speaker cancel the subscription |
| Quiet retries | Failed RENEWs, polls and UNSUBSCRIBEs log at `debug` | A long outage must not flood the log |

### 7.3 Error Recovery

| Error | Recoverable | Recovery Strategy |
|-------|-------------|-------------------|
| `EventManagerError::WorkerDisconnected` | No | The worker is gone. The SDK registers the watch directly with `sonos-state` and reports `WatchMode::Polling` with no subscription |
| `CallbackServer::new` fails | No | The worker logs at `error` and exits; no events are delivered |
| SUBSCRIBE failure | Yes | Poll, and retry the SUBSCRIBE after 2 s doubling to 150 s |
| RENEW failure | Yes | 412 or expired: resubscribe at once. Otherwise retried after 2 s doubling to 150 s |
| `PollingError::Network` / `TaskFailed` / `Unsupported` | Yes | Backoff capped at 30 s, retried for as long as the registration exists (`Unsupported` sends no request) |
| UNSUBSCRIBE failure | No | `debug`; the speaker drops the subscription when it expires |
| NOTIFY parse failure | Yes | `warn`, drop the event, continue |
| NOTIFY for an unbound SID | Yes | `debug`, drop the event (a registration just closed or resubscribed) |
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
              │       Component Tests         │  Real worker, registration tasks and callback
              │                               │  server, and a scripted speaker on 127.0.0.1:1400
              └───────────────┬───────────────┘
    ┌─────────────────────────┴─────────────────────────┐
    │                   Unit Tests                       │  Inline #[cfg(test)] modules; the
    └────────────────────────────────────────────────────┘  state machine as tables
```

Every test is inline: the API they drive is crate-private, so there is no `tests/` directory and
there are no examples. 80 tests: `src/registration/machine.rs` (20),
`src/callback/server.rs` (14), `src/manager.rs` (12), `src/callback/router.rs` (12),
`src/registration/task.rs` (11), `src/callback/end_to_end_tests.rs` (9),
`src/polling/strategies.rs` (1), `src/worker.rs` (1).

The rules live in the machine, so most behaviour is pinned there, without a speaker, a runtime
or a sleep. The task tests then check that the task carries the machine's actions out against a
real (fake) speaker, and the manager tests that the pieces are wired together through the real
worker.

**Mutation-testing note.** These guards are only meaningful because they drive the real call
sites. A test that exercises a thin extracted helper can pass with the production call to that
helper deleted. When adding coverage, delete the call site and confirm the test fails.

### 8.2 State machine tests (`src/registration/machine.rs`)

Pure: each test builds a `Machine` with `Timing::default()`, feeds it inputs at chosen instants
(`t0 + secs(n)`) and asserts the returned actions and `next_deadline`. No runtime, no clock.

| Test | Guards |
|------|--------|
| `start_subscribes_without_polling` | `Start` sends one SUBSCRIBE; nothing is due while it is out |
| `start_on_a_blocked_device_polls_at_once` | The silent hint polls from the start, first poll at once, while subscribing |
| `subscribe_binds_the_sid_and_arms_renewal_and_first_notify` | `Subscribed` binds the SID; the first poll (1 s) comes before the silent report and the renewal |
| `idle_after_the_first_notify_never_polls` | L1: after a first NOTIFY, silence never means polling |
| `no_first_notify_polls_and_reports_the_device` | No NOTIFY by 1 s polls at once; `ReportSilent` goes out once, at 15 s |
| `first_state_within_a_second_whenever_the_notify_comes` | A first NOTIFY at 0.3, 3 and 21 s and never: when the first state is delivered, how many polls, how many reports |
| `a_notify_stops_polling` / `a_notify_on_another_sid_is_ignored` | Only the live SID's NOTIFY counts |
| `a_failed_subscribe_polls_and_is_retried_until_events_flow` | L7: poll, retry with backoff, back to events on the new SID's first NOTIFY |
| `retry_backoff_doubles_up_to_the_cap` / `poll_delay_backs_off_to_the_cap` | The two backoff curves |
| `renewal_goes_out_when_due_and_is_rescheduled` | RENEW at `renew_at`, rescheduled from `renew_in` |
| `a_failed_renewal_backs_off_without_polling` | A non-412 RENEW failure retries and does not poll |
| `a_forgotten_sid_resubscribes_and_polls_only_if_that_fails` | 412/expiry resubscribes at once; polls only if that fails; a NOTIFY stops it |
| `resubscribing_rearms_the_first_notify_check` | A new SID must prove itself |
| `polling_backs_off_on_errors_and_never_stops` | L2 |
| `recovered_polls_resubscribe_at_once` | With no subscription, a poll that succeeds after failures SUBSCRIBEs now and restarts the backoff |
| `close_unbinds_and_unsubscribes_then_finishes` | Teardown order and `is_finished` |
| `close_during_subscribe_unsubscribes_what_lands` | A late SUBSCRIBE is undone, never bound |
| `close_during_renewal_waits_for_it` | No UNSUBSCRIBE races a RENEW |
| `close_waits_for_a_poll_in_flight_and_drops_it` | The task waits for the poll and drops its result |
| `never_held_with_nothing` | The invariant, exhaustively: every sequence of up to five inputs from a ten-input alphabet, each followed by a `Tick`, blocked and not; asserts more than 200,000 sequences were checked (§5.2) |

### 8.3 Registration task tests (`src/registration/task.rs`)

A `Harness` spawns `task::run` on a Tokio test runtime with fast `Timing` (first poll 100 ms, silent report 400 ms,
polls every 50 ms, caps at 200 ms, retries from 50 ms), holds the worker's side of both
channels, and reads events from the consumer's side. Tests that need a speaker run against
`FakeSpeaker` on `127.0.0.1:1400` under `speaker_port()`; tests that only poll target
`127.0.0.2` (`NOWHERE`), where SUBSCRIBEs fail fast, and poll a `DeviceStatePoller::Fake`.
Each test closes the task and waits for it to end, so no UNSUBSCRIBE reaches the next test's
speaker.

| Test | Guards |
|------|--------|
| `a_refused_subscribe_polls_then_retries_into_events` | L7 end to end: `refuse_subscribes = 2`, polled meanwhile, then events once a retry succeeds and its first NOTIFY arrives |
| `a_forgotten_sid_is_resubscribed` | 412 on RENEW: a second SUBSCRIBE, the new SID bound in place of the old, no polling; the 412 itself, not grant expiry, triggers it |
| `a_failed_resubscribe_polls` | If the resubscribe fails too, the registration polls |
| `a_short_grant_renews_at_half_its_length` | Renewal timing comes from the grant |
| `silence_polls_only_before_the_first_notify` | L1 end to end; the device is reported `Silent` |
| `a_failed_renewal_backs_off_without_polling` | A 500 to RENEW is retried with growing gaps, not hammered, and does not poll |
| `close_unbinds_and_unsubscribes` | `Close` sends `Unbind`, UNSUBSCRIBE and `Finished` |
| `close_waits_out_a_stalled_subscribe` | `stall = Some("")`: the task stays open until the SUBSCRIBE returns, and a failed one leaves nothing to undo |
| `polled_events_are_stamped_before_their_request` | Each poll's `observed_at` is taken before its request |
| `polling_survives_a_long_run_of_failures` | L2 end to end |

### 8.4 Facade and worker tests (`src/manager.rs`, `src/worker.rs`)

The first group is built with `SonosEventManager::assemble` and no worker: the test holds the
command receiver and asserts exactly what was sent, and injects a `sublease::ManualTimer`, so
nothing sleeps on the grace period. Races are held open by a `ParkingRegistry` that parks
inside `unregister` until the test releases it, and every wait is bounded (`PATIENCE`, 5 s) so a
regression fails rather than hangs. Races `sublease` tests itself are not repeated.

| Test | Guards |
|------|--------|
| `test_shared_subscription_torn_down_after_grace` | One subscribe for two guards; teardown after the grace both unsubscribes and unregisters |
| `test_expiry_racing_reacquire_keeps_the_watch_registered` | The ordering rule in §3.1 |
| `test_manager_drop_during_teardown` | Dropping the manager mid-teardown neither blocks nor panics |
| `test_drop_tears_down_keys_in_grace` | Drop enqueues `Unsubscribe` for keys in grace before the channel closes |
| `test_registry_panic_costs_one_teardown` | A panicking registry costs one teardown; later ones still run |
| `test_acquire_with_worker_gone_registers_nothing` | A failed acquire rolls back |

The second group runs the real worker, most through `fast_manager` (`with_config` with the
same fast `Timing` as the task tests), against `FakeSpeaker` under `speaker_port()`:

| Test | Guards |
|------|--------|
| `test_new_smoke` | The real constructor and worker, watching on loopback; the receiver disconnects once the manager is dropped |
| `test_notify_reaches_the_event_receiver` | A NOTIFY sent to the callback URL from the SUBSCRIBE comes out of the receiver `new()` returned as a `UPnPNotification` |
| `test_grace_teardown_runs_on_the_worker_thread` | The teardown runs on the `sonos-events` thread, after the grace period and not before: there is no timer thread |
| `test_stalled_subscribe_does_not_hold_up_another_service` | A stalled SUBSCRIBE holds up neither another service on the same speaker nor the callback server |
| `test_closed_registration_falls_silent` | With `refuse_subscribes = usize::MAX`, a closed registration sends no more SUBSCRIBE retries or polls |
| `test_drop_unsubscribes_and_exits` | Dropping every holder and the manager unsubscribes both registrations concurrently (`slow_unsubscribe`) and the receiver disconnects |
| `worker::tests::a_notify_clears_the_silent_hint` | A NOTIFY on a bound SID clears the device's silent mark, marks it reachable in sonos-api's memo and reaches the task; one on an unknown SID changes nothing |

### 8.5 Callback server tests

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
- [x] End to end: event flow, concurrent subscriptions, dynamic registration, URL and port,
      malformed requests, NOTIFY-before-register replay, 413 for an oversized body, 400 for an
      invalid NT with no NTS, 411 for no `Content-Length`

### 8.6 Test Fixtures & Mocks

| Dependency | Strategy | Location |
|------------|----------|----------|
| Speaker GENA endpoint | `FakeSpeaker`: a scripted HTTP responder on `127.0.0.1:1400`, configured by a `Script`: the SIDs successive SUBSCRIBEs hand out (a 500 once they run out), the first grant, the RENEW reply (`RenewReply::PreconditionFailed`, `ServerError` or `Grant(secs)`), `refuse_subscribes` (the first n SUBSCRIBEs get a 500), `stall` (requests whose path contains it are held unanswered until `release()` or drop; `""` stalls everything) and `slow_unsubscribe` (a delay before an UNSUBSCRIBE is answered). Records each request, with its time, and the last `CALLBACK` URL | `src/fake_speaker.rs` |
| Polling | `DeviceStatePoller::Fake`, a closure returning scripted `EventData` | `src/polling/strategies.rs` |
| Time, in the machine | Every input takes `now`; tests pass `t0 + secs(n)` | `src/registration/machine.rs` tests |
| Time, in tasks and the worker | Fast `Timing` through `Env` or `Config` | task and manager tests |
| Grace-period clock | `sublease::ManualTimer` | `src/manager.rs` tests |
| Watch registry | `OrderingRegistry`, `ParkingRegistry`, `PanickingRegistry`, `ThreadRegistry` (records each call's thread and time) | `src/manager.rs` tests |
| Network interfaces | Synthetic `(addr, netmask)` pairs into the pure selectors | `src/callback/server.rs` tests |
| Unreachable speaker | `127.0.0.2` for poll-only task tests; RFC 5737 TEST-NET-3 (`203.0.113.x`) in the poller test | `src/registration/task.rs`, `src/polling/strategies.rs` |

**Port 1400.** The SOAP client always targets port 1400, so tests that bind a fake speaker there
cannot pick their own port. They hold `speaker_port()` (`src/lib.rs`), and skip with a message
when the port is taken by something that does not take that lock. The lock is a file lock in the
temp directory, not a mutex, so it also serializes test binaries of other checkouts running at the
same time: without it a SUBSCRIBE or SOAP POST from one lands on the other's fake speaker and takes
a scripted SID. sonos-sdk's two tests that send to `127.0.0.1:1400` take the same file. They close their registrations
(task tests wait for the task to end; manager tests drop their guards and the manager and wait
for the UNSUBSCRIBE or the receiver to disconnect) before releasing the lock, so no request
reaches the next test's speaker.

**Callback ports.** Tests must not hardcode a range. `free_port_range()` binds `0.0.0.0:0`, records
the OS-assigned port and releases it. Hardcoded ranges were disjoint only within one test binary;
two concurrent `cargo test --workspace` runs raced on the low end of each range. Separate
`CARGO_TARGET_DIR`s do not help: the contended resource is the host's port space. The three
port-selection tests need a *block* of consecutive ports, from `free_port_block(len)` in
`src/callback/server.rs`: it draws from 20000–30999, below every OS ephemeral range (macOS hands
out ephemeral ports sequentially, so neighbouring tests' `bind(0)` calls landed inside a block
taken from that range), keeps blocks disjoint within a process with an atomic offset, starts at a
PID-derived base, and checks the block free by holding all of it at once.

### 8.7 Integration Tests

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
| GENA requests in flight per registration | 1 | A RENEW never races its own UNSUBSCRIBE |

### 9.2 Critical Paths

1. **NOTIFY intake** (`handle_notify`, `EventRouter::route_event`). Header extraction is O(1).
   `route_event` takes the router's *write* lock, because the registered check and the buffering
   must be one critical section; at UPnP event rates that costs nothing. The body is copied once
   by `from_utf8_lossy`, bounded by the cap, and only after header validation.
2. **Routing** (`route_notify`, `src/worker.rs`). One `HashMap` lookup by SID and one channel
   send to the task; no lock.
3. **Processing** (`Task::deliver_notify`). `Machine::handle` is O(1); XML parsing is O(body)
   and runs on the runtime thread, in the task.

### 9.3 Resource Management

| Resource | Acquisition | Release |
|----------|-------------|---------|
| Worker thread and runtime | `SonosEventManager::new` | Command channel closes (manager and every guard gone); the thread is detached |
| Grace-period timer | `ManualTimer`, no thread | With the pool |
| Registration task | `Command::Subscribe` (first lease on a key) | After `Close`, once no GENA request or poll is in flight; abandoned after 2 s at shutdown |
| GENA subscription | The task's SUBSCRIBE | UNSUBSCRIBE at `Close`; replaced after a 412 or expiry |
| Router SID and `sids` entry | `Bind` after each successful SUBSCRIBE | `Unbind` at `Close` or before a resubscribe |
| Silent mark | A missed first-NOTIFY deadline | Any NOTIFY routed from the device, or worker exit |
| Blocking-pool thread | Each GENA request and each poll | When the call returns |
| Callback port | Server creation | Server drop at worker shutdown (graceful) |
| NOTIFY body buffer | Per request, ≤ 64 KiB | End of request |
| Pending buffer | Unknown SID, ≤ 256 entries | TTL, cap eviction, replay, or `unregister` |
| Event channel | `SonosEventManager::new` | Every sender gone: the worker has returned and its tasks have ended |
| HTTP connections | `SonosClient` singleton | Pooled in `sonos-api`'s shared `ureq` agent |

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
| Spoofed SID | Low | Medium | Only SIDs the router has registered are forwarded; the worker drops a SID no task has bound, and a task ignores every SID but its live one |
| Unbounded internal channels | Low | Medium | Gated by the size and buffer caps above |
| XML entity expansion | Low | Medium | Parsing is sonos-api's (`quick-xml`) |
| Resource exhaustion by registration | Low | Low | A registration exists only for an `(ip, service)` the consumer leases; nothing a NOTIFY sender controls creates one |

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
| SID routing | Must be registered (router), bound (worker) and live (machine) | `EventRouter::route_event`, `route_notify`, `Machine::handle` |
| Registrations | One per key | The worker's `registrations` map; `sublease` subscribes a key once until it is torn down |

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
| `error` | Worker could not build its runtime or start the callback server ("no events will be delivered"); callback serve task stopped with an error; a teardown panicked (`WatchRegistry`) |
| `warn` | "subscription lost; resubscribing" (412 or expiry); "speaker is not on any local subnet", once per speaker; "unparsable NOTIFY dropped"; "registrations still unsubscribing at shutdown; abandoned"; oversized NOTIFY body |
| `info` | Callback server listening (port); event worker started / shut down; "SUBSCRIBE failed; polling and retrying"; "events are not arriving; polling"; "events are arriving; polling stopped" |
| `debug` | Registering, closing and ending registrations; a `Subscribe` for a key already running; "subscribed" (SID, `renew_in`); RENEW, UNSUBSCRIBE and poll failures; teardown not sent; NOTIFY for an unbound SID dropped; rejected NOTIFYs (bad headers, unreadable body); accepted events; buffering and replay; interface enumeration failure |
| `trace` | Each port that failed to bind; each NOTIFY's method, path, sizes and headers; event bodies (truncated by `preview()` past 200 bytes); "renewed"; each registration step |

A failed SUBSCRIBE logs at `info` on every attempt, retries included: at the 150 s cap that is
one line every 2.5 minutes per registration on an unreachable speaker. Failed RENEWs, polls and
UNSUBSCRIBEs stay at `debug`: they are retried or harmless, and polling covers the gap. The
fallback and the recovery are at `info` because neither cycles for an idle speaker.

### 11.2 Metrics

None. Every lifecycle transition is logged with its speaker IP and service.
Counters nobody read cost locks on the hot path, and were removed.

### 11.3 Tracing

`tracing` events only; there are no spans. `handle_notify` is a named async fn, so
request-scoped spans would be one attribute.

---

## 12. Configuration

### 12.1 Configuration Options

None public. `SonosEventManager::new` always uses `Config::default()` (`src/worker.rs`), whose
`timing` is `Timing::default()` (`src/registration/machine.rs`):

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `Config::callback_port_range` | `(u16, u16)` | `(3400, 3500)` | Ports tried for the callback server |
| `Timing::first_poll` | `Duration` | 1 s | Wait for a first NOTIFY before polling for the first state |
| `Timing::first_notify` | `Duration` | 15 s | Wait for a first NOTIFY before reporting the device silent |
| `Timing::poll_interval` | `Duration` | 5 s | Polling interval (fixed) |
| `Timing::poll_max` | `Duration` | 30 s | Cap on the poll error backoff |
| `Timing::retry_base` | `Duration` | 2 s | First SUBSCRIBE/RENEW retry delay, doubling |
| `Timing::retry_max` | `Duration` | 150 s | Cap on the SUBSCRIBE/RENEW retry delay |

Both structs stay because tests need fallbacks, retries and polls within milliseconds; they
reach a real worker through the crate-private `SonosEventManager::with_config`.

Constants:

| Constant | Value | Where |
|----------|-------|-------|
| `GRACE_PERIOD` | 50 ms | `src/manager.rs` |
| `SHUTDOWN_PATIENCE` | 2 s | `src/worker.rs` |
| `MAX_NOTIFY_BODY_BYTES` | 64 KiB | `src/callback/server.rs` |
| `TRACE_PREVIEW_BYTES` | 200 | `src/callback/server.rs` |
| `MAX_PENDING_EVENTS` / `BUFFER_TTL` | 256 / 5 s | `src/callback/router.rs` |

The renewal delay is not configured here: it is half the grant, from sonos-api's
`ManagedSubscription::renewal_due_in`.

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
| `EventData` | Internal | Grows a variant with each new evented service; `#[non_exhaustive]` since 0.15, so that is not breaking |
| `RegistrationId` | Internal | `new` and `Display` |
| `EventManagerError` | Internal | One variant, not `#[non_exhaustive]` |

### 13.2 Breaking Changes

**Policy**: an internal crate on the workspace version (`version.workspace = true`), published
only so `sonos-sdk` resolves. Breaking changes are made together with `sonos-state`.

### 13.3 Version History

| Version | Changes |
|---------|---------|
| 0.13.0 | `callback-server`, `sonos-stream` and `sonos-event-manager` merged into this crate; public surface cut to eight types; `EventIterator` and the worker's forwarding task removed; the producers send to the consumer's `Sender` |
| next | `EventBroker`, `SpeakerServiceRegistry`, `SubscriptionManager`, `EventDetector`, `FirewallDetectionCoordinator`, `PollingScheduler` and `BrokerConfig` replaced by one state machine and task per registration and a worker that never awaits network I/O. `sublease` 0.2.1's `ManualTimer` is driven by the worker, so there is no timer thread. A failed SUBSCRIBE is retried while polling. The registration and polling caps are gone. Public API unchanged |

---

## 14. Known Limitations

### 14.1 Current Limitations

| Limitation | Impact | Workaround | Planned Fix |
|------------|--------|------------|-------------|
| **One callback URL for all subscriptions** | A household spanning genuinely different subnets gets a URL only one half can reach; the rest logs a warning and polls | Polling still delivers state, less promptly | **Named follow-up**: per-subscription callback URLs. `Env::callback_url` is one `String` shared by every task; `select_interface` / `local_ip_for_speaker` are the pieces to consume. Moot on the dev network (one flat /22), but multi-subnet households are **not** supported today |
| Interface selection is address-based, not route-based | A speaker reachable only through a gateway is reported unreachable | Polling | Consult the routing table |
| A subscription that stops delivering after its first NOTIFY is not noticed by silence | A rebooted speaker is noticed at once if a topology subscription sees its BootSeq change, else at its next RENEW, within 150 s; a dead callback server is never noticed | BootSeq-triggered RENEW; 300 s grant | Hold a topology subscription whenever any watch exists, so the BootSeq path covers every caller |
| A missed NOTIFY is not noticed | NOTIFYs after the initial one carry only what changed (AVTransport: 25 variables in the initial NOTIFY, 11 in the next), so a lost one leaves those values stale until they change again | A host asleep past the 300 s grant resubscribes and gets full state | Track GENA `SEQ` and resubscribe on a gap, once it is confirmed that Sonos advances `SEQ`, rather than dropping the SID, when a delivery fails |
| Satellites refuse AVTransport and RenderingControl SUBSCRIBEs with 503 | A watch on a satellite polls, and retries the SUBSCRIBE every 150 s, forever | Polling delivers state | Do not subscribe those services on satellites |
| Registry callback runs under the pool lock, on the worker thread | A slow registry stalls every lease and teardown, and the worker with them | Contract on `WatchRegistry` | None |
| A failed `Unsubscribe` is forgotten | The speaker may hold the subscription until it expires | GENA subscriptions expire on their own | None |
| Shutdown waits at most 2 s | Registrations still unsubscribing then are abandoned; the worker thread is detached, so a process that exits at once can lose UNSUBSCRIBEs | The speaker drops each subscription when it expires | None |
| Blocking SOAP client | A blocking-pool thread per poll and per GENA call | `spawn_blocking` everywhere | An async SOAP client |
| GroupManagement polling returns a constant empty state | Polling never surfaces GroupManagement state | None needed: action-only, ignored by `sonos-state` | Get operations upstream, if Sonos adds any |
| Chunked NOTIFY bodies rejected (411) | A device omitting `Content-Length` could not deliver events | None needed for Sonos | Revisit if such a device appears |

### 14.2 Technical Debt

| Debt Item | Location | Severity | Remediation Plan |
|-----------|----------|----------|------------------|
| String errors from `CallbackServer::new` | `src/callback/server.rs` | Low | A typed error |
| No request-scoped spans | `handle_notify` | Low | `#[tracing::instrument]` |

---

## 15. Future Considerations

### 15.1 Planned Enhancements

| Enhancement | Priority | Rationale | Dependencies |
|-------------|----------|-----------|--------------|
| Per-subscription callback URL | P1 | Multi-subnet households | §14.1 |
| Async SOAP client | P1 | No blocking-pool thread per request | `sonos-api` |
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
| Registration | One `(speaker_ip, service)` pair with a running task, named by a `RegistrationId` |
| Machine | A registration's pure state machine: `Machine::handle(Input, now) -> Vec<Action>` |
| Silent device | A device whose subscription missed its first-NOTIFY deadline; its next registration polls at once |
| Lease / guard | One `WatchGuard` holding a `sublease::Lease` on an `(ip, service)` key |
| Grace period | The 50 ms after the last guard drops during which a re-acquire cancels the teardown |
| SID | Subscription identifier from the SUBSCRIBE response, carried in every NOTIFY's `SID` header |
| NOTIFY | The HTTP method UPnP uses for event callbacks |
| NT / NTS | Notification type (`upnp:event`) and sub-type (`upnp:propchange`) headers |
| First NOTIFY | The full-state NOTIFY a speaker sends right after each SUBSCRIBE |
| Enriched event | Service state plus registration, speaker, service, source and observation instant |
| Polling fallback | Reading a registration's state every 5 s when its NOTIFYs cannot arrive |
| GENA | UPnP's eventing protocol: SUBSCRIBE (with a SID, a RENEW), UNSUBSCRIBE and NOTIFY |

### B. References

- [UPnP Device Architecture 2.0](http://upnp.org/specs/arch/UPnP-arch-DeviceArchitecture-v2.0.pdf), §4 (Eventing)
- [`sublease`](https://crates.io/crates/sublease) — the pool the facade is built on
- [axum](https://docs.rs/axum/), [tokio](https://docs.rs/tokio/)
- [sonos-api specification](sonos-api.md) — `ManagedSubscription`, event parsing, `state::poll`
- [sonos-state specification](sonos-state.md) — `StateWatchRegistry`, the event worker, write ordering
