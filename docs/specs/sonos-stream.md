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
| P1 | Complete event enrichment | Every event includes full context (source, speaker, service, timestamp) |
| P2 | Comprehensive statistics | Expose operational metrics for debugging and monitoring |

### 1.3 Non-Goals

- **Direct end-user API**: This is an internal crate for sonos-state, not for direct consumption
- **State management**: Only provides raw events; sonos-state handles state aggregation
- **Device control**: This crate only receives events; sonos-api handles device commands
- **Device discovery**: Relies on sonos-discovery for finding devices

### 1.4 Success Criteria

- [x] Events arrive within 100ms when UPnP is available
- [x] Firewall blocking detected within 15 seconds (configurable)
- [x] Seamless fallback to polling with no event loss
- [x] Memory usage remains stable under continuous operation
- [x] All events include source attribution (UPnP vs polling)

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
│  ┌────────────────┐  ┌────────────────┐  ┌────────────────────────────┐ │
│  │ callback-server│  │   sonos-api    │  │    sonos-discovery         │ │
│  │ (HTTP Events)  │  │ (SOAP/UPnP)    │  │    (Device Finding)        │ │
│  └────────────────┘  └────────────────┘  └────────────────────────────┘ │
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
├── config.rs                 # BrokerConfig - all configuration options
├── error.rs                  # Error types hierarchy
├── registry.rs               # Speaker/service registration with dedup
├── fake_speaker.rs           # Test-only scripted speaker on 127.0.0.1:1400
├── events/
│   ├── mod.rs                # Module exports
│   ├── types.rs              # EnrichedEvent and EventData definitions
│   ├── processor.rs          # UPnP XML parsing and event enrichment
│   └── iterator.rs           # Sync/async event consumption interfaces
├── subscription/
│   ├── mod.rs                # Module exports
│   ├── manager.rs            # UPnP subscription lifecycle management
│   └── event_detector.rs     # Event timeout detection
└── polling/
    ├── mod.rs                # Module exports
    ├── scheduler.rs          # Polling task management
    └── strategies.rs         # Service-specific polling implementations
```

| Module | Responsibility | Visibility |
|--------|---------------|------------|
| `broker` | Main orchestration and lifecycle management | `pub` |
| `config` | Configuration types and validation | `pub` |
| `error` | Error type definitions | `pub` |
| `registry` | Thread-safe speaker/service registration | `pub(crate)` primarily |
| `events` | Event types, processing, and iteration | `pub` |
| `subscription` | UPnP subscription management | `pub(crate)` |
| `polling` | Fallback polling system | `pub(crate)` |

### 2.3 Key Types

#### `EventBroker`

```rust
pub struct EventBroker {
    registry: Arc<SpeakerServiceRegistry>,
    subscription_manager: Arc<SubscriptionManager>,
    event_processor: Arc<EventProcessor>,
    callback_server: Arc<CallbackServer>,
    firewall_coordinator: Option<Arc<FirewallDetectionCoordinator>>,
    event_detector: Arc<EventDetector>,
    polling_scheduler: Arc<PollingScheduler>,
    event_sender: mpsc::UnboundedSender<EnrichedEvent>,
    event_receiver: Option<mpsc::UnboundedReceiver<EnrichedEvent>>,
    config: BrokerConfig,
    shutdown_signal: Arc<AtomicBool>,
    background_tasks: Vec<tokio::task::JoinHandle<()>>,
    // ...
}
```

**Purpose**: Central coordinator that manages all event streaming components and provides the public API.

**Invariants**:
- Only one `EventIterator` can be created per broker instance
- All background tasks are tracked for graceful shutdown
- Registry, subscription manager, and polling scheduler remain synchronized

**Ownership**: Created by sonos-state's `StateManager`, owned for the duration of the application.

#### `EnrichedEvent`

```rust
pub struct EnrichedEvent {
    pub registration_id: RegistrationId,
    pub speaker_ip: IpAddr,
    pub service: Service,
    pub event_source: EventSource,
    pub timestamp: SystemTime,
    pub observed_at: Instant,
    pub event_data: EventData,
}
```

**Purpose**: Unified event structure that combines raw event data with full context.

**Invariants**:
- `registration_id` always maps to a valid registration in the registry
- `timestamp` reflects when the event was constructed, not when it occurred on the device.
  Display and logging only — it is a `SystemTime` and can step backwards under NTP correction,
  so it must never be used to order two events
- `observed_at` is the monotonic instant the values were *observed*, and is what consumers order
  writes by. For a UPnP NOTIFY it is the arrival instant at the callback server, threaded down
  from `NotificationPayload::received_at`; a buffered event replayed after late SID registration
  keeps its original arrival instant. For a poll it is the instant the poll *request* was issued,
  captured by the polling loop before `poll_device_state` — a poll response describes the device
  as of the request, exactly like `fetch()`. See [sonos-state.md](./sonos-state.md) §4.1a for the ordering rule
  these stamps feed
- `event_source` accurately identifies whether this came from UPnP or polling

**Construction**: `EnrichedEvent::new` stamps `observed_at` as "now" and is correct only when
construction and observation coincide — no production path in this crate qualifies, since both
sources observe before they construct. `EnrichedEvent::observed_at` takes the instant explicitly
and is what both the UPnP and polling paths use.

**Ownership**: Created by EventProcessor, passed through channels, consumed by sonos-state.

#### `RegistrationId`

```rust
pub struct RegistrationId(u64);
```

**Purpose**: Unique identifier for a speaker/service registration, enabling efficient lookups and deduplication.

**Invariants**:
- IDs are monotonically increasing and never reused within a broker lifetime
- Zero is never used as a valid ID (starts at 1)

---

## 3. Code Flow

### 3.1 Primary Flow: Event Registration and Processing

```
┌─────────────────┐     ┌─────────────────┐     ┌─────────────────┐
│   User Code     │────▶│  EventBroker    │────▶│    Registry     │
│ (sonos-state)   │     │                 │     │                 │
└─────────────────┘     └────────┬────────┘     └─────────────────┘
                                 │
         ┌───────────────────────┼───────────────────────┐
         │                       │                       │
         ▼                       ▼                       ▼
┌─────────────────┐     ┌─────────────────┐     ┌─────────────────┐
│ Subscription    │     │   Firewall      │     │   Polling       │
│   Manager       │     │  Coordinator    │     │  Scheduler      │
│ manager.rs:163  │     │ broker.rs:627   │     │ scheduler.rs:467│
└────────┬────────┘     └────────┬────────┘     └────────┬────────┘
         │                       │                       │
         └───────────────────────┼───────────────────────┘
                                 ▼
                        ┌─────────────────┐
                        │ EventProcessor  │
                        │ processor.rs:65 │
                        └────────┬────────┘
                                 ▼
                        ┌─────────────────┐
                        │ EventIterator   │
                        │ iterator.rs:53  │
                        └─────────────────┘
```

**Step-by-step**:

1. **Registration** (`src/broker.rs:535`): the consumer calls `register_speaker_service()`, which:
   - Registers the speaker/service pair in the registry
   - **Returns immediately if the pair was already registered** (see below)
   - Checks if this is the first subscription for this device
   - On the first subscription, warns via `warn_if_speaker_unreachable` when the
     speaker is on no subnet we hold an address on (see below)
   - Triggers firewall detection if enabled
   - Creates a UPnP subscription via SubscriptionManager
   - Evaluates whether to start immediate polling based on firewall status

**GENA calls never run on the caller's runtime thread.** `SonosClient` is blocking `ureq`, so
`SubscriptionManager` runs every SUBSCRIBE, RENEW and UNSUBSCRIBE through
`tokio::task::spawn_blocking`, as the polling strategies already do. Run inline, one request to an
unreachable speaker held the thread for the SOAP client's full connect or read timeout. The
`sonos-event-manager` worker runs a current-thread runtime that also serves the callback server, so
that froze NOTIFY intake for every speaker. For the same reason the subscription map's lock is
released before any network call, and `check_renewals` and `shutdown` run their calls concurrently:
N unreachable subscriptions cost one timeout, not N. `test_stalled_subscribe_does_not_block_notify_intake`
holds a SUBSCRIBE open against a speaker on `127.0.0.1:1400` that never answers, and asserts the
callback server still answers a NOTIFY.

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
- a ceiling configured below the floor is raised to it rather than panicking in `clamp`.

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
a subscription added while a check is running wakes the next sleep at once. Previously the loop
ticked every 150 s against a fixed 300 s margin, so a device granting less than about 300 s could
see its subscription lapse between ticks, or renewed on every tick.

**A dead SID is replaced, not retried forever.** The renewal loop calls
`SubscriptionManager::check_renewals`, which RENEWs every subscription that is due. A speaker that has forgotten a SID (it rebooted, or the host slept past the timeout)
answers every RENEW with `412 Precondition Failed`, so retrying can never succeed; before this,
such a registration stayed on the polling fallback for the rest of the process. Now a RENEW that
fails with 412, or fails after the subscription has expired, triggers a resubscribe
(`renewal_failure_action` decides; any other failure is retried on the next check):

- the fresh SUBSCRIBE runs through `run_blocking` with no lock held;
- then, under the subscription map's write lock, the new wrapper is swapped in only if the
  registration still holds the *old* wrapper (`Arc::ptr_eq`). If it was removed or replaced while
  the SUBSCRIBE was in flight, the new SID is UNSUBSCRIBEd instead and the call reports
  `ResubscribeOutcome::Gone`;
- still under that lock, the new SID is registered with the `EventRouter` and the old one
  unregistered. The manager holds the router (`SubscriptionManager::with_event_router`) for this,
  which keeps the swap in one place instead of handing swaps back to the broker's loop. Because
  the swap happens under the map lock, a concurrent `remove_subscription` either runs first (no
  swap) or sees and releases the new SID; `remove_subscription` therefore unregisters the SID it
  actually removed, in addition to the one the broker read beforehand;
- the old wrapper is then UNSUBSCRIBEd, best-effort. That call marks it inactive before any I/O,
  so its `Drop` never sends a blocking UNSUBSCRIBE from the runtime thread;
- the new wrapper shares the old one's polling flag (so the fallback stays visible in `stats()`)
  and starts with `renewal_count` 0, since that counts renewals of one SID.

The `EventDetector` is keyed by `RegistrationId`, not SID, so nothing there changes. While the
SID was dead the detector timed the registration out and started polling; the new subscription's
initial NOTIFY reaches the processor under the new SID, `get_subscription_by_sid` resolves it to
the same registration, and `record_event` emits the `PollingAction::Stop`. A failed resubscribe
is logged at `debug` and retried once its backoff ends, because the dead SID stays in place and
its next RENEW fails the same way. Resubscribes for different registrations run concurrently; the
same registration is never resubscribed twice at once because the renewal loop awaits each
`check_renewals` before starting the next.

**Duplicate registration is idempotent, and `was_duplicate` is computed under the
registry's own lock.** `SpeakerServiceRegistry::register_reporting_duplicate` decides the
duplicate verdict inside the critical section that performs the insert, and
`register_speaker_service` returns straight away when it is `true`.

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
brand-new ones. The duplicate return reports `polling_reason: None`, because the call activated
nothing; whether the reused registration is *currently* polling is a separate question answered
by `stats()`.

**Callback URL: one authoritative source.** `subscription_callback_url()`
(`src/broker.rs:129`) returns `CallbackServer::base_url()` verbatim, and
`SubscriptionManager` is constructed from it. The broker never derives an address itself.
A second derivation here — a local-IP probe plus a hand-built `http://{ip}:{port}` — could
drift from the server's own answer, and whichever was wrong, speakers would be handed an
address they could not reach. The failure is silent: events are simply never delivered, and
the firewall detector reads that silence as a firewall and sends the device to polling.

`warn_if_speaker_unreachable` (`src/broker.rs:140`) calls
`CallbackServer::local_ip_for_speaker`, which does real subnet containment using each
interface's actual netmask. A /24 assumption would be wrong here: a flat `192.168.4.0/22`
network makes a `192.168.5.x` speaker reachable from `192.168.4.32`, and a /24 check would emit
a false warning for half the household. See
[callback-server.md](./callback-server.md) §4.5.

2. **Firewall Detection** (`src/broker.rs:627-640`): per-device firewall detection:
   - First subscription triggers proactive detection
   - Subsequent subscriptions use cached status
   - Detection runs concurrently with subscription creation

3. **Subscription Creation** (`src/subscription/manager.rs:163-190`):
   - Creates UPnP subscription using SonosClient
   - Registers subscription ID with EventRouter for event routing
   - Wraps in ManagedSubscriptionWrapper with additional context

4. **Event Arrival** (`src/events/processor.rs:65`):
   - Callback server receives UPnP NOTIFY message
   - EventProcessor looks up subscription by SID
   - **Reports liveness to the EventDetector via `record_event()`** — this is what
     keeps timeout detection honest (see 3.2)
   - Parses XML using sonos-api event framework
   - Enriches with registration context
   - Sends through unified event channel

5. **Event Consumption** (`src/events/iterator.rs:53-96`):
   - EventIterator receives from unified channel
   - Provides sync or async iteration interfaces
   - Supports filtering by registration, service, or source

### 3.2 Secondary Flow: Polling Fallback Activation

```
┌─────────────────┐     ┌─────────────────┐     ┌─────────────────┐
│   Firewall      │────▶│  EventDetector  │────▶│   Polling       │
│   Blocked       │     │                 │     │   Scheduler     │
└─────────────────┘     └─────────────────┘     └─────────────────┘
         │                                              │
         │ broker.rs:791                                │
         │                                              ▼
         │                                     ┌─────────────────┐
         │                                     │  PollingTask    │
         │                                     │scheduler.rs:105 │
         │                                     └────────┬────────┘
         │                                              │
         └──────────────────────────────────────────────┤
                                                        ▼
                                               ┌─────────────────┐
                                               │DeviceStatePoller│
                                               │strategies.rs:275│
                                               └────────┬────────┘
                                                        │
                                                        ▼
                                               ┌─────────────────┐
                                               │ EventProcessor  │
                                               │(as synthetic)   │
                                               └─────────────────┘
```

**Step-by-step**:

1. **Detection Trigger**: Firewall status triggers immediate polling decision
2. **Polling Start** (`src/polling/scheduler.rs`): PollingScheduler creates new PollingTask
3. **State Polling** (`src/polling/scheduler.rs`): PollingTask runs loop with configurable interval
4. **Change Detection** (`src/polling/strategies.rs`): Service-specific pollers detect state changes
5. **Event Generation** (`src/polling/scheduler.rs`): State changes converted to EnrichedEvents with PollingDetection source

#### Polling Fallback Lifecycle (start AND stop)

Polling fallback is a **reversible** state. The full lifecycle is driven by
`EventDetector`, which owns one `polling_reason: Option<PollingReason>` per
registration — `Some` means polling is active and a `Stop` is owed.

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
- `start_monitoring()`'s timeout sweep, on `event_timeout` elapsing → `EventTimeout`
- `mark_polling_active()`, called by the broker after an eager firewall-driven start
  → `FirewallBlocked` / `NetworkIssues`

It is deliberately *not* set for `force_polling_mode` or subscription-creation failure:
those paths never register with the detector at all, because no UPnP event can ever
arrive to stop them. Such registrations poll unconditionally until unregistered.

**Leaving polling** — `EventProcessor::process_upnp_notification` calls
`EventDetector::record_event()` for **every** UPnP notification. That call:
1. advances `last_event_time`, which is the only thing preventing the timeout sweep
   from firing on a healthy registration; and
2. if `polling_reason` is `Some`, takes it and emits `PollingRequest{Stop}`,
   carrying the original reason for diagnostics.

The broker's polling-request task handles `Stop` by calling
`PollingScheduler::stop_polling()` (which removes the task and awaits its shutdown)
and clearing the subscription's `polling_active` flag.

**Stopping is prompt, and does not block unrelated callers.** Two properties hold:

1. *Shutdown is signalled, not just flagged.* `PollingTask`'s `ShutdownSignal`
   (`src/polling/scheduler.rs:37`) is an `AtomicBool` **plus a `tokio::sync::Notify`**, and
   every sleep in the polling loop goes through `sleep_or_shutdown` (`:62`) — a `select!`
   over the sleep and that notify. Reading a bare flag only at the *top* of the loop would
   make a stop wait out the whole in-flight iteration: `current_interval` (≤5s by default), a
   full poll (several sequential SOAP calls, each with a 5s connect / 10s read timeout), and
   the error-backoff sleep capped at `max_polling_interval` (30s) — roughly 85s against an
   unreachable speaker. As written, only the in-flight poll delays shutdown. `notify_one`
   rather than `notify_waiters` is deliberate: the latter is dropped when no task is parked at
   that instant, so a stop issued mid-poll would let the *next* sleep run to completion.
2. *`stop_polling` does not hold `active_tasks` across the await.* `remove()`
   (`src/polling/scheduler.rs:522`) takes the task out of the map first, so the write guard
   would protect nothing during `shutdown().await` while blocking every other accessor:
   `start_polling`, `is_polling`, and `stats()`. `EventBroker::stats()` calls the last of
   those, so a caller merely asking for statistics would hang for the full shutdown window;
   and since polling requests are handled by a single serialized task, every queued
   `Start`/`Stop` behind it would stall too. Releasing the guard before awaiting is safe
   precisely because the map no longer references the task: no concurrent caller can observe
   or re-enter it, and a racing `start_polling` for the same registration correctly sees "not
   polling" and spawns a fresh task rather than blocking on the outgoing one.
   `shutdown_all()` (`:575`) drains under the lock and releases it before awaiting, for the
   same reason.

**Why `record_event` is load-bearing.** Both properties above depend on it being called on the
hot path, from `EventProcessor::process_notification_for_registration`
(`src/events/processor.rs:123`). Without it, every registration's `last_event_time` would stay
frozen at registration time, so *every* registration would be declared timed out after
`event_timeout` and begin polling on top of perfectly working UPnP events — and with no `Stop`
ever constructed, it would never stop.

Any future refactor that moves event handling must preserve this call.
`events::processor::tests::test_processor_records_event_with_detector` guards it by driving
`process_notification_for_registration` — the real path — with a real UPnP event body. A test
calling a thin one-line delegator instead would *not* catch the deletion; the guard is
meaningful only because it exercises the production call site.

**Failure handling.** If a requested `Start` fails, the broker calls
`clear_polling_active()`. Without that the registration would keep
`polling_reason = Some(..)` forever, permanently suppressing timeout detection and
denying it any future fallback.

**Staleness rule for queued `Start`s.** Polling requests are handled in order by a
single task, and a `Stop` can still block that task: shutdown now interrupts the loop's
sleeps promptly (see "Stopping is prompt" above), but it must still await the *in-flight
poll*, which is several sequential SOAP calls each with a 5s connect / 10s read timeout.
Against an unreachable speaker that remains seconds, not milliseconds — so the queue can
still fall behind and the staleness rule below is still required.

A `Start` queued behind such a `Stop` can therefore drain *after* its registration was
unregistered. `PollingScheduler::start_polling` validates only "already polling" and
the concurrency cap, so it would happily spawn a task for a registration that exists
nowhere — and nothing could stop it: no subscription means no UPnP event can arrive,
the detector has no entry, and `unregister_speaker_service` returns `NotFound` before
reaching the scheduler. Only `shutdown_all()` would reap it. The handler therefore
re-checks `registry.get_pair(..)` immediately before starting and drops stale requests.

### 3.3 Error Flow

```
[SOAP Error] ──▶ [PollingError::Network] ──▶ [BrokerError::Polling] ──▶ [Consumer]
[XML Parse]  ──▶ [EventProcessingError]  ──▶ [Stats Updated]         ──▶ [Logged]
[Timeout]    ──▶ [SubscriptionError]     ──▶ [Polling Activated]     ──▶ [Continues]
```

**Error handling philosophy**: Errors are categorized by recoverability. Network errors trigger fallback mechanisms rather than propagating failures. The system prioritizes continued operation over perfect accuracy.

---

## 4. Features

### 4.1 Feature: Proactive Firewall Detection

#### What

Immediately determines whether the host's firewall blocks incoming HTTP connections by integrating with callback-server's FirewallDetectionCoordinator.

#### Why

Traditional UPnP event systems wait 30+ seconds for event timeouts before discovering network issues. This wastes user time and creates poor UX. Proactive detection identifies blocked firewalls within 15 seconds of first subscription.

#### How

The system uses a per-device detection model, driven from `register_speaker_service`
(`src/broker.rs:620-640`):

```rust
// On first subscription for a device
let firewall_coordinator = Arc::new(FirewallDetectionCoordinator::new(config));
let status = coordinator.on_first_subscription(device_ip).await;
```

Detection works by:
1. Creating a UPnP subscription
2. Waiting for the first event with configurable timeout (default 15s)
3. Caching the result per-device for subsequent subscriptions

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Per-device caching | Global firewall status | Different devices may have different reachability |
| 15-second timeout | 5-second timeout | Balance between responsiveness and network latency |
| Immediate polling on blocked | Wait for user confirmation | Better UX with automatic fallback |

### 4.2 Feature: Transparent Event/Polling Switching

#### What

Consumers receive events from a single unified stream regardless of whether they came from UPnP notifications or polling. The `EventSource` enum indicates the origin.

#### Why

Applications should not need to implement separate code paths for UPnP and polling. This complexity belongs in the infrastructure layer, not the application layer.

#### How

Events from both sources flow through the same unbounded channel, created in
`EventBroker::new` (`src/broker.rs:185`):

```rust
let (event_sender, event_receiver) = mpsc::unbounded_channel();
// Both UPnP processor and polling scheduler send to event_sender
```

Event source is preserved for debugging and optimization:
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

A polling task polls every `base_polling_interval` (5s by default) for as long as it
runs. The interval does not adapt to how often state changes. After a failed poll the
task backs off `base_polling_interval * 2^errors`, capped at `max_polling_interval`, and
gives up after five consecutive failures (§3.3).

`BrokerConfig::adaptive_polling` is kept only so existing code that sets it still
compiles. It is `#[deprecated]` and has no effect. The matching `adaptive_polling`
parameters on `PollingScheduler::new` and `PollingTask::start` are ignored, and
`PollingSchedulerStats::adaptive_polling` is always `false`.

#### Why

Adaptive polling was removed because it only ever sped up. The scheduler recomputed the
interval only when a poll saw a change, and always passed "now" as the last-change
time, so every change halved the interval toward a 2s floor and the "back off when
idle" branch could never run. Once a speaker had changed a few times, it was polled at
2s for the rest of the task's life. Fixing it would mean tracking real change times per
task for a fallback path that exists only while UPnP events are blocked. A fixed
interval is predictable, and 5s is responsive enough for a fallback.

#### How

`PollingTask::polling_loop` (`src/polling/scheduler.rs`) sleeps for the task's interval,
polls, and emits a full-state event when the polled JSON differs from the last one. Each
event carries `EventSource::PollingDetection { poll_interval }`, which is always the
configured interval. `test_interval_stays_fixed_across_changes` pins this: a fake
poller reports a change on every poll, and every event must arrive at, and report, the
configured interval.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Fixed interval | Adaptive interval with real last-change tracking | Simpler and predictable. Polling is only a fallback |
| Deprecate `adaptive_polling`, keep the field | Remove it | Removing a public field is a breaking change. Removal can wait for the next minor release |
| `max_polling_interval` caps the error backoff | Uncapped exponential backoff | Recovery is noticed within 30s once a speaker answers again |

### 4.4 Feature: Service-Specific Polling Strategies

#### What

Each UPnP service type has a dedicated polling strategy that knows how to query state and detect changes.

#### Why

Different services have different state structures, APIs, and change patterns. A generic approach would miss important changes or generate false positives.

#### How

Service pollers implement the `ServicePoller` trait (`src/polling/strategies.rs:21-35`):

```rust
#[async_trait]
pub trait ServicePoller: Send + Sync {
    async fn poll_state(
        &self,
        client: &SonosClient,
        pair: &SpeakerServicePair,
    ) -> PollingResult<String>;
    fn state_to_event_data(&self, json_state: &str) -> PollingResult<EventData>;
    fn service_type(&self) -> Service;
}
```

`poll_state` returns the polled state as JSON and `state_to_event_data` turns it back into a
typed `EventData`, which is why `serde_json` is a direct dependency. All five services are
implemented — `AVTransportPoller` (`:40`), `RenderingControlPoller` (`:79`),
`ZoneGroupTopologyPoller` (`:120`), `GroupManagementPoller` (`:168`),
`GroupRenderingControlPoller` (`:199`) — and `DeviceStatePoller::new` (`:253`) registers all
five.

**Observation stamping.** The polling loop captures an `Instant` immediately before
`poll_device_state` and passes it to `EnrichedEvent::observed_at`, so the synthetic event is
ordered by when the device was *read*, not when the response came back. Stamping on return made
a poll look one round trip newer than the state it described — seconds against a slow speaker,
enough to wrongly supersede a fresher UPnP event or local write. The capture stays below the
interval sleep: hoisting it above would backdate a legitimately newer poll into being dropped as
stale, which loses real data rather than merely mis-ordering it.

---

## 5. Data Model

### 5.1 Core Data Structures

#### `BrokerConfig`

All 14 fields, `src/config.rs:14-71`:

```rust
pub struct BrokerConfig {
    /// Port range for callback server (default: (3400, 3500))
    pub callback_port_range: (u16, u16),
    /// Timeout before considering UPnP events failed (default: 30s)
    pub event_timeout: Duration,
    /// Fixed polling interval (default: 5s)
    pub base_polling_interval: Duration,
    /// Cap on the error backoff between failed polls (default: 30s)
    pub max_polling_interval: Duration,
    /// Event channel buffer size (default: 1000)
    pub event_buffer_size: usize,
    /// Maximum concurrent polling tasks (default: 50)
    pub max_concurrent_polls: usize,
    /// Enable proactive firewall detection (default: true)
    pub enable_proactive_firewall_detection: bool,
    /// Timeout for firewall detection (default: 15s)
    pub firewall_event_wait_timeout: Duration,
    /// Cache firewall status per device (default: true)
    pub enable_firewall_caching: bool,
    /// Maximum cached device firewall states (default: 100)
    pub max_cached_device_states: usize,
    /// Maximum registrations (default: 1000)
    pub max_registrations: usize,
    /// Deprecated, no effect: polling always uses `base_polling_interval` (§4.3)
    #[deprecated]
    pub adaptive_polling: bool,
    /// Upper bound, doubled, on the renewal loop's sleep: it checks at least every
    /// `renewal_threshold / 2` (default: 300s, so 150s). When renewal falls due is set by
    /// each subscription's grant, not by this
    pub renewal_threshold: Duration,
    /// Force polling mode — skip UPnP subscriptions entirely (default: false).
    /// Useful for testing firewall fallback behavior without a real firewall
    pub force_polling_mode: bool,
}
```

**Lifecycle**:
1. **Creation**: `Default` (`src/config.rs:73`), `new()` (`:96`), or a preset —
   `fast_polling()` (`:101`), `resource_efficient()` (`:112`), `no_firewall_detection()`
   (`:125`), `firewall_simulation()` (`:134`) — then the `with_*` builders (`:191`-`:217`)
2. **Validation**: `validate()` (`src/config.rs:144`) is called during broker creation
3. **Usage**: Immutable after broker creation

#### `EventData`

```rust
// src/events/types.rs:135
pub enum EventData {
    AVTransport(AVTransportState),
    RenderingControl(RenderingControlState),
    ZoneGroupTopology(ZoneGroupTopologyState),
    GroupManagement(GroupManagementState),
    GroupRenderingControl(GroupRenderingControlState),
}
```

Each variant carries a *state* struct from `sonos-api`, not a raw event, so a UPnP NOTIFY and a
poll response converge on the same shape before they reach a consumer.

**Lifecycle**:
1. **Creation**: Parsed from UPnP XML or constructed from polling state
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
  - *Irreversible* (`force_polling_mode`, or subscription creation failed): there is
    **no** EventDetector entry at all, so no `polling_reason` exists and polling
    continues until the registration is unregistered. No UPnP event can arrive to end
    it, which is exactly why these paths skip detector registration.
- **Registered/Both**: Transitioning states, temporary condition
- **Failed**: Registration exists but no event source active

The UPnP-Only ↔ Polling transition is bidirectional for the reversible sub-case only,
and is driven entirely by `EventDetector::record_event`; see "Polling Fallback
Lifecycle" in 3.2.

**Unregistration ordering** (`EventBroker::unregister_speaker_service`, `src/broker.rs:737`):
the UPnP subscription ID must be read *before* `remove_subscription()` drops the subscription,
because it is needed to call `EventRouter::unregister()`. `release_router_sid`
(`src/broker.rs:163`) is the one place that does both. Skipping that call leaks the SID in the
router's active set for the process lifetime.

---

## 6. Integration Points

### 6.1 Dependencies (Upstream)

| Crate | Purpose | Why This Dependency |
|-------|---------|---------------------|
| `callback-server` | HTTP server for UPnP callbacks | Handles complex HTTP/firewall detection |
| `sonos-api` | UPnP operations and event parsing | Type-safe Sonos API, shared with consumers |
| `sonos-discovery` | `Device` for the examples | **Dev-dependency only**; the library itself does not use it |
| `tokio` | Async runtime | Background tasks, unbounded channels, `RwLock`/`Mutex`/`Notify`, timers. Features `rt`, `sync`, `time`, `macros` (the workspace set); tests and examples add `rt-multi-thread`, `net` and `io-util` as dev-dependencies |
| `futures-util` | `Stream` for `EventIterator`; `join_all` for concurrent resubscribes | `Stream` lets a consumer treat the iterator as a stream alongside the sync interface; it is the `futures-core` trait, the same one `futures::Stream` names. `join_all` because the resubscribe futures borrow the manager, which rules out a `'static` `JoinSet`. Default features off (`alloc` only); `axum` already pulls it in, so the `futures` facade it replaced was pure extra weight |
| `async-trait` | `ServicePoller` | The trait has an `async fn`, which needs desugaring on the 1.98 floor |
| `serde_json` | Polling state round-trip | `ServicePoller::poll_state` returns JSON that `state_to_event_data` parses back into a typed `EventData`. Nothing here derives, so `serde` is not a direct dependency |
| `thiserror` | Error derives | Five error enums (§7.1) |
| `tracing` | Logging | Visibility into subscription and polling lifecycle |

`soap-client` is reached only indirectly, through `sonos-api`. There is no concurrent-map or
lock-free-structure dependency: every shared structure here is a `std` collection behind a
`tokio::sync::RwLock` or `Mutex`.

### 6.2 Dependents (Downstream)

| Crate | How It Uses Us | API Stability Notes |
|-------|---------------|---------------------|
| `sonos-state` | Creates EventBroker, processes events | Primary consumer; API changes coordinated |
| `sonos-event-manager` | Reference-counted subscription orchestration | Uses EnrichedEvent and RegistrationId |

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

**Protocol**: UPnP/SOAP over HTTP (port 1400 for Sonos, configurable for callbacks)

**Authentication**: None (UPnP is designed for local networks)

**Error handling**: Network errors trigger polling fallback; device errors logged but not fatal

**Retry strategy**: UPnP subscriptions auto-renew, and a subscription the device has dropped
(RENEW answered 412, or already expired) is resubscribed; polling uses exponential backoff on errors

---

## 7. Error Handling

### 7.1 Error Types

Five enums in `src/error.rs`, none of them `#[non_exhaustive]`. `BrokerError` (`:9`) is the
crate-level type and absorbs the three domain enums through `#[from]`:

```rust
// src/error.rs:9 — 9 variants
pub enum BrokerError {
    Registry(#[from] RegistryError),
    Subscription(#[from] SubscriptionError),
    Polling(#[from] PollingError),
    EventProcessing(String),
    CallbackServer(String),
    Configuration(String),
    FirewallDetection(String),
    Io(#[from] std::io::Error),
    Serialization(#[from] serde_json::Error),
}

// src/error.rs:40 — 4 variants
pub enum RegistryError {
    DuplicateRegistration { speaker_ip: IpAddr, service: Service },
    NotFound(RegistrationId),
    InvalidIpAddress(String),
    RegistryFull { max_registrations: usize },
}

// src/error.rs:59 — 7 variants
pub enum SubscriptionError {
    Expired,
    CreationFailed(String),
    RenewalFailed(String),
    NetworkError(String),
    ServiceError(String),
    CallbackRegistration(String),
    InvalidState,
}

// src/error.rs:84 — 7 variants
pub enum PollingError {
    Network(String),
    StateParsing(String),
    UnsupportedService { service: Service },
    DeviceUnreachable { device_ip: IpAddr },
    TaskSpawn(String),
    TooManyErrors { error_count: u32 },
    SoapClient(String),
}

// src/error.rs:109 — 5 variants
pub enum EventProcessingError {
    Parsing(String),
    Enrichment(String),
    ChannelClosed,
    Timeout,
    IteratorConsumed,
}
```

`EventProcessingError` is **not** re-exported at the crate root (`src/lib.rs:63` lists the
other four), so a consumer reaches it as `sonos_stream::error::EventProcessingError`. The five
`*Result<T>` aliases live at `src/error.rs:128-140`.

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
| `PollingError::Network` | Yes | Exponential backoff, max 5 retries |
| `PollingError::TooManyErrors` | No | Task stops, registration remains |
| `BrokerError::Configuration` | No | Fail fast during initialization |
| `EventProcessingError::Parsing` | Yes | Log and continue |

---

## 8. Testing Strategy

### 8.1 Testing Philosophy

```
                    ┌───────────────────┐
                    │  Integration/E2E  │  Manual with real devices
                    └─────────┬─────────┘
              ┌───────────────┴───────────────┐
              │       Component Tests         │  Examples serve as integration tests
              └───────────────┬───────────────┘
    ┌─────────────────────────┴─────────────────────────┐
    │                   Unit Tests                       │  Inline #[cfg(test)] modules
    └────────────────────────────────────────────────────┘
```

### 8.2 Unit Tests

**Location**: inline `#[cfg(test)]` modules in each source file — 73 tests in total (23
`#[test]`, 50 `#[tokio::test]`). There is no `tests/` directory. Heaviest: `src/broker.rs` (13),
`src/polling/scheduler.rs` (10), `src/registry.rs` (9), `src/events/iterator.rs` (9),
`src/subscription/manager.rs` (8), `src/subscription/event_detector.rs` (8).

**What to test**:
- [x] Configuration validation (`src/config.rs`)
- [x] Registration duplicate detection (`src/registry.rs`)
- [x] Event type creation and service mapping (`src/events/types.rs`)
- [x] Iterator statistics tracking (`src/events/iterator.rs`)
- [x] Polling interval stays fixed across changes (`src/polling/scheduler.rs`)
- [x] Change detection for AVTransport/RenderingControl (`src/polling/strategies.rs`)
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
- [x] Duplicate registration and shutdown promptness, all offline (RFC 5737 TEST-NET-3
      addresses; each verified to fail with its fix reverted):
  - `registry::tests::test_register_reports_duplicate_only_for_repeats` — the duplicate
    verdict distinguishes a first registration from a repeat
  - `broker::tests::test_was_duplicate_distinguishes_first_registration_from_repeat` —
    drives the real `register_speaker_service`, so it catches the "ask `is_registered`
    *after* `register`" ordering bug that made `was_duplicate` always `true`. Note the
    pre-existing `test_registration_result` does **not** catch it: it constructs a
    `RegistrationResult` literal and asserts the field reads back, never invoking the
    computation.
  - `broker::tests::test_duplicate_registration_does_not_resubscribe` — a duplicate
    short-circuits before the subscribe path, so no second SID is created to orphan the
    first. The discriminator is `polling_reason`: offline, re-entering the subscribe path
    reports `Some(SubscriptionFailed)` while the short-circuit reports `None`. Because
    SUBSCRIBE cannot succeed without a real speaker, this asserts *that the second
    subscribe never happens* rather than the growth of the router's SID set — with no
    live SID there is no non-vacuous set assertion available offline.
  - `polling::scheduler::tests::test_stop_polling_does_not_hold_lock_across_shutdown` —
    a concurrent `stats()`/`is_polling()` completes while a slow shutdown is in flight;
    asserts `!stopper.is_finished()` first, so it cannot pass vacuously by the shutdown
    having already completed
  - `polling::scheduler::tests::test_shutdown_interrupts_pending_sleep` — a stop cuts
    short a 60s interval sleep instead of waiting it out
  - `polling::scheduler::tests::test_shutdown_interrupts_error_backoff` — a stop also
    cuts short the *error-backoff* sleep, which is the longest of the two and therefore the
    one that matters most. Distinct from the previous test: removing only the backoff guard
    leaves that one passing. Timing-sensitive by nature (it distinguishes "returns at once"
    from "waits ~9s" with a 6s bound), so the timings carry margin on both sides.

- [x] Resubscribe after a dead SID, against a scripted speaker on `127.0.0.1:1400` (skipped,
      with a message, when the port is taken; tests that bind it hold `SPEAKER_PORT_LOCK`).
      Each verified to fail with its mechanism reverted:
  - `subscription::manager::tests::test_renewal_failure_action` — 412 and expiry resubscribe;
    other failures, and a longer number such as `HTTP 4120`, retry
  - `subscription::manager::tests::test_renewal_412_resubscribes_and_swaps_sid` — a RENEW
    answered 412 leads `check_renewals` to SUBSCRIBE again; the registration maps to the new
    SID, `get_subscription_by_sid` no longer finds the old one, the router forwards the new SID
    and not the old, the polling flag carries over, and the old SID is UNSUBSCRIBEd
  - `subscription::manager::tests::test_resubscribe_after_removal_cancels_new_subscription` —
    the compare-and-swap: a resubscribe whose registration was removed mid-flight cancels the
    new SID instead of storing it; also pins that `remove_subscription` releases its SID from
    the router
  - `subscription::manager::tests::test_renewal_412_resubscribes_and_swaps_sid` has the fake
    speaker grant 2 s and waits 1.1 s, past half the grant but short of expiry, so the RENEW is
    resubscribed on its 412 rather than on expiry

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
    SUBSCRIBE. Fails if renewal is due at once (the old 300 s margin), if the loop sleeps a
    fixed interval, or if a new subscription does not wake it

`src/fake_speaker.rs` (test-only) holds the scripted `FakeSpeaker` these tests share; its first
grant and its answer to a RENEW (`412`, or a fresh grant) are set per test.

**Mutation-testing note.** These guards are only meaningful because they drive the real
call sites. A test that exercises a thin extracted helper directly can pass with the
production call to that helper deleted. When adding coverage here, delete the call site and
confirm the test actually fails.

**Example** (`src/registry.rs:340`):
```rust
#[tokio::test]
async fn test_duplicate_detection() {
    let registry = SpeakerServiceRegistry::new(100);
    let ip: IpAddr = "192.168.1.100".parse().unwrap();
    let service = sonos_api::Service::AVTransport;

    let reg_id1 = registry.register(ip, service).await.unwrap();
    let reg_id2 = registry.register(ip, service).await.unwrap();

    assert_eq!(reg_id1, reg_id2);
    assert_eq!(registry.count().await, 1);
}
```

### 8.3 Integration Tests

**Location**: `examples/` directory

**Prerequisites**:
- [x] Sonos device on local network
- [x] Network allows HTTP callbacks (for UPnP tests) or firewall blocking (for polling tests)

**What to test**:
- [x] Basic event streaming (`examples/basic_usage.rs`)
- [x] Firewall handling scenarios (`examples/firewall_handling.rs`)
- [x] Filtering and batch processing (`examples/filtering_and_batch.rs`)
- [x] Async real-time processing (`examples/async_realtime.rs`)

### 8.4 Test Fixtures & Mocks

| Dependency | Mock Strategy | Location |
|------------|--------------|----------|
| `SonosClient` | Real client in tests | No mocking needed for unit tests |
| `CallbackServer` | Skipped in unit tests | Broker creation may fail gracefully |
| Network | Test with real devices | Examples require real Sonos |
| `ManagedSubscription` | Not constructible offline | `ManagedSubscription::create()` is the only constructor and it performs a real UPnP SUBSCRIBE. Logic that would otherwise need one is extracted into functions taking plain arguments — `broker::release_router_sid` (`src/broker.rs:163`) is the pattern — so it can be unit-tested with no network |

---

## 9. Performance

### 9.1 Performance Goals

| Metric | Target | Rationale |
|--------|--------|-----------|
| Event latency (UPnP) | <100ms from device to consumer | Real-time responsiveness |
| Event latency (polling) | base_interval + processing time | Configurable trade-off |
| Memory per registration | <10KB | Support 1000+ registrations |
| Concurrent polling tasks | 50 (configurable) | Balance device load and responsiveness |

### 9.2 Critical Paths

1. **UPnP Event Processing** (`src/events/processor.rs:65-188`)
   - **Complexity**: O(1) for subscription lookup, O(n) for XML parsing
   - **Bottleneck**: XML parsing of large metadata
   - **Optimization**: Uses sonos-api's optimized event framework

2. **Registry Lookup** (`src/registry.rs:221-225`)
   - **Complexity**: O(1) HashMap lookup
   - **Bottleneck**: Write lock contention under high registration churn
   - **Optimization**: Uses bidirectional HashMap for O(1) both directions

### 9.3 Resource Management

| Resource | Acquisition | Release | Pooling |
|----------|-------------|---------|---------|
| HTTP connections | Via SonosClient singleton | On request completion | Yes - shared soap-client |
| UPnP subscriptions | On registration | On unregistration/shutdown | No - per-registration |
| EventRouter SIDs | On subscription creation | On unregistration (`EventRouter::unregister`) | No - per-subscription |
| Polling tasks | On fallback trigger | On `PollingAction::Stop` (events resumed), unregistration, error, or shutdown | No - per-registration |
| Event channels | On broker creation | On broker shutdown | No - single channel |

---

## 10. Security Considerations

### 10.1 Threat Model

| Threat | Likelihood | Impact | Mitigation |
|--------|------------|--------|------------|
| Malicious UPnP events | Low | Medium | Validate subscription IDs; ignore unknown |
| Network sniffing | Medium | Low | UPnP is unencrypted by design; local network only |
| Denial of service | Low | Medium | Rate limiting via configurable poll limits |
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
| UPnP XML | Subscription ID must match a live subscription; unknown SIDs error out | `src/events/processor.rs:75-85` |
| Configuration | Range and type validation | `src/config.rs:144-189` |
| Registration requests | Registry capacity, duplicate detection, service enum | `src/registry.rs:104-178`, `src/broker.rs:535` |

---

## 11. Observability

### 11.1 Logging

| Level | What's Logged | Example |
|-------|--------------|---------|
| `error` | Unrecoverable failures | "Failed to create subscription: {}" |
| `warn` | Recoverable issues | "speaker dropped its event subscription; resubscribed", once per resubscribe, with ip, service, old and new SID. An ordinary failed renewal, and a failed resubscribe, stay at `debug`: both are retried after a backoff and polling covers the gap |
| `info` | Significant lifecycle events | "Starting EventBroker", "Firewall detected" |
| `debug` | Detailed state transitions | "Event processed: {} {:?}" |
| `trace` | Full event payloads | XML content (not enabled by default) |


### 11.2 Statistics

All major components expose `stats()` methods:

- `BrokerStats`: Overall broker state
- `RegistryStats`: Registration counts by service
- `SubscriptionStats`: Active subscriptions, firewall status, renewals
- `PollingSchedulerStats`: Active tasks, intervals, error counts
- `EventProcessorStats`: Events processed by source
- `EventIteratorStats`: Events received/delivered, timeouts

---

## 12. Configuration

### 12.1 Configuration Options

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `callback_port_range` | `(u16, u16)` | `(3400, 3500)` | Port range for callback server |
| `event_timeout` | `Duration` | `30s` | Time before considering events failed |
| `base_polling_interval` | `Duration` | `5s` | Polling interval (fixed) |
| `max_polling_interval` | `Duration` | `30s` | Cap on the error backoff |
| `enable_proactive_firewall_detection` | `bool` | `true` | Enable immediate firewall detection |
| `firewall_event_wait_timeout` | `Duration` | `15s` | Time to wait for first event |
| `max_registrations` | `usize` | `1000` | Maximum speaker/service pairs |
| `max_concurrent_polls` | `usize` | `50` | Maximum simultaneous polling tasks |
| `adaptive_polling` | `bool` | `true` | Deprecated, no effect (§4.3) |

### 12.2 Configuration Presets

```rust
// Default: Balanced settings
BrokerConfig::default()

// Fast polling: For unreliable networks
BrokerConfig::fast_polling()

// Resource efficient: For large deployments
BrokerConfig::resource_efficient()

// No firewall detection: For controlled environments
BrokerConfig::no_firewall_detection()

// Firewall simulation: Force polling mode for testing fallback behavior
// Skips UPnP subscriptions entirely and polls at 2s base / 10s max intervals
BrokerConfig::firewall_simulation()
```

---

## 13. Migration & Compatibility

### 13.1 API Stability

| API | Stability | Notes |
|-----|-----------|-------|
| `EventBroker::new()` | Stable | Async constructor, takes BrokerConfig |
| `EventBroker::register_speaker_service()` | Stable | Returns detailed RegistrationResult |
| `EventBroker::event_iterator()` | Stable | Can only be called once |
| `EnrichedEvent` | Stable | All fields public |
| `EventData` | Evolving | New variants may be added |

### 13.2 Breaking Changes

**Policy**: Internal crate follows workspace versioning. Changes coordinated with sonos-state.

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
| `GroupManagementPoller` returns a constant `"{}"` | Polling never surfaces GroupManagement state | None needed — the service is action-only and `sonos-state` ignores its events | Remove the poller, or add Get operations upstream |
| Single `EventIterator` per broker | Cannot fan out events; `event_iterator()` takes the receiver and later calls fail | Wrap it in your own broadcast, as `sonos-state` does | Consider multi-consumer support |
| Blocking SOAP client | Occupies a blocking-pool thread per poll and per SUBSCRIBE/RENEW/UNSUBSCRIBE | Every poller and every `SubscriptionManager` call wraps it in `tokio::task::spawn_blocking` | Migrate to an async SOAP client |
| **One callback URL for all subscriptions** | A household spanning genuinely different subnets gets a URL only one half can reach; the rest logs a warning and falls back to polling | Polling still delivers state, just less promptly | **Named follow-up**: per-subscription callback URL. `SubscriptionManager::callback_url` is a single `String`, so this needs a signature change from `create_subscription` down. `CallbackServer::local_ip_for_speaker` is the piece to consume. Moot on the current dev network (one flat /22), but multi-subnet households are **not** supported today. |

### 14.2 Technical Debt

| Debt Item | Location | Severity | Remediation Plan |
|-----------|----------|----------|------------------|
| Error threshold for polling backoff is hardcoded at 5 | `src/polling/scheduler.rs:303` | Low | Move to `BrokerConfig` |
| `EventProcessor` holds `Arc<RwLock<EventProcessorStats>>` but exposes no reset | `src/events/processor.rs:32` | Low | Counters grow for the broker's lifetime |

---

## 15. Future Considerations

### 15.1 Planned Enhancements

| Enhancement | Priority | Rationale | Dependencies |
|-------------|----------|-----------|--------------|
| Async SOAP client | P1 | Eliminate blocking calls | sonos-api changes |
| Multi-consumer iterator | P2 | Fan-out to multiple processors | Architecture change |
| Metrics export (Prometheus) | P2 | Production monitoring | New dependency |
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
| **Enriched Event** | Raw event data combined with context (source, timing, registration ID) |
| **Proactive Detection** | Determining firewall status before events timeout |

### B. References

- [UPnP Device Architecture 2.0](http://upnp.org/specs/arch/UPnP-arch-DeviceArchitecture-v2.0.pdf)
- [Sonos API Documentation (unofficial)](https://github.com/SoCo/SoCo/wiki)
- [callback-server specification](callback-server.md)
- [sonos-api specification](sonos-api.md)
- [sonos-event-manager specification](sonos-event-manager.md) — the crate that reference-counts registrations on top of this one
