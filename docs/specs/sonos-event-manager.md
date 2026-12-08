# sonos-event-manager Specification

---

## 1. Purpose & Motivation

### 1.1 Problem Statement

The SDK needs UPnP event subscriptions managed across many speakers and services:

1. **Subscription proliferation**: several components watching properties of one
   `(speaker, service)` must share one GENA subscription, not create one each.
2. **Resource leaks**: a subscription nobody needs must end.
3. **Churn**: an immediate-mode UI drops and re-acquires every handle each frame. Without a
   grace period that is a network unsubscribe and resubscribe per frame.
4. **Coordination gap**: "watch Volume on speaker A" has to become "keep a RenderingControl
   subscription open on 192.168.1.100", and the watched-property set in `sonos-state` must
   agree with which subscriptions exist.

### 1.2 Design Goals

| Priority | Goal | Rationale |
|----------|------|-----------|
| P0 | Reference-counted subscription lifecycle with a grace period | Subscribe on first watcher, unsubscribe 50 ms after the last, survive per-frame churn |
| P0 | Watched set ordered against teardown | A re-acquire racing a teardown must end up subscribed *and* registered |
| P1 | Sync API over sonos-stream's async broker | `sonos-state` and `sonos-sdk` are sync |
| P1 | Own as little concurrency code as possible | The refcount/grace/race logic lives in [`sublease`](https://crates.io/crates/sublease), which tests it on its own |

### 1.3 Non-Goals

- **Event filtering or state storage**: `sonos-state`'s job.
- **Direct user API**: internal crate; users go through `sonos-sdk`.
- **Per-consumer event streams**: one multiplexed receiver with one consumer; fan-out is `sonos-state`'s.

### 1.4 Success Criteria

- [x] First `WatchGuard` for a `(ip, service)` pair sends exactly one `Subscribe`
- [x] Further guards for the pair send nothing
- [x] The last guard dropping sends `Unsubscribe` after the grace period, unless re-acquired first
- [x] A re-acquire racing a teardown registers after the teardown's unregister, never before
- [x] A failed acquire holds nothing and registers nothing

---

## 2. Architecture

### 2.1 High-Level Design

```
 sonos-state / sonos-sdk
        │ acquire_watch() -> WatchGuard   take_events()
        ▼                                          ▲
 ┌──────────────────────── SonosEventManager ──────┼───────────┐
 │  sublease::Pool<SonosTransport>                 │           │
 │    key (IpAddr, Service), grace 50 ms,          │           │
 │    default timer thread, on_error -> tracing    │           │
 │        │ subscribe / unsubscribe (under pool lock)           │
 │        ▼                                        │           │
 │  SonosTransport: enqueue Command ──────► worker thread ──────┘
 │   (+ WatchRegistry::unregister on unsubscribe)  (tokio runtime,
 │                                                  EventBroker)
 └─────────────────────────────────────────────────────────────┘
```

Two threads: the worker (owns a current-thread tokio runtime and the `EventBroker`) and
`sublease`'s timer thread, which runs grace-period teardowns. The timer is deliberately not
the worker runtime: teardown timing must not depend on broker health.

### 2.2 Module Structure

```
src/
├── lib.rs       # Re-exports (modules are private)
├── manager.rs   # SonosEventManager, WatchGuard, WatchRegistry, SonosTransport
├── worker.rs    # Background worker thread + Command enum (crate-private)
└── error.rs     # EventManagerError
```

### 2.3 Key Types

#### `SonosEventManager`

Holds the `sublease::Pool`, the late-bound `WatchRegistry` slot and the event receiver. It
holds no command sender: the pool's transport owns the only one. Public API:

- `new() -> Self` — infallible; spawns the worker, which starts an `EventBroker::new()`. If the
  worker cannot build its runtime or broker it logs and exits, and every later
  `acquire_watch` that needs a subscribe returns `WorkerDisconnected`
- `set_watch_registry(Arc<dyn WatchRegistry>)` — first call wins
- `acquire_watch(&self, &SpeakerId, key, IpAddr, Service) -> Result<WatchGuard, EventManagerError>`
- `take_events() -> Option<mpsc::Receiver<EnrichedEvent>>` — the first call takes the receiver,
  later calls get `None`

#### `SonosTransport` (private)

The `sublease::Transport` impl, keyed `(IpAddr, Service)`:

- `subscribe` sends `Command::Subscribe`.
- `unsubscribe` sends `Command::Unsubscribe`, **then** calls
  `WatchRegistry::unregister_watches_for_service`.

Both run under the pool's lock, so they only enqueue (an unbounded tokio `send`): never
`ureq`, `block_on`, or a bounded channel. The network call happens later on the worker,
which handles commands in FIFO order, so `Subscribe`/`Unsubscribe` for a pair cannot
invert.

The registry slot is an `Arc<OnceLock<..>>` shared by the manager and the transport, because
`StateManager` installs the registry after the pool is built.

#### `WatchRegistry` Trait

Implemented by `StateWatchRegistry` in `sonos-state`.

```rust
pub trait WatchRegistry: Send + Sync + 'static {
    fn register_watch(&self, speaker_id: &SpeakerId, key: &'static str, service: Service);
    fn unregister_watches_for_service(&self, ip: IpAddr, service: Service);
}
```

Contract: `unregister_watches_for_service` runs inside the pool's lock on the timer thread. The exception is the final teardown, once the manager and every `WatchGuard` are gone: it runs without the lock, on whichever thread dropped the last of them.
It must be short and non-blocking, must not re-enter the manager, and must never drop a
`WatchGuard` (both take that lock). A panic is caught by `sublease`, reported to the error
sink and costs one teardown; a hang blocks every later lease and teardown.

#### `WatchGuard`

```rust
#[must_use = "dropping the guard immediately starts the grace period"]
pub struct WatchGuard { _lease: Lease<SonosTransport> }
```

One hold on one `(ip, service)` subscription. Dropping it drops its `sublease::Lease`; the
last drop arms a 50 ms teardown that a re-acquire cancels. The lease keeps the pool's state,
and so the transport's command sender, alive: the worker runs for as long as any guard does,
even after the manager is dropped. Events keep reaching the receiver `take_events()` handed
out. `Debug` shows the lease's key.
`Send`, not `Clone`.

#### `EventManagerError`

One variant, `WorkerDisconnected`: a `Subscribe` could not be enqueued because the worker is
gone.

---

## 3. Code Flow

### 3.1 Acquire

`acquire_watch` (`src/manager.rs`):

1. `pool.lease((ip, service))?` — first lease sends `Subscribe`; a lease during the grace
   period cancels the pending teardown; a lease racing a committing teardown blocks on the
   pool lock until `unsubscribe` (send + unregister) has returned, then subscribes afresh.
2. `registry.register_watch(speaker_id, key, service)`.
3. Return the `WatchGuard`.

The order of 1 and 2 is the crate's one load-bearing rule. Registering first would let the
registration land before an in-flight teardown's unregister wipes it, leaving a live guard
and live subscription whose pair is unwatched (`test_expiry_racing_reacquire_keeps_the_watch_registered`).
Leasing first also means a failed `Subscribe` rolls back completely: nothing is held or
registered (`test_acquire_with_worker_gone_registers_nothing`).

### 3.2 Release

`WatchGuard::drop` drops the lease. On the last one `sublease` arms a deadline; after 50 ms
its timer thread calls `SonosTransport::unsubscribe` under the pool lock.

### 3.3 Drop

There is no `Drop` impl and no shutdown command. The transport holds the only command
sender, so the channel closes exactly when the pool's state is freed: once the manager and
every `WatchGuard` are gone (and any teardown in flight has returned). Freeing it first tears
down every key still in its grace period, enqueuing an `Unsubscribe` each, and only then drops
the sender. The worker receives buffered commands before it sees the channel close, so those
teardowns reach the broker, provided the process keeps running long enough. The worker thread
is detached, not joined, so a process that exits right after the drop can lose them. The
speaker then drops the subscription when its timeout expires. If the event receiver is dropped first, the worker stops
forwarding events but keeps handling commands until the channel closes.

### 3.4 Error Flow

- `subscribe` failure → `acquire_watch` returns `WorkerDisconnected`.
- `unsubscribe` failure or panic → `sublease`'s `on_error` sink → `tracing` (`debug` for a
  closed channel, `error` for a panic, which can only come from the registry).
- Worker-side broker errors are logged by the worker and never reach the caller.

---

## 4. Features

### 4.1 Reference counting and grace period

Delegated to `sublease` (one `HashMap` + deadline `BTreeMap` behind one mutex, transport
called inside it). The manager owns none of: the refcount map, the pending-teardown map, a
cancellation token, or a timer. `sublease` guarantees strict subscribe/unsubscribe alternation
per key, that a cancel and an expiry cannot both win, and that a panicking `unsubscribe` is
contained.

### 4.2 Multiplexed event stream

`take_events()` hands the `std::sync::mpsc::Receiver` to its one consumer, `sonos-state`'s
event worker; later calls get `None`. Per-subscriber fan-out is `sonos-state`'s job — see [sonos-state.md](sonos-state.md) §4.1b.

---

## 5. Integration Points

| Direction | Crate | Use |
|-----------|-------|-----|
| Upstream | `sonos-stream` | `EventBroker`, `EventIterator`, `RegistrationId`, `EnrichedEvent` |
| Upstream | `sonos-api` | `Service`, `SpeakerId` |
| Upstream | `sublease` 0.2 | `Pool`, `Lease`, `Transport`, `TeardownError`; `ManualTimer` in tests |
| Downstream | `sonos-state` | Implements `WatchRegistry`; consumes `take_events()` |
| Downstream | `sonos-sdk` | `acquire_watch` from property handles' `watch()` |

---

## 6. Testing Strategy

Unit tests in `src/manager.rs` build the manager with no worker (the test holds the command
receiver and asserts exactly what was sent) and inject `sublease::ManualTimer`, so nothing
sleeps on the grace period. Races are held open by a registry that parks inside `unregister`
until the test releases it, and every wait is bounded so a regression fails rather than hangs. Races that `sublease` tests itself (cancel vs. expiry, churn,
exactly-one-winner) are not repeated here; these tests cover only what the transport mapping
adds:

| Test | Guards |
|------|--------|
| `test_shared_subscription_torn_down_after_grace` | One subscribe for two guards; teardown both unsubscribes and unregisters |
| `test_expiry_racing_reacquire_keeps_the_watch_registered` | The ordering gate in §3.1 (catches `register_watch` moving before `lease` whenever the re-acquire thread reaches `lease()` within the test's 20 ms window) |
| `test_manager_drop_during_teardown` | Dropping the manager mid-teardown neither blocks nor panics |
| `test_drop_tears_down_keys_in_grace` | Drop enqueues `Unsubscribe` for keys in grace before the channel closes |
| `test_registry_panic_costs_one_teardown` | A panicking registry costs one teardown, later ones still run |
| `test_acquire_with_worker_gone_registers_nothing` | Failed acquire rolls back |
| `test_new_smoke` | The real constructor, worker and default timer (watch on loopback, so no LAN traffic; binds a callback port from the default 3400–3500 range) |
| `test_take_events_once` | The event receiver has one taker |

---

## 7. Known Limitations

| Limitation | Impact | Workaround |
|------------|--------|------------|
| Registry callback runs under the pool lock | A slow registry stalls every lease and teardown | Contract on `WatchRegistry` |
| Teardown is per service, not per property | Unregister clears every watched pair for the service | Acceptable: it only runs once no guard holds the service |
| A failed `Unsubscribe` is forgotten by the pool | The speaker may hold a subscription until it expires | Worker logs; GENA subscriptions expire on their own |

---

## Appendix

### References

- [`sublease`](https://crates.io/crates/sublease) — the pool this crate is built on
- [sonos-stream specification](sonos-stream.md)
- [sonos-state specification](sonos-state.md) — where `WatchRegistry` is implemented
