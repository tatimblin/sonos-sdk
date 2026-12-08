# sonos-stream Specification

---

## 1. Purpose & Motivation

### 1.1 Problem Statement

Sonos devices support UPnP/SOAP event notifications for real-time state updates, but this requires the host machine to receive incoming HTTP connections. Many network environments (firewalls, NAT configurations, corporate networks) block these incoming connections, making UPnP events unreliable or impossible.

Without this crate, developers would face:
- **30+ second delays** waiting for event timeouts before discovering events are blocked
- **No fallback mechanism** when UPnP events fail
- **Inconsistent behavior** across different network configurations
- **Complex integration** between callback servers, subscription management, and polling systems
- **Code duplication** in sonos-state for handling event processing and network resilience

### 1.2 Design Goals

| Priority | Goal | Rationale |
|----------|------|-----------|
| P0 | Transparent event/polling switching | Users should receive events regardless of network conditions without code changes |
| P0 | Proactive firewall detection | Detect blocked firewalls immediately rather than waiting for timeout |
| P1 | Resource efficiency | Share HTTP connections and minimize unnecessary polling |
| P1 | Complete event enrichment | Every event includes full context (source, speaker, service, observation instant) |
| P1 | Small surface | The only consumer is `sonos-event-manager`; everything it does not call is crate-private, so rustc's dead-code lint can see unused code |

### 1.3 Non-Goals

- **Direct end-user API**: This is an internal crate for sonos-event-manager and sonos-state, not for direct consumption
- **State management**: Only provides raw events; sonos-state handles state aggregation
- **Device control**: This crate only receives events; sonos-api handles device commands
- **Device discovery**: Relies on sonos-discovery for finding devices
- **Runtime tuning**: Production always runs on the default configuration; there are no presets or public knobs
- **Operational statistics**: Lifecycle is visible through `tracing`, not through counters

### 1.4 Success Criteria

- [x] Events arrive within 100ms when UPnP is available
- [x] Firewall blocking detected within 15 seconds
- [x] Seamless fallback to polling with no event loss
- [x] Memory usage remains stable under continuous operation
- [x] All events include source attribution (UPnP vs polling)
- [x] Dropping the broker stops every task it started

---

## 2. Architecture

### 2.1 High-Level Design

```
┌─────────────────────────────────────────────────────────────────────────┐
│                          EventBroker (Public API)                        │
├─────────────────────────────────────────────────────────────────────────┤
│  ┌─────────────┐  ┌──────────────────┐  ┌─────────────────────────────┐ │
│  │   Registry   │  │ SubscriptionMgr  │  │     EventDetector           │ │
│  │ (Reg IDs)    │  │ (UPnP Subs)      │  │ (Timeout Monitoring)        │ │
│  └──────┬──────┘  └────────┬─────────┘  └──────────────┬──────────────┘ │
│         │                  │                           │                 │
├─────────┴──────────────────┴───────────────────────────┴─────────────────┤
│                         Event Processing Layer                           │
│  ┌───────────────────────────────┐  ┌───────────────────────────────┐   │
│  │      EventProcessor           │  │      PollingScheduler         │   │
│  │  (UPnP XML → EnrichedEvent)   │  │  (State Polling → Events)     │   │
│  └───────────────┬───────────────┘  └─────────────┬─────────────────┘   │
│                  │                                │                      │
│                  └────────────┬───────────────────┘                      │
│                               ▼                                          │
│                      ┌─────────────────┐                                 │
│                      │  EventIterator  │                                 │
│                      │ (Unified Stream)│                                 │
│                      └─────────────────┘                                 │
└─────────────────────────────────────────────────────────────────────────┘
                                │
                                ▼
┌─────────────────────────────────────────────────────────────────────────┐
│                        External Dependencies                             │
│  ┌──────────────────────────────────┐  ┌──────────────────────────────┐ │
│  │ callback-server                  │  │   sonos-api                  │ │
│  │ (HTTP NOTIFY, firewall detection)│  │ (SOAP/GENA, event parsing)   │ │
│  └──────────────────────────────────┘  └──────────────────────────────┘ │
└─────────────────────────────────────────────────────────────────────────┘
```

**Design Rationale**: The layered architecture separates concerns cleanly:
- **Registration layer** manages speaker/service identities
- **Subscription layer** handles UPnP protocol complexity
- **Processing layer** unifies events from multiple sources
- **Iterator layer** provides a simple consumption interface

This allows sonos-state to remain focused on reactive state management while sonos-stream handles all network resilience concerns.

### 2.2 Module Structure

```
src/
├── lib.rs                    # Public API exports and crate documentation
├── broker.rs                 # EventBroker - main orchestrator
├── config.rs                 # BrokerConfig - crate-private tunables
├── error.rs                  # Error types
├── registry.rs               # Speaker/service registration with dedup
├── fake_speaker.rs           # Test-only scripted speaker on 127.0.0.1:1400
├── events/
│   ├── mod.rs                # Module exports and sonos-api state re-exports
│   ├── types.rs              # EnrichedEvent, EventSource and EventData
│   ├── processor.rs          # UPnP XML parsing and event enrichment
│   └── iterator.rs           # EventIterator (async receive)
├── subscription/
│   ├── mod.rs                # Module exports
│   ├── manager.rs            # UPnP subscription lifecycle management
│   └── event_detector.rs     # Event timeout detection
└── polling/
    ├── mod.rs                # Module exports
    ├── scheduler.rs          # Polling task management
    └── strategies.rs         # Reading each service's state
```

| Module | Responsibility | Visibility |
|--------|---------------|------------|
| `broker` | Main orchestration and lifecycle management | private; `EventBroker` re-exported |
| `config` | `BrokerConfig` defaults, overridden only by tests | private |
| `error` | Error type definitions | private; `BrokerError`, `RegistryError`, `PollingError` re-exported |
| `registry` | Thread-safe speaker/service registration | private; `RegistrationId` re-exported |
| `events` | Event types, processing, and iteration | `pub mod events` exposes `types` and its re-exports; `processor` and `iterator` are `pub(crate)` |
| `subscription` | UPnP subscription management | private |
| `polling` | Fallback polling system | private |

Every module except `events` is private. The crate root (`src/lib.rs`) re-exports exactly what
`sonos-event-manager` and `sonos-state` name: `EventBroker`, `EventIterator`, `BrokerError`,
`RegistryError`, `PollingError`, `EnrichedEvent`, `EventData`, `EventSource`, `RegistrationId`
and `sonos_api::Service`. `pub mod events` stays public because `sonos-state` imports the
re-exported sonos-api state types from it (`sonos_stream::events::RenderingControlState`,
`sonos_stream::events::types::ZoneGroupInfo`, ...). Keeping the rest private is what lets rustc's
dead-code lint report anything that only tests reach.

### 2.3 Key Types

#### `EventBroker`

```rust
pub struct EventBroker {
    registry: Arc<SpeakerServiceRegistry>,
    subscription_manager: Arc<SubscriptionManager>,
    callback_server: CallbackServer,
    event_router: Arc<EventRouter>,
    firewall_coordinator: Arc<FirewallDetectionCoordinator>,
    event_detector: Arc<EventDetector>,
    polling_scheduler: Arc<PollingScheduler>,
    event_receiver: Option<mpsc::UnboundedReceiver<EnrichedEvent>>,
    background_tasks: Vec<tokio::task::JoinHandle<()>>,
}
```

Public API (all of it):

```rust
impl EventBroker {
    pub async fn new() -> BrokerResult<Self>;
    pub async fn register_speaker_service(&self, speaker_ip: IpAddr, service: Service)
        -> BrokerResult<RegistrationId>;
    pub async fn unregister_speaker_service(&self, registration_id: RegistrationId)
        -> BrokerResult<()>;
    pub fn event_iterator(&mut self) -> BrokerResult<EventIterator>;
}
```

**Purpose**: Central coordinator that manages all event streaming components and provides the public API.

**Invariants**:
- Only one `EventIterator` can be created per broker instance; a second call returns
  `BrokerError::EventIteratorTaken`
- Every background task the broker spawns is in `background_tasks` and is aborted on drop (§3.4)
- Registry, subscription manager, and polling scheduler remain synchronized

**Ownership**: Created by the `sonos-event-manager` worker (`src/worker.rs`) on its own
current-thread runtime, and dropped when the worker exits. Nothing else constructs one.

`new()` takes no configuration. It calls the private `with_config(BrokerConfig::default())`;
only tests call `with_config` directly, to pick an OS-assigned callback port and polling
intervals that never fire (§12).

#### `EnrichedEvent`

```rust
pub struct EnrichedEvent {
    pub registration_id: RegistrationId,
    pub speaker_ip: IpAddr,
    pub service: Service,
    pub event_source: EventSource,
    pub observed_at: Instant,
    pub event_data: EventData,
}
```

**Purpose**: Unified event structure that combines raw event data with full context.

**Invariants**:
- `registration_id` maps to the registration the event was produced for
- `observed_at` is the monotonic instant the values were *observed*, and is what consumers order
  writes by. For a UPnP NOTIFY it is the arrival instant at the callback server, threaded down
  from `NotificationPayload::received_at`; a buffered event replayed after late SID registration
  keeps its original arrival instant. For a poll it is the instant the poll *request* was issued,
  captured by the polling loop before `DeviceStatePoller::poll` — a poll response describes the
  device as of the request, exactly like `fetch()`. See [sonos-state.md](./sonos-state.md) §4.1a
  for the ordering rule these stamps feed. It is an `Instant`, not a `SystemTime`, because it
  exists only to be compared and only the monotonic clock makes that sound; there is no
  wall-clock timestamp on the event
- `event_source` accurately identifies whether this came from UPnP or polling

**Construction**: `EnrichedEvent::observed_at(registration_id, speaker_ip, service, event_source,
event_data, observed_at)` is the only constructor. It takes the observation instant explicitly
because neither source constructs the event at the moment it observed the device; a constructor
that stamped "now" would be wrong on every production path. `sonos-state`'s tests use it too.

**Ownership**: Created by `EventProcessor` (UPnP) or a `PollingTask` (polling), passed through
the broker's channel, consumed by sonos-state via sonos-event-manager.

#### `EventIterator`

```rust
pub struct EventIterator { /* mpsc::UnboundedReceiver<EnrichedEvent> */ }

impl EventIterator {
    pub async fn next_async(&mut self) -> Option<EnrichedEvent>;
}
```

The consumer end of the broker's channel, and nothing more. `next_async` returns `None` once the
broker has been dropped and every queued event has been delivered (every sender lives in a task
the drop aborts). The worker forwards events from it onto a sync channel; there is no sync,
filtered, batch or `Stream` interface because no consumer uses one.

#### `RegistrationId`

```rust
pub struct RegistrationId(u64);
```

**Purpose**: Unique identifier for a speaker/service registration, enabling efficient lookups and deduplication.

`RegistrationId::new` is public so `sonos-state`'s tests can build events; `Display` renders
`reg-{n}`.

**Invariants**:
- IDs are monotonically increasing and never reused within a broker lifetime
- Zero is never used as a valid ID (starts at 1)

---

## 3. Code Flow

### 3.1 Primary Flow: Event Registration and Processing

```
┌─────────────────┐     ┌─────────────────┐     ┌─────────────────┐
│   User Code     │────▶│  EventBroker    │────▶│    Registry     │
│ (event-manager) │     │                 │     │                 │
└─────────────────┘     └────────┬────────┘     └─────────────────┘
                                 │
         ┌───────────────────────┼───────────────────────┐
         │                       │                       │
         ▼                       ▼                       ▼
┌─────────────────┐     ┌─────────────────┐     ┌─────────────────┐
│ Subscription    │     │   Firewall      │     │   Polling       │
│   Manager       │     │  Coordinator    │     │  Scheduler      │
│ manager.rs:280  │     │ broker.rs:476   │     │ scheduler.rs:317│
└────────┬────────┘     └────────┬────────┘     └────────┬────────┘
         │                       │                       │
         └───────────────────────┼───────────────────────┘
                                 ▼
                        ┌─────────────────┐
                        │ EventProcessor  │
                        │ processor.rs:62 │
                        └────────┬────────┘
                                 ▼
                        ┌─────────────────┐
                        │ EventIterator   │
                        │ iterator.rs:21  │
                        └─────────────────┘
```

**Step-by-step**:

1. **Registration** (`src/broker.rs:428`): the consumer calls `register_speaker_service()`, which:
   - Registers the speaker/service pair in the registry
   - **Returns the existing ID at once if the pair was already registered** (see below)
   - Checks if this is the first registration for this device
   - On the first registration, warns via `warn_if_speaker_unreachable` when the
     speaker is on no subnet we hold an address on (see below)
   - Starts firewall detection for a first registration, or for any registration whose device has
     no detection running
   - Creates a UPnP subscription via SubscriptionManager
   - On success, registers the SID with the `EventRouter` and the registration with the
     `EventDetector`, then starts polling at once if the device is already known to be firewalled
   - On a failed SUBSCRIBE, cancels the detection it started and starts polling; if polling cannot
     start either, the registration is removed and `BrokerError::Polling` returned

**GENA calls never run on the caller's runtime thread.** `SonosClient` is blocking `ureq`, so
`SubscriptionManager` runs every SUBSCRIBE, RENEW and UNSUBSCRIBE through
`tokio::task::spawn_blocking` (`run_blocking`, `src/subscription/manager.rs:26`), as polling does.
Run inline, one request to an unreachable speaker held the thread for the SOAP client's full
connect or read timeout. The `sonos-event-manager` worker runs a current-thread runtime that also
serves the callback server, so that froze NOTIFY intake for every speaker. For the same reason the
subscription map's lock is released before any network call, and `check_renewals` runs its RENEWs
and resubscribes concurrently on a `JoinSet`: N unreachable subscriptions cost one timeout, not N.
`test_stalled_subscribe_does_not_block_notify_intake` holds a SUBSCRIBE open against a speaker on
`127.0.0.1:1400` that never answers, and asserts the callback server still answers a NOTIFY.

**Renewal is scheduled from each subscription's grant.** A subscription is due for renewal once
half the timeout the device granted has passed (`sonos-api`'s `ManagedSubscription`, see its spec;
900 s into the default 1800 s grant). The renewal loop in `EventBroker` does not tick on a fixed
interval. Each pass calls `check_renewals`, then asks `SubscriptionManager::next_renewal_due_in`
for the earliest due time across active subscriptions and sleeps that long, clamped by
`renewal_check_wait`:

- the **ceiling** is `BrokerConfig::renewal_threshold / 2` (150 s by default), which is also the
  wait when there are no subscriptions;
- the **floor** is `RENEWAL_CHECK_FLOOR`, 2 s, so the loop never spins. A grant shorter than
  about twice the floor can expire before it is renewed; Sonos grants what was asked for
  (1800 s by default);
- a ceiling below the floor is raised to it rather than panicking in `clamp`.

**Failed renewals back off.** A subscription whose RENEW failed stays due, so without more the
loop would retry an unreachable speaker at the floor, every 2 s, for as long as it stayed
unreachable. Each wrapper therefore keeps a private `RetryState`: a failed RENEW (and so a
failed resubscribe, which always follows one) records a failure and sets the earliest next
attempt to `retry_backoff(failures)` from now, which doubles from 2 s and caps at 150 s, the
old fixed check interval. `check_renewals` skips a subscription inside its backoff, and
`next_renewal_due_in` counts it from the end of the backoff, so the loop sleeps instead of
waking at the floor. A successful RENEW resets the state; a replacement wrapper from a
resubscribe starts fresh. Polling covers the speaker while it is unreachable, so the slower
retry costs only how soon events resume once it is back, at most 150 s.

The sleep is also cut short when `create_subscription` adds a subscription (a private `Notify`
on the manager, `subscription_added`). Without that, a short grant created while the loop slept
would not be seen until the ceiling, by which time it had expired. `notify_one` keeps a permit, so
a subscription added while a check is running wakes the next sleep at once. A loop that ticked on
a fixed 150 s interval against a fixed 300 s margin would let a device granting less than about
300 s see its subscription lapse between ticks, or renew it on every tick.

**A dead SID is replaced, not retried forever.** The renewal loop calls
`SubscriptionManager::check_renewals`, which RENEWs every subscription that is due. A speaker that
has forgotten a SID (it rebooted, or the host slept past the timeout) answers every RENEW with
`412 Precondition Failed`, so retrying can never succeed, and the registration would stay on the
polling fallback for the rest of the process. A RENEW that fails with 412, or fails after the
subscription has expired, therefore triggers a resubscribe (`renewal_failure_action` decides; any
other failure is retried once its backoff ends). The 412 reaches this crate only as text inside
`ApiError::NetworkError`, so `is_precondition_failed` matches `HTTP 412` not followed by another
digit; a typed variant on either upstream enum would be a semver break. The resubscribe, in
`replace_subscription`:

- the fresh SUBSCRIBE runs through `run_blocking` with no lock held;
- then, under the subscription map's write lock, the new wrapper is swapped in only if the
  registration still holds the *old* wrapper (`Arc::ptr_eq`). If it was removed or replaced while
  the SUBSCRIBE was in flight, the new SID is UNSUBSCRIBEd instead (on the blocking pool) and the
  call reports `ResubscribeOutcome::Gone`;
- still under that lock, the new SID is registered with the `EventRouter` and the old one
  unregistered. The manager holds the router (`SubscriptionManager::with_event_router`) for this,
  which keeps the swap in one place instead of handing swaps back to the broker's loop. Because
  the swap happens under the map lock, a concurrent `remove_subscription` either runs first (no
  swap) or sees and releases the new SID; `remove_subscription` therefore unregisters the SID it
  actually removed, in addition to the one the broker read beforehand;
- the old wrapper is then UNSUBSCRIBEd, best-effort. That call marks it inactive before any I/O,
  so its `Drop` never sends a blocking UNSUBSCRIBE from the runtime thread.

Resubscribes run concurrently on a `JoinSet`, which is why `check_renewals` takes
`self: &Arc<Self>`: each spawned task holds its own `Arc<SubscriptionManager>`, which a `'static`
`JoinSet` task needs.

The `EventDetector` is keyed by `RegistrationId`, not SID, so nothing there changes. While the
SID was dead the detector timed the registration out and started polling; the new subscription's
initial NOTIFY reaches the processor under the new SID, `get_subscription_by_sid` resolves it to
the same registration, and `record_event` emits the `PollingAction::Stop`. A failed resubscribe
is logged at `debug` and retried once its backoff ends, because the dead SID stays in place and
its next RENEW fails the same way. Resubscribes for different registrations run concurrently; the
same registration is never resubscribed twice at once because each registration has one wrapper
and the renewal loop awaits each `check_renewals` before starting the next.

**Duplicate registration is idempotent, and the duplicate verdict is computed under the
registry's own lock.** `SpeakerServiceRegistry::register` returns `(id, was_duplicate)`, deciding
the verdict inside the critical section that performs the insert, and `register_speaker_service`
returns the existing ID straight away when it is `true`.

Both halves are load-bearing. Short-circuiting is what stops a repeat registration from
re-running the subscribe path — a second UPnP SUBSCRIBE would produce a **new SID**, and
`subscriptions.insert(registration_id, wrapper)` would overwrite the wrapper holding the old
one. The superseded SID would then be unnameable by any code path yet still sit in the
`EventRouter`'s active set for the process lifetime, with the router forwarding its events,
while a later `unregister_speaker_service` released only the newest. That is the
duplicate-registration counterpart to the unregistration leak in §5.2.

Deciding the verdict under the insert's own lock is what makes it race-free: a "check, then
register" pair in the caller would report two genuinely concurrent first-registrations as both
new, and a check made *after* the insert would answer `true` for every registration including
brand-new ones.

**Callback URL: one authoritative source.** `subscription_callback_url()`
(`src/broker.rs:105`) returns `CallbackServer::base_url()` verbatim, and
`SubscriptionManager` is constructed from it. The broker never derives an address itself.
A second derivation here — a local-IP probe plus a hand-built `http://{ip}:{port}` — could
drift from the server's own answer, and whichever was wrong, speakers would be handed an
address they could not reach. The failure is silent: events are simply never delivered, and
the firewall detector reads that silence as a firewall and sends the device to polling.

`warn_if_speaker_unreachable` (`src/broker.rs:120`) calls
`CallbackServer::local_ip_for_speaker`, which does real subnet containment using each
interface's actual netmask. A /24 assumption would be wrong here: a flat `192.168.4.0/22`
network makes a `192.168.5.x` speaker reachable from `192.168.4.32`, and a /24 check would emit
a false warning for half the household. It warns at most once per speaker per process, because a
device's first registration recurs every time all of its registrations are torn down and re-made.
See [callback-server.md](./callback-server.md) §4.5.

2. **Firewall Detection** (`src/broker.rs:476-486`): per-device firewall detection, always on:
   - It starts *before* the SUBSCRIBE: the device sends its initial event as soon as the
     subscription exists, and detection that started later would miss it and time out
   - It starts for the device's first registration, and also for a later one when
     `is_tracking` says no detection exists, because an earlier one was cancelled after its
     subscription failed
   - A finished result is cached per device for the coordinator's (so the broker's) lifetime
   - A failed SUBSCRIBE cancels the detection this call started: no event can arrive without a
     subscription, so the timer would blame a firewall that is not there

3. **Subscription Creation** (`src/subscription/manager.rs:280`):
   - Creates the UPnP subscription with `SonosClient::subscribe` on the blocking pool
   - Wraps it in a `ManagedSubscriptionWrapper` with the registration context and stores it
   - Wakes the renewal loop; the broker then registers the SID with the `EventRouter`

4. **Event Arrival** (`src/events/processor.rs:62`):
   - Callback server receives UPnP NOTIFY message
   - EventProcessor looks up subscription by SID; an unknown SID (a subscription just removed) is
     dropped at `debug`
   - **Reports liveness to the EventDetector via `record_event()`** — this is what
     keeps timeout detection honest (see 3.2)
   - Reports the event to the firewall coordinator, which marks the device accessible
   - Parses XML using sonos-api's event processor and converts it with `into_state()`
   - Enriches with registration context, stamped with the arrival instant
   - Sends through unified event channel

5. **Event Consumption** (`src/events/iterator.rs:21`):
   - `EventIterator::next_async` receives from the unified channel, in arrival order

### 3.2 Secondary Flow: Polling Fallback Activation

```
┌─────────────────┐     ┌─────────────────┐     ┌─────────────────┐
│   Firewall      │────▶│  EventDetector  │────▶│   Polling       │
│   Blocked       │     │                 │     │   Scheduler     │
└─────────────────┘     └─────────────────┘     └─────────────────┘
         │                                              │
         │ broker.rs:610                                │
         │                                              ▼
         │                                     ┌─────────────────┐
         │                                     │  PollingTask    │
         │                                     │scheduler.rs:102 │
         │                                     └────────┬────────┘
         │                                              │
         └──────────────────────────────────────────────┤
                                                        ▼
                                               ┌─────────────────┐
                                               │DeviceStatePoller│
                                               │strategies.rs:30 │
                                               └────────┬────────┘
                                                        │
                                                        ▼
                                               ┌─────────────────┐
                                               │  event channel  │
                                               │(PollingDetection)│
                                               └─────────────────┘
```

**Step-by-step**:

1. **Detection Trigger**: an event timeout, a known-blocked firewall, or a failed SUBSCRIBE
2. **Polling Start** (`src/polling/scheduler.rs:317`): PollingScheduler creates a new PollingTask,
   refusing with `PollingError::TooManyTasks` past `max_concurrent_polls`
3. **State Polling** (`src/polling/scheduler.rs:130`): PollingTask sleeps the fixed interval, then
   polls
4. **Read** (`src/polling/strategies.rs:55`): `DeviceStatePoller::poll` reads the service's state
   as an `EventData`
5. **Change Detection and Event Generation** (`src/polling/scheduler.rs:180`): a state that differs
   (`PartialEq`) from the previous poll becomes an EnrichedEvent with a `PollingDetection` source

#### Polling Fallback Lifecycle (start AND stop)

Polling fallback is a **reversible** state. The full lifecycle is driven by
`EventDetector`, which owns one `polling_reason: Option<PollingReason>` per
registration — `Some` means polling is active and a `Stop` is owed. `PollingReason` is
crate-private and has two variants, `FirewallBlocked` and `EventTimeout`.

```
                     ┌──────────────────────────┐
                     │  UPnP events (healthy)   │  polling_reason = None
                     └────────────┬─────────────┘
       no event for               │              UPnP event arrives
       `event_timeout`, OR        │              (EventProcessor calls
       firewall detected blocked  │               record_event)
                     ▼            │                        ▲
        PollingRequest{Start}     │           PollingRequest{Stop}
                     │            │                        │
                     ▼            ▼                        │
                     ┌──────────────────────────┐          │
                     │  Polling fallback active │──────────┘
                     └──────────────────────────┘  polling_reason = Some(reason)
```

**Entering polling** — `polling_reason` is set to `Some(..)` in exactly two places, and
setting it is what suppresses duplicate `Start` requests:
- `start_monitoring()`'s timeout sweep (every `event_timeout / 3`, at least 1 s), on
  `event_timeout` elapsing → `EventTimeout`
- `mark_polling_active()`, called by the broker after an eager firewall-driven start
  (`activate_eager_polling`, `src/broker.rs:610`) → `FirewallBlocked`

It is deliberately *not* set on subscription-creation failure: that path never registers with
the detector at all, because no UPnP event can ever arrive to stop it. Such a registration polls
unconditionally until unregistered.

**Leaving polling** — `EventProcessor::process_notification_for_registration` calls
`EventDetector::record_event()` for **every** UPnP notification. That call:
1. advances `last_event_time`, which is the only thing preventing the timeout sweep
   from firing on a healthy registration; and
2. if `polling_reason` is `Some`, takes it and emits `PollingRequest{Stop}`,
   carrying the original reason for diagnostics.

The broker's polling-request task handles `Stop` by calling
`PollingScheduler::stop_polling()`, which removes the task and awaits its shutdown.

**Stopping is prompt, and does not block unrelated callers.** Two properties hold:

1. *Shutdown is signalled, not just flagged.* `PollingTask`'s `ShutdownSignal`
   (`src/polling/scheduler.rs:34`) is an `AtomicBool` **plus a `tokio::sync::Notify`**, and
   every sleep in the polling loop goes through `sleep_or_shutdown` (`:64`) — a `select!`
   over the sleep and that notify. Reading a bare flag only at the *top* of the loop would
   make a stop wait out the whole in-flight iteration: the interval (5s by default), a
   full poll (several sequential SOAP calls, each with a 5s connect / 10s read timeout), and
   the error-backoff sleep capped at `max_polling_interval` (30s) — roughly 85s against an
   unreachable speaker. As written, only the in-flight poll delays shutdown. `notify_one`
   rather than `notify_waiters` is deliberate: the latter is dropped when no task is parked at
   that instant, so a stop issued mid-poll would let the *next* sleep run to completion.
2. *`stop_polling` does not hold `active_tasks` across the await.* `remove()`
   (`src/polling/scheduler.rs:374`) takes the task out of the map first, so the write guard
   would protect nothing during `shutdown().await` while blocking every other accessor,
   `start_polling` for unrelated registrations included; and since polling requests are handled
   by a single serialized task, every queued `Start`/`Stop` behind it would stall too. Releasing
   the guard before awaiting is safe precisely because the map no longer references the task: no
   concurrent caller can observe or re-enter it, and a racing `start_polling` for the same
   registration correctly sees "not polling" and spawns a fresh task rather than blocking on the
   outgoing one.

**Why `record_event` is load-bearing.** The lifecycle above depends on it being called on the
hot path, from `EventProcessor::process_notification_for_registration`
(`src/events/processor.rs:132`). Without it, every registration's `last_event_time` would stay
frozen at registration time, so *every* registration would be declared timed out after
`event_timeout` and begin polling on top of perfectly working UPnP events — and with no `Stop`
ever constructed, it would never stop.

Any future refactor that moves event handling must preserve this call.
`events::processor::tests::test_processor_records_event_with_detector` guards it by driving
`process_notification_for_registration` — the real path — with a real UPnP event body. A test
calling a thin one-line delegator instead would *not* catch the deletion; the guard is
meaningful only because it exercises the production call site.

**Failure handling.** If a requested `Start` fails (in practice, the concurrency cap is full),
the broker calls `EventDetector::polling_start_failed()`. It clears `polling_reason`; left set,
it would suppress timeout detection for the registration forever and deny it any future
fallback. It also backs the next attempt off: one `event_timeout`, doubling, capped at 600 s
(`polling_retry_backoff`), because without the delay a full cap was re-requested on every sweep
for every registration over it. The broker logs the first failure of a run at `error` and the
retries at `debug`. A successful start (`polling_started`) or any UPnP event ends the run.

**Staleness rule for queued `Start`s.** Polling requests are handled in order by a
single task, and a `Stop` can still block that task: shutdown interrupts the loop's
sleeps promptly (see "Stopping is prompt" above), but it must still await the *in-flight
poll*, which is several sequential SOAP calls each with a 5s connect / 10s read timeout.
Against an unreachable speaker that remains seconds, not milliseconds — so the queue can
still fall behind and the staleness rule below is still required.

A `Start` queued behind such a `Stop` can therefore drain *after* its registration was
unregistered. `PollingScheduler::start_polling` validates only "already polling" and
the concurrency cap, so it would happily spawn a task for a registration that exists
nowhere — and nothing could stop it: no subscription means no UPnP event can arrive,
the detector has no entry, and `unregister_speaker_service` returns `NotFound` before
reaching the scheduler. Only dropping the broker would reap it. The handler
(`handle_polling_request`, `src/broker.rs:280`) therefore re-checks `registry.get_pair(..)`
immediately before starting and drops stale requests.

### 3.3 Error Flow

```
[Registry full]      ──▶ [RegistryError::RegistryFull] ──▶ [BrokerError::Registry] ──▶ [Consumer]
[SUBSCRIBE fails]    ──▶ [SubscriptionError]           ──▶ [Polling started]       ──▶ [Continues]
[…and polling fails] ──▶ [PollingError::TooManyTasks]  ──▶ [BrokerError::Polling]  ──▶ [Consumer]
[XML parse]          ──▶ [EventProcessingError]        ──▶ [Logged, event dropped] ──▶ [Continues]
[Poll fails]         ──▶ [PollingError::Network]       ──▶ [Backoff, 5 tries]      ──▶ [Task ends]
```

**Error handling philosophy**: Errors are categorized by recoverability. Network errors trigger fallback mechanisms rather than propagating failures. Only registration can fail back to the caller; everything after it is logged and recovered from in the background.

A polling task gives up after `MAX_CONSECUTIVE_ERRORS` (5) failed polls in a row, logging at
`error`; between failures it backs off `interval * 2^errors`, capped at `max_polling_interval`.
The registration stays registered with no event source until it is unregistered or a UPnP event
arrives.

### 3.4 Teardown: Drop, Not Shutdown

There is no shutdown method. Dropping the `EventBroker` stops it:

1. **The broker's `Drop` aborts its four background tasks** (`src/broker.rs:83`): UPnP
   processing, polling-request processing, the event-timeout monitor and the renewal loop. Each
   holds `Arc`s to the components and waits on a channel or timer that never closes by itself,
   so a dropped `JoinHandle`, which only detaches its task, would leave them running for the life
   of the runtime. Aborting them is what releases the subscription manager and the polling
   scheduler.
2. **The polling scheduler's tasks stop with it.** Dropping the scheduler drops each
   `PollingTask`, whose `Drop` aborts its loop (`src/polling/scheduler.rs:89`). The loop notices a
   closed event channel only when it has a change to send, so without the abort it would keep
   polling.
3. **The firewall coordinator's `Drop` aborts its timeout monitor**, which holds only the state
   map and so would otherwise never stop (see callback-server.md).
4. **The callback server shuts down gracefully** when dropped: its listener closes and in-flight
   requests finish (see callback-server.md).
5. **Live subscriptions are released as the runtime reaps the aborted tasks.** When the last
   `Arc<SubscriptionManager>` goes, each `ManagedSubscription` still held is dropped, and its own
   `Drop` sends a blocking UNSUBSCRIBE on whichever runtime thread performs the drop.
6. **The `EventIterator` ends**: `next_async` returns `None` once the queued events are drained,
   because every sender lived in an aborted task.

In production step 5 almost never has anything to do. The `sonos-event-manager` worker exits only
once its command channel closes, which happens after the subscription pool's final teardowns
have arrived, and each teardown calls `unregister_speaker_service`, which UNSUBSCRIBEs on the
blocking pool. Unregister first whenever possible: the drop path blocks a runtime thread for each
UNSUBSCRIBE it sends.

Dropping is the only teardown because the broker has a single owner that drops it, and a
separate shutdown method would be a second way to tear down that production never takes.

---

## 4. Features

### 4.1 Feature: Proactive Firewall Detection

#### What

Determines per device whether the host's firewall blocks incoming NOTIFYs, using callback-server's `FirewallDetectionCoordinator`. It is always on.

#### Why

Traditional UPnP event systems wait 30+ seconds for event timeouts before discovering network issues. This wastes user time and creates poor UX. Proactive detection identifies blocked firewalls within 15 seconds of first subscription, and lets every later registration for that device poll from the start instead of waiting out its own timeout.

#### How

The broker builds one coordinator in `with_config` (`src/broker.rs:180`) and drives it from
`register_speaker_service` (`src/broker.rs:476-486`):

```rust
let firewall_coordinator = Arc::new(FirewallDetectionCoordinator::new(
    config.firewall_event_wait_timeout,
));
// ...
self.firewall_coordinator.on_first_subscription(speaker_ip).await;
```

Detection works by:
1. Starting the device's detection timer, then creating the UPnP subscription
2. Waiting for the first event (`EventProcessor` calls `on_event_received`) up to
   `firewall_event_wait_timeout` (15s)
3. Caching the result per device for subsequent registrations

After a successful SUBSCRIBE, `EventDetector::evaluate_firewall_status` reads the cached status:
`Blocked` starts polling at once and records `FirewallBlocked` with the detector, so the first
event that does arrive stops it. `Accessible` and `Unknown` leave it to timeout detection.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Per-device caching | Global firewall status | Different devices may have different reachability |
| 15-second timeout | 5-second timeout | Balance between responsiveness and network latency |
| Immediate polling on blocked | Wait for user confirmation | Better UX with automatic fallback |
| Always on | A config flag to disable it | Nothing ever disabled it; a known-blocked device costs one poll start, not a 30 s gap |

### 4.2 Feature: Transparent Event/Polling Switching

#### What

Consumers receive events from a single unified stream regardless of whether they came from UPnP notifications or polling. The `EventSource` enum indicates the origin.

#### Why

Applications should not need to implement separate code paths for UPnP and polling. This complexity belongs in the infrastructure layer, not the application layer.

#### How

Events from both sources flow through the same unbounded channel, created in
`EventBroker::with_config` (`src/broker.rs:162`):

```rust
let (event_sender, event_receiver) = mpsc::unbounded_channel();
// Both the UPnP processor and the polling scheduler send to event_sender
```

Event source is preserved for debugging:
```rust
pub enum EventSource {
    UPnPNotification { subscription_id: String },
    PollingDetection { poll_interval: Duration },
}
```

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Single unified channel | Separate channels per source | Simpler consumer code |
| Unbounded channel | Bounded with backpressure | Events should never be dropped |
| Source attribution | Source hiding | Debugging requires visibility |

### 4.3 Feature: Fixed Polling Interval

#### What

A polling task polls every `base_polling_interval` (5s) for as long as it runs. The interval
does not adapt to how often state changes. After a failed poll the task backs off
`base_polling_interval * 2^errors`, capped at `max_polling_interval` (30s), and gives up after
five consecutive failures (§3.3).

#### Why

An adaptive interval would need real per-task change tracking for a path that exists only while
UPnP events are blocked. An earlier adaptive scheme only ever sped up: it recomputed the
interval only when a poll saw a change, always passing "now" as the last-change time, so every
change halved the interval toward a 2s floor and the "back off when idle" branch could never
run. A fixed interval is predictable, and 5s is responsive enough for a fallback.

#### How

`PollingTask::polling_loop` (`src/polling/scheduler.rs:130`) sleeps for the task's interval,
polls, and emits a full-state event when the polled `EventData` differs from the last one. Each
event carries `EventSource::PollingDetection { poll_interval }`, which is always the configured
interval. `test_interval_stays_fixed_across_changes` pins this: a fake poller reports a change on
every poll, and every event must arrive at, and report, the configured interval.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Fixed interval | Adaptive interval with real last-change tracking | Simpler and predictable. Polling is only a fallback |
| `max_polling_interval` caps the error backoff | Uncapped exponential backoff | Recovery is noticed within 30s once a speaker answers again |

### 4.4 Feature: Per-Service Polling

#### What

Polling reads each service's state through the same sonos-api State type a UPnP event produces,
so a polled update and an evented one are interchangeable downstream.

#### Why

Different services have different state structures and Get operations. Delegating to sonos-api's
`state::poll()` per service keeps the SOAP details in one place and guarantees parity with
`into_state()` on the UPnP path.

#### How

`DeviceStatePoller` (`src/polling/strategies.rs:30`) is a crate-private enum:

```rust
pub(crate) enum DeviceStatePoller {
    /// Polls real speakers over SOAP.
    Sonos(SonosClient),
    /// Answers every poll from a closure, with no network I/O.
    #[cfg(test)]
    Fake(FakePoll),
}

impl DeviceStatePoller {
    pub(crate) async fn poll(&self, pair: &SpeakerServicePair) -> PollingResult<EventData>;
}
```

`poll_sonos` (`:55`) is one `match` over `Service` that picks the service's
`sonos_api::services::<service>::state::poll` function and wraps its result in the matching
`EventData` variant, then runs it on `tokio::task::spawn_blocking` because the SOAP client is
blocking. A panicked blocking task becomes `PollingError::TaskFailed`; an `ApiError` becomes
`PollingError::Network`.

`GroupManagement` is action-only, with no Get operations, so it returns a constant all-`None`
`GroupManagementState` without touching the network: the first poll emits one event and no
change is detected after it. The sonos-state decoder ignores GroupManagement events.

One `match` rather than a trait object per service because the set of services is the closed
`Service` enum: a missing arm is a compile error, and there is no `async fn` in a trait to
desugar. The `#[cfg(test)] Fake` variant is the test seam: scheduler tests drive a `PollingTask`
with a closure that returns scripted states and records when each poll was issued.

**Change detection is `PartialEq` on `EventData`.** The loop keeps the last polled
`EventData` and emits only when the new one is not equal. Comparing serialized JSON instead made a
`RenderingControlState` with several `other_channels` look changed on every poll, because a
`HashMap` serializes in arbitrary order.

**Observation stamping.** The polling loop captures an `Instant` immediately before
`DeviceStatePoller::poll` and passes it to `EnrichedEvent::observed_at`, so the synthetic event is
ordered by when the device was *read*, not when the response came back. Stamping on return made
a poll look one round trip newer than the state it described — seconds against a slow speaker,
enough to wrongly supersede a fresher UPnP event or local write. The capture stays below the
interval sleep: hoisting it above would backdate a legitimately newer poll into being dropped as
stale, which loses real data rather than merely mis-ordering it.

---

## 5. Data Model

### 5.1 Core Data Structures

#### `BrokerConfig`

Crate-private, `src/config.rs:9`. Production always runs on `Default`; the struct exists so tests
can pick an OS-assigned callback port and polling intervals that never fire.

```rust
pub(crate) struct BrokerConfig {
    /// Port range for the callback server; the first free port is used (default: (3400, 3500))
    pub(crate) callback_port_range: (u16, u16),
    /// How long a registration may go without a UPnP event before it polls (default: 30s)
    pub(crate) event_timeout: Duration,
    /// Fixed polling interval (default: 5s)
    pub(crate) base_polling_interval: Duration,
    /// Cap on the error backoff between failed polls (default: 30s)
    pub(crate) max_polling_interval: Duration,
    /// Maximum concurrent polling tasks (default: 50)
    pub(crate) max_concurrent_polls: usize,
    /// How long to wait for a device's first event before calling it firewalled (default: 15s)
    pub(crate) firewall_event_wait_timeout: Duration,
    /// Maximum registrations (default: 1000)
    pub(crate) max_registrations: usize,
    /// The renewal loop sleeps at most `renewal_threshold / 2` (default: 300s, so 150s). When
    /// renewal falls due is set by each subscription's grant, not by this
    pub(crate) renewal_threshold: Duration,
}
```

**Lifecycle**: built by `Default` (or a test's struct update over it), consumed by
`EventBroker::with_config`, which hands each value to the component that uses it. It is not
stored on the broker.

#### `EventData`

```rust
// src/events/types.rs:106
#[derive(Debug, Clone, PartialEq)]
pub enum EventData {
    AVTransport(AVTransportState),
    RenderingControl(RenderingControlState),
    ZoneGroupTopology(ZoneGroupTopologyState),
    GroupManagement(GroupManagementState),
    GroupRenderingControl(GroupRenderingControlState),
}
```

Each variant carries a *state* struct from `sonos-api`, not a raw event, so a UPnP NOTIFY and a
poll response converge on the same shape before they reach a consumer. `PartialEq` is what the
polling loop's change detection compares (§4.4).

**Lifecycle**:
1. **Creation**: Parsed from UPnP XML (`into_state()`) or returned by a poll (`state::poll()`)
2. **Mutation**: Never mutated after creation
3. **Destruction**: Dropped after consumer processes the event

### 5.2 State Transitions

```
┌─────────────┐   register()    ┌─────────────┐
│ Unregistered│────────────────▶│  Registered │
└─────────────┘                 └──────┬──────┘
                                       │
      ┌─────────────────────────┬──────┴──────┬─────────────────────┐
      │                         │             │                     │
      ▼                         ▼             ▼                     ▼
┌───────────┐            ┌───────────┐  ┌───────────┐        ┌───────────┐
│ UPnP Only │            │  Polling  │  │   Both    │        │  Failed   │
│(Accessible)│            │   Only    │  │(Switching)│        │           │
└─────┬─────┘            └─────┬─────┘  └─────┬─────┘        └─────┬─────┘
      │                         │             │                     │
      │ timeout                 │ event       │                     │
      │                         │ received    │                     │
      └─────────────────────────┴──────┬──────┴─────────────────────┘
                                       │
                                       ▼
                              ┌─────────────────┐
                              │   unregister()  │
                              └─────────────────┘
```

**Invariants per state**:
- **Unregistered**: No registry entry, no subscription, no polling, SID not in EventRouter
- **Registered/UPnP Only**: Active UPnP subscription, no polling task, EventDetector
  `polling_reason == None`. **Exactly one SID per registration is in the EventRouter.**
  A resubscribe (see 3.1) keeps this: it registers the new SID and unregisters the old one in
  the same critical section that swaps the subscription.
  A repeat `register_speaker_service` for an already-registered pair returns the existing
  registration without subscribing again, so it cannot add a second SID and orphan the
  first (see 3.1).
- **Registered/Polling Only**: Active polling task. Two sub-cases, which differ in
  whether the fallback is reversible:
  - *Reversible* (UPnP subscription exists, events merely stopped or the firewall was
    detected as blocking): the registration has an EventDetector entry with
    `polling_reason == Some(reason)`, and a resumed UPnP event stops polling.
  - *Irreversible* (subscription creation failed): there is **no** EventDetector entry at
    all, so no `polling_reason` exists and polling continues until the registration is
    unregistered. No UPnP event can arrive to end it, which is exactly why this path skips
    detector registration.
- **Registered/Both**: Transitioning states, temporary condition
- **Failed**: Registration exists but no event source active (a polling task gave up after five
  consecutive errors, or a polling start is backing off on a full cap)

The UPnP-Only ↔ Polling transition is bidirectional for the reversible sub-case only,
and is driven entirely by `EventDetector::record_event`; see "Polling Fallback
Lifecycle" in 3.2.

**Unregistration ordering** (`EventBroker::unregister_speaker_service`, `src/broker.rs:562`):
the UPnP subscription ID must be read *before* `remove_subscription()` drops the subscription,
because it is needed to call `EventRouter::unregister()`. `unregister_speaker_service` reads it
and passes it to `teardown_registration` (`src/broker.rs:662`), which stops polling, removes the
subscription (UNSUBSCRIBE on the blocking pool), releases the SID from the router
unconditionally, drops the detector entry and finally the registry entry. Skipping the router
release leaks the SID in the router's active set for the process lifetime.

---

## 6. Integration Points

### 6.1 Dependencies (Upstream)

| Crate | Purpose | Why This Dependency |
|-------|---------|---------------------|
| `callback-server` | HTTP server for UPnP callbacks and per-device firewall detection | Keeps HTTP and NOTIFY validation out of this crate |
| `sonos-api` | GENA subscriptions, event parsing, per-service `state::poll` and the State types | Type-safe Sonos API, shared with consumers |
| `tokio` | Async runtime | Background tasks, unbounded channels, `RwLock`/`Notify`, `JoinSet`, `spawn_blocking`, timers. The workspace feature set; tests add `net` and `io-util` as dev-dependencies for a raw-socket NOTIFY |
| `thiserror` | Error derives | Five error enums (§7.1) |
| `tracing` | Logging | Visibility into subscription and polling lifecycle |

`soap-client` is reached only indirectly, through `sonos-api`. There is no concurrent-map or
lock-free-structure dependency: every shared structure here is a `std` collection behind a
`tokio::sync::RwLock` or a `std::sync::Mutex` that is never held across an await.

### 6.2 Dependents (Downstream)

| Crate | How It Uses Us | API Stability Notes |
|-------|---------------|---------------------|
| `sonos-event-manager` | Owns the `EventBroker` in its worker; registers and unregisters pairs and forwards `EventIterator` events | The only caller of the broker API |
| `sonos-state` | Decodes `EnrichedEvent`/`EventData`; its tests build events with `EnrichedEvent::observed_at` and `RegistrationId::new` and import state types from `sonos_stream::events` | Changes coordinated in the workspace |

### 6.3 External Systems

```
┌─────────────────┐         ┌─────────────────┐
│  sonos-stream   │◀───────▶│  Sonos Device   │
│                 │  HTTP   │   (UPnP/SOAP)   │
└─────────────────┘  :1400  └─────────────────┘
        │
        │ Listens on
        │ :3400-3500
        ▼
┌─────────────────┐
│ callback-server │
│ (HTTP Server)   │
└─────────────────┘
```

**Protocol**: UPnP/SOAP over HTTP (port 1400 for Sonos, first free port in 3400-3500 for callbacks)

**Authentication**: None (UPnP is designed for local networks)

**Error handling**: Network errors trigger polling fallback; device errors logged but not fatal

**Retry strategy**: UPnP subscriptions auto-renew, and a subscription the device has dropped
(RENEW answered 412, or already expired) is resubscribed; polling uses exponential backoff on errors

---

## 7. Error Handling

### 7.1 Error Types

Five enums in `src/error.rs`, none of them `#[non_exhaustive]`. Three are public and re-exported
at the crate root; `BrokerError` (`:5`) is the type every public method returns and absorbs the
other two through `#[from]`:

```rust
// src/error.rs:5
pub enum BrokerError {
    Registry(#[from] RegistryError),
    Polling(#[from] PollingError),
    CallbackServer(String),      // no port in range could be bound, or no local IP found
    EventIteratorTaken,          // event_iterator() called twice
}

// src/error.rs:21
pub enum RegistryError {
    NotFound(RegistrationId),                  // unregister of an unknown ID
    RegistryFull { max_registrations: usize },
}

// src/error.rs:31
pub enum PollingError {
    Network(String),                           // the poll's SOAP call failed
    TaskFailed(String),                        // the blocking poll or the polling loop panicked
    TooManyTasks { max_concurrent_tasks: usize },
}

// src/error.rs:44 — crate-private
pub(crate) enum SubscriptionError {
    CreationFailed(String),
    RenewalFailed(String),
    UnsubscribeFailed(String),
    NotFound,
}

// src/error.rs:60 — crate-private
pub(crate) enum EventProcessingError {
    Parsing(String),
    UnknownSubscription(String),
    ChannelClosed,
}
```

Every variant is constructed somewhere; a variant nothing builds is deleted rather than kept for
completeness. `SubscriptionError` and `EventProcessingError` never cross the public API: a failed
SUBSCRIBE becomes a polling fallback, and a failed event is logged and dropped. The `*Result<T>`
aliases are crate-private.

### 7.2 Error Philosophy

| Principle | Implementation | Rationale |
|-----------|---------------|-----------|
| Graceful degradation | Polling fallback on event failures | Continuous operation preferred over failure |
| Transparent to consumers | Errors handled internally where possible | Consumer code stays simple |
| Detailed logging | All errors logged with context | Post-mortem debugging possible |
| Typed error hierarchy | Nested error enums with `#[from]` | Clear error origin tracing |

### 7.3 Error Recovery

| Error | Recoverable | Recovery Strategy |
|-------|-------------|-------------------|
| `SubscriptionError::CreationFailed` | Yes | Automatic polling fallback |
| `SubscriptionError::RenewalFailed` | Yes | 412 or expired: resubscribe. Otherwise retried after a backoff (2 s doubling to 150 s) |
| `PollingError::Network` | Yes | Exponential backoff; the task gives up after 5 consecutive failures |
| `PollingError::TooManyTasks` | Yes | At registration: returned as `BrokerError::Polling` and the registration removed. On a fallback start: retried after `polling_retry_backoff` |
| `BrokerError::CallbackServer` | No | `EventBroker::new` fails; the worker logs it and delivers no events |
| `EventProcessingError::Parsing` | Yes | Log at `warn`, drop the event, continue |
| `EventProcessingError::UnknownSubscription` | Yes | Log at `debug`, drop the event (a subscription just removed) |

---

## 8. Testing Strategy

### 8.1 Testing Philosophy

```
                    ┌───────────────────┐
                    │  Integration/E2E  │  Through sonos-sdk and sonos-cli with real devices
                    └─────────┬─────────┘
              ┌───────────────┴───────────────┐
              │       Component Tests         │  Real broker + scripted speaker on 127.0.0.1:1400
              └───────────────┬───────────────┘
    ┌─────────────────────────┴─────────────────────────┐
    │                   Unit Tests                       │  Inline #[cfg(test)] modules
    └────────────────────────────────────────────────────┘
```

### 8.2 Unit Tests

**Location**: inline `#[cfg(test)]` modules in each source file — 39 tests in total (5
`#[test]`, 34 `#[tokio::test]`). There is no `tests/` directory and there are no examples.
Heaviest: `src/broker.rs` (11), `src/polling/scheduler.rs` (10),
`src/subscription/manager.rs` (5), `src/subscription/event_detector.rs` (5), `src/registry.rs` (4).

**What to test**:
- [x] Registration duplicate detection and capacity (`src/registry.rs`)
- [x] Polling interval stays fixed across changes (`src/polling/scheduler.rs`)
- [x] GroupManagement polling is stable and offline (`src/polling/strategies.rs`)
- [x] Observation stamping: a UPnP event carries its arrival instant
      (`test_enriched_event_carries_arrival_instant_not_processing_instant`), a poll carries the
      instant its request was issued (`test_polling_event_observed_before_its_request`,
      `test_polling_event_does_not_supersede_a_fresher_observation`,
      `test_newer_polling_event_still_supersedes`)
- [x] Polling fallback lifecycle, all offline (see 3.2). One test per production call
      site, each verified to fail when that call site is deleted:
  - `events::processor::tests::test_processor_records_event_with_detector` — the
    processor reports event liveness, so a healthy registration is never declared
    timed out
  - `subscription::event_detector::tests::test_stop_emitted_when_events_resume_during_polling`
    — `PollingAction::Stop` is emitted exactly once when events resume
  - `broker::tests::test_unregister_releases_router_sid` — unregistration removes
    the SID from the EventRouter
  - `broker::tests::test_eager_polling_is_recorded_with_detector` — firewall-driven
    polling is recorded, so a later event can stop it
  - `broker::tests::test_stale_start_does_not_spawn_polling_task` — a `Start` whose
    registration has been unregistered is dropped rather than spawning an unstoppable
    poller
  - `broker::tests::test_failed_start_clears_polling_marker` — a failed `Start` clears
    the marker so timeout detection is not suppressed forever
  - `subscription::event_detector::tests::test_failed_polling_start_backs_off_before_asking_again`
    and `test_polling_retry_backoff_doubles_up_to_the_cap` — a failed start is not re-requested
    on the next sweep
- [x] Shutdown promptness, all offline (RFC 5737 TEST-NET-3 addresses; each verified to fail
      with its fix reverted):
  - `polling::scheduler::tests::test_stop_polling_does_not_hold_lock_across_shutdown` —
    a concurrent `start_polling`/`is_polling` completes while a slow shutdown is in flight;
    asserts `!stopper.is_finished()` first, so it cannot pass vacuously by the shutdown
    having already completed
  - `polling::scheduler::tests::test_shutdown_interrupts_pending_sleep` — a stop cuts
    short a 60s interval sleep instead of waiting it out
  - `polling::scheduler::tests::test_shutdown_interrupts_error_backoff` — a stop also
    cuts short the *error-backoff* sleep, which is the longest of the two and therefore the
    one that matters most. Distinct from the previous test: removing only the backoff guard
    leaves that one passing. Timing-sensitive by nature (it distinguishes "returns at once"
    from "waits ~9s" with a 6s bound), so the timings carry margin on both sides.
  - `polling::scheduler::tests::test_shutdown_signal_wakes_a_later_sleep` — a stop requested
    while no sleep is parked is still observed by the next sleep, which pins `notify_one` over
    `notify_waiters`
- [x] Teardown by drop (§3.4):
  - `polling::scheduler::tests::test_dropped_task_stops_polling` — dropping a `PollingTask`
    ends its loop
  - `broker::tests::test_drop_unsubscribes_and_stops_tasks` — dropping a broker with a live
    subscription ends the `EventIterator` and sends the UNSUBSCRIBE
  - callback-server's `test_drop_stops_timeout_monitor` and `test_drop_shuts_the_server_down`
    cover the other two `Drop`s
- [x] Against a scripted speaker on `127.0.0.1:1400` (skipped, with a message, when the port is
      taken; tests that bind it hold `SPEAKER_PORT_LOCK`). Each verified to fail with its
      mechanism reverted:
  - `broker::tests::test_duplicate_registration_does_not_resubscribe` — a duplicate returns the
    existing ID and the speaker sees one SUBSCRIBE; a second service on the same speaker is a
    new registration
  - `broker::tests::test_stalled_subscribe_does_not_block_notify_intake` — a SUBSCRIBE that
    never answers does not stop the callback server answering a NOTIFY (§3.1)
  - `subscription::manager::tests::test_renewal_failure_action` — 412 and expiry resubscribe;
    other failures, and a longer number such as `HTTP 4120`, retry
  - `subscription::manager::tests::test_renewal_412_resubscribes_and_swaps_sid` — a RENEW
    answered 412 leads `check_renewals` to SUBSCRIBE again; the registration maps to the new
    SID, `get_subscription_by_sid` no longer finds the old one, the router forwards the new SID
    and not the old, and the old SID is UNSUBSCRIBEd. The fake speaker grants 2 s and the test
    waits 1.1 s, past half the grant but short of expiry, so the RENEW is resubscribed on its
    412 rather than on expiry
  - `subscription::manager::tests::test_resubscribe_after_removal_cancels_new_subscription` —
    the compare-and-swap: a resubscribe whose registration was removed mid-flight cancels the
    new SID instead of storing it; also pins that `remove_subscription` releases its SID from
    the router

- [x] Renewal scheduling. Each verified to fail with its mechanism reverted:
  - `broker::tests::test_renewal_check_wait` — the loop sleeps until the earliest due time,
    no less than `RENEWAL_CHECK_FLOOR` (so an overdue subscription cannot make it spin) and no
    more than the ceiling; a ceiling below the floor does not panic
  - `subscription::manager::tests::test_retry_backoff` — the retry wait doubles from 2 s and
    caps at 150 s
  - `subscription::manager::tests::test_failed_renewal_backs_off_before_retrying` — a RENEW
    answered 500 is not resent by an immediate second check, and `next_renewal_due_in` reports
    the remaining backoff rather than zero. Fails if `check_renewals` ignores the backoff, if
    `next_renewal_due_in` ignores it, or if the failure is not recorded
  - `broker::tests::test_renewal_loop_renews_short_grant_before_expiry` — a real broker and a
    fake speaker that grants 6 s: the first RENEW arrives between 2.5 s and 6 s after the
    SUBSCRIBE. Fails if renewal is due at once (a fixed 300 s margin), if the loop sleeps a
    fixed interval, or if a new subscription does not wake it

`src/fake_speaker.rs` (test-only) holds the scripted `FakeSpeaker` these tests share; its first
grant and its answer to a RENEW (`412`, `500`, or a fresh grant) are set per test. Tests that
register with a live speaker unregister before releasing the port lock: a dropped broker sends
its UNSUBSCRIBEs only as the runtime reaps its tasks, possibly to the next test's speaker.

**Mutation-testing note.** These guards are only meaningful because they drive the real
call sites. A test that exercises a thin extracted helper directly can pass with the
production call to that helper deleted. When adding coverage here, delete the call site and
confirm the test actually fails.

**Example** (`src/registry.rs:162`, abridged):
```rust
#[tokio::test]
async fn test_register_reports_duplicate_only_for_repeats() {
    let registry = SpeakerServiceRegistry::new(100);
    let ip: IpAddr = "203.0.113.50".parse().unwrap();
    let service = sonos_api::Service::AVTransport;

    let (first_id, first_was_duplicate) = registry.register(ip, service).await.unwrap();
    assert!(!first_was_duplicate);

    let (second_id, second_was_duplicate) = registry.register(ip, service).await.unwrap();
    assert!(second_was_duplicate);
    assert_eq!(first_id, second_id);
    assert_eq!(registry.count_for_speaker(ip).await, 1);
}
```

### 8.3 Integration Tests

There are none in this crate. End-to-end behaviour against real speakers is exercised through
`sonos-sdk` and the `sonos-cli` application, which drive this crate via sonos-event-manager.

### 8.4 Test Fixtures & Mocks

| Dependency | Mock Strategy | Location |
|------------|--------------|----------|
| Speaker GENA endpoint | `FakeSpeaker`, a scripted HTTP responder on `127.0.0.1:1400` | `src/fake_speaker.rs` |
| Speaker that never answers | `StallingSpeaker`, accepts and holds the connection | `src/broker.rs` tests |
| Polling | `DeviceStatePoller::Fake`, a closure returning scripted `EventData` | `src/polling/strategies.rs` |
| `CallbackServer` | Real server on an OS-assigned port (`free_port_range`) | `src/broker.rs` tests |
| Unreachable speaker | RFC 5737 TEST-NET-3 addresses (`203.0.113.x`) | Throughout |
| `ManagedSubscription` | Only `FakeSpeaker` can produce one | Logic that would otherwise need one is extracted into associated functions taking their collaborators explicitly — `teardown_registration`, `handle_polling_request`, `activate_eager_polling` (`src/broker.rs`) — so it can be unit-tested with no network |

---

## 9. Performance

### 9.1 Performance Goals

| Metric | Target | Rationale |
|--------|--------|-----------|
| Event latency (UPnP) | <100ms from device to consumer | Real-time responsiveness |
| Event latency (polling) | base_interval + processing time | Fallback only |
| Memory per registration | <10KB | Support 1000+ registrations |
| Concurrent polling tasks | 50 | Balance device load and responsiveness |

### 9.2 Critical Paths

1. **UPnP Event Processing** (`src/events/processor.rs:62-176`)
   - **Complexity**: O(subscriptions) for the SID lookup (a scan of the map's values), O(n) for
     XML parsing
   - **Bottleneck**: XML parsing of large metadata
   - **Optimization**: Uses sonos-api's event framework

2. **Registry Lookup** (`src/registry.rs:90-153`)
   - **Complexity**: O(1) HashMap lookup in either direction
   - **Bottleneck**: Write lock contention under high registration churn
   - **Optimization**: Both directions live under one lock, so they never disagree

### 9.3 Resource Management

| Resource | Acquisition | Release | Pooling |
|----------|-------------|---------|---------|
| HTTP connections | Via SonosClient singleton | On request completion | Yes - shared soap-client |
| UPnP subscriptions | On registration | On unregistration; on broker drop via `ManagedSubscription`'s `Drop` | No - per-registration |
| EventRouter SIDs | On subscription creation | On unregistration (`EventRouter::unregister`) | No - per-subscription |
| Polling tasks | On fallback trigger | On `PollingAction::Stop` (events resumed), unregistration, giving up after errors, or drop | No - per-registration |
| Background tasks | On broker creation | Aborted on broker drop | No - four per broker |
| Event channel | On broker creation | Closed when the broker drops and its tasks are reaped | No - single channel |

---

## 10. Security Considerations

### 10.1 Threat Model

| Threat | Likelihood | Impact | Mitigation |
|--------|------------|--------|------------|
| Malicious UPnP events | Low | Medium | The router forwards only registered SIDs; the processor drops SIDs it has no subscription for |
| Network sniffing | Medium | Low | UPnP is unencrypted by design; local network only |
| Denial of service | Low | Medium | Polling task cap; callback-server's body cap and bounded pending buffer |
| Resource exhaustion | Low | Medium | Max registrations limit; polling task limits |

### 10.2 Sensitive Data

| Data Type | Sensitivity | Protection |
|-----------|-------------|------------|
| Device IPs | Low | Logged for debugging only |
| Track metadata | Low | Passed through, not stored |
| Subscription IDs | Low | Internal identifiers only |

### 10.3 Input Validation

| Input Source | Validation | Location |
|--------------|------------|----------|
| UPnP XML | Subscription ID must match a live subscription; unknown SIDs are dropped | `src/events/processor.rs:96-118` |
| Registration requests | Registry capacity, duplicate detection, service enum | `src/registry.rs:90-113`, `src/broker.rs:428` |

---

## 11. Observability

### 11.1 Logging

| Level | What's Logged | Example |
|-------|--------------|---------|
| `error` | Lost updates with no automatic recovery | "failed to start polling; events for this service are lost until it recovers" (first failure of a run), "too many consecutive polling errors, stopping polling" |
| `warn` | Recoverable issues worth a user's attention | "speaker dropped its event subscription; resubscribed", once per resubscribe, with ip, service, old and new SID; "speaker is not on any local subnet", once per speaker; "failed to process UPnP event; update dropped". An ordinary failed renewal, and a failed resubscribe, stay at `debug`: both are retried after a backoff and polling covers the gap |
| `info` | Real fallbacks | "UPnP subscription failed; falling back to polling", "UPnP events unavailable; polling instead" |
| `debug` | Detailed state transitions | Registration, polling start/stop on event timeout (this cycles for idle services), renewals |
| `trace` | Per-event detail | Event routing, polled state changes |

There is no statistics API. Every lifecycle transition is logged with its registration ID,
speaker IP and service, which is what debugging has needed; counters nobody read cost locks on
the hot path.

---

## 12. Configuration

There is no public configuration. `EventBroker::new()` always uses `BrokerConfig::default()`
(§5.1):

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `callback_port_range` | `(u16, u16)` | `(3400, 3500)` | Port range for callback server |
| `event_timeout` | `Duration` | `30s` | Time without an event before polling |
| `base_polling_interval` | `Duration` | `5s` | Polling interval (fixed) |
| `max_polling_interval` | `Duration` | `30s` | Cap on the error backoff |
| `max_concurrent_polls` | `usize` | `50` | Maximum simultaneous polling tasks |
| `firewall_event_wait_timeout` | `Duration` | `15s` | Time to wait for a device's first event |
| `max_registrations` | `usize` | `1000` | Maximum speaker/service pairs |
| `renewal_threshold` | `Duration` | `300s` | Twice the renewal loop's longest sleep |

The struct stays because tests need an OS-assigned callback port (fixed ranges raced between
concurrent test runs) and polling intervals long enough that a fallback task never polls. Fixed
constants elsewhere: `RENEWAL_CHECK_FLOOR` (2 s), `RETRY_BACKOFF_BASE`/`RETRY_BACKOFF_MAX`
(2 s/150 s), `MAX_POLLING_RETRY_BACKOFF` (600 s), `MAX_CONSECUTIVE_ERRORS` (5).

---

## 13. Migration & Compatibility

### 13.1 API Stability

| API | Stability | Notes |
|-----|-----------|-------|
| `EventBroker::new()` | Stable | Async constructor, no arguments |
| `EventBroker::register_speaker_service()` | Stable | Returns the `RegistrationId`; a duplicate pair returns the existing one |
| `EventBroker::unregister_speaker_service()` | Stable | Returns `()` |
| `EventBroker::event_iterator()` | Stable | Can only be called once |
| `EventIterator::next_async()` | Stable | The only way to receive |
| `EnrichedEvent` | Stable | All fields public; `observed_at` is the only constructor |
| `EventData` | Evolving | New variants may be added |

### 13.2 Breaking Changes

**Policy**: Internal crate follows workspace versioning. Changes coordinated with
sonos-event-manager and sonos-state, its only dependents.

**Current deprecations**: None

### 13.3 Version History

| Version | Changes | Migration Guide |
|---------|---------|-----------------|
| `0.1.0` | Initial release | N/A |

---

## 14. Known Limitations

### 14.1 Current Limitations

| Limitation | Impact | Workaround | Planned Fix |
|------------|--------|------------|-------------|
| GroupManagement polling returns a constant empty state | Polling never surfaces GroupManagement state | None needed — the service is action-only and `sonos-state` ignores its events | Add Get operations upstream if Sonos ever exposes them |
| Single `EventIterator` per broker | Cannot fan out events; `event_iterator()` takes the receiver and later calls fail | Wrap it in your own broadcast, as `sonos-state` does | Consider multi-consumer support |
| Blocking SOAP client | Occupies a blocking-pool thread per poll and per SUBSCRIBE/RENEW/UNSUBSCRIBE | Every poll and every `SubscriptionManager` call wraps it in `tokio::task::spawn_blocking` | Migrate to an async SOAP client |
| Dropping the broker with live subscriptions | Each `ManagedSubscription::drop` sends a blocking UNSUBSCRIBE on a runtime thread | Unregister every registration first, as the event-manager worker does | None planned; the drop path is a backstop |
| **One callback URL for all subscriptions** | A household spanning genuinely different subnets gets a URL only one half can reach; the rest logs a warning and falls back to polling | Polling still delivers state, just less promptly | **Named follow-up**: per-subscription callback URL. `SubscriptionManager::callback_url` is a single `String`, so this needs a signature change from `create_subscription` down. `CallbackServer::local_ip_for_speaker` is the piece to consume. Moot on the current dev network (one flat /22), but multi-subnet households are **not** supported today. |

### 14.2 Technical Debt

| Debt Item | Location | Severity | Remediation Plan |
|-----------|----------|----------|------------------|
| SID lookup scans every subscription | `SubscriptionManager::get_subscription_by_sid` | Low | Index by SID if households ever hold hundreds of subscriptions |
| A polling task that gave up leaves its registration with no event source | `src/polling/scheduler.rs:224` | Low | Restart polling after a delay, or surface it to the consumer |

---

## 15. Future Considerations

### 15.1 Planned Enhancements

| Enhancement | Priority | Rationale | Dependencies |
|-------------|----------|-----------|--------------|
| Async SOAP client | P1 | Eliminate blocking calls | sonos-api changes |
| Multi-consumer iterator | P2 | Fan-out to multiple processors | Architecture change |
| Connection health monitoring | P2 | Proactive reconnection | callback-server changes |

### 15.2 Open Questions

- [ ] **Should `EventIterator` support cloning?** Currently single-consumer only — `event_iterator()` takes the receiver out of the broker. Fan-out would need an internal broadcast, of the shape `sonos-state` already implements for its own consumers (see [sonos-state.md](sonos-state.md) §4.1b).
- [ ] **How to handle device disappearance?** Currently registration persists. Should we auto-unregister after extended failures?

---

## Appendix

### A. Glossary

| Term | Definition |
|------|------------|
| **Registration** | A speaker IP + service type combination tracked by the broker |
| **Enriched Event** | Raw event data combined with context (source, observation instant, registration ID) |
| **Proactive Detection** | Determining firewall status before events timeout |

### B. References

- [UPnP Device Architecture 2.0](http://upnp.org/specs/arch/UPnP-arch-DeviceArchitecture-v2.0.pdf)
- [Sonos API Documentation (unofficial)](https://github.com/SoCo/SoCo/wiki)
- [callback-server specification](callback-server.md)
- [sonos-api specification](sonos-api.md)
- [sonos-event-manager specification](sonos-event-manager.md) — the crate that reference-counts registrations on top of this one
