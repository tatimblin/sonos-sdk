# sonos-events

> ⚠️ **INTERNAL CRATE - NOT FOR DIRECT USE**
> This crate is an **internal implementation detail** of the sonos-sdk workspace. It is published to crates.io as `sonos-sdk-events` so that [`sonos-sdk`](../sonos-sdk) resolves as a dependency, but it is not intended for direct use and may change at any time without notice.

## Overview

`sonos-events` delivers UPnP events from Sonos speakers, with a polling fallback, behind a
synchronous, reference-counted API. Its one consumer is [`sonos-state`](../sonos-state),
which backs the public [`sonos-sdk`](../sonos-sdk) API.

The crate contains:

- `SonosEventManager`, the sync facade: one UPnP subscription per `(ip, service)`, held while
  any `WatchGuard` is and torn down 50 ms after the last one drops unless re-acquired. The
  counting, grace period and race handling are the
  [`sublease`](https://crates.io/crates/sublease) pool's; this crate supplies the transport.
- One task per `(ip, service)` registration, running a pure state machine that subscribes,
  renews, resubscribes, and switches the registration between UPnP events and polling.
- The HTTP callback server that receives NOTIFY requests; the worker routes each one to its
  registration by SID.
- The per-service poller used by the polling fallback.

## Architecture Role

```text
sonos-sdk ──▶ sonos-state ──▶ sonos-events ──▶ sonos-api
                  ▲                 │
                  └── EnrichedEvent ┘   (std::sync::mpsc)
```

`sonos-sdk` does not depend on this crate. `sonos-state` creates the event manager in
`StateManager::start_events()` and re-exports `WatchGuard`; `sonos-sdk` calls
`acquire_watch()` through `StateManager::event_manager()`.

## Public API

The crate exports eight types. Everything else is crate-private.

| Type | Role |
|------|------|
| `SonosEventManager` | `new(registry)` returns it with the event receiver; `acquire_watch()` |
| `WatchGuard` | RAII lease on one `(ip, service)` subscription. Not `Clone` |
| `WatchRegistry` | Trait `sonos-state` implements to track watched `(speaker_id, property_key)` pairs |
| `EventManagerError` | `WorkerDisconnected`: the worker thread has stopped |
| `EnrichedEvent` | One event, from a NOTIFY or a poll |
| `EventData` | The service's state type from `sonos-api` |
| `EventSource` | `UPnPNotification { subscription_id }` or `PollingDetection { poll_interval }` |
| `RegistrationId` | Identifies a speaker/service registration |

```rust,ignore
use sonos_api::{Service, SpeakerId};
use sonos_events::SonosEventManager;

// `registry` implements `WatchRegistry`; sonos-state passes its own.
let (manager, events) = SonosEventManager::new(registry);

// Subscribe while the guard lives (ref-counted per `(ip, service)`).
let ip = "192.168.1.100".parse()?;
let guard =
    manager.acquire_watch(&SpeakerId::new("RINCON_1"), "volume", ip, Service::RenderingControl)?;

// Block on the event stream.
for event in events {
    println!("{:?} from {}", event.service, event.speaker_ip);
}

drop(guard); // UNSUBSCRIBE 50 ms later, unless re-acquired
```

`acquire_watch` takes the lease first and then calls `WatchRegistry::register_watch`.
Dropping the guard calls `unregister_watch` for its own `(speaker, key)` at once, so that pair
stops being watched even while other guards keep the subscription open. A teardown calls
`subscription_ended` under the pool's lock, so a registration made after the lease always
comes after the end of the subscription it replaced. The `WatchRegistry` docs list what an
implementation may and may not do inside those calls.

## Threads and Runtime

`SonosEventManager::new(registry)` spawns one background thread, `sonos-events`, running one
current-thread Tokio runtime. The worker loop on it owns the callback server and one task per
`(ip, service)` registration. The manager sends `Subscribe`/`Unsubscribe` commands to it over
an unbounded channel; the worker spawns a registration task for a `Subscribe` and closes it on
the `Unsubscribe`. It also drives the `sublease` pool's timer, so the 50 ms grace-period
teardowns run on the worker thread and there is no timer thread.

The worker never waits on the network. Each registration task sends its own SUBSCRIBE, RENEW,
UNSUBSCRIBE and polls on Tokio's blocking pool, one GENA request at a time, so an unreachable
speaker holds up only its own registration. These requests go out even to a speaker that
sonos-api's unreachable memo is skipping, since their own backoff already paces them, and every
NOTIFY marks its speaker reachable in that memo. Tasks send each event straight to the
`std::sync::mpsc::Sender` whose receiver `new()` returns; `send` never blocks. If the runtime
or the callback server cannot be created, the worker logs and exits, and every later
`acquire_watch` that needs a subscription returns `EventManagerError::WorkerDisconnected`.

The worker keeps running while the manager or any `WatchGuard` is alive. Once all are gone,
it closes every registration, waits up to 2 s for their UNSUBSCRIBEs, and shuts the callback
server down. The event receiver ends once the queued events have been delivered.

## Events

Each `EnrichedEvent` carries:

- `event_data`: a service state snapshot, as one `EventData` variant
  - `AVTransport(AVTransportState)` - transport state, track info, position, metadata
  - `RenderingControl(RenderingControlState)` - volume, mute, bass, treble, loudness
  - `ZoneGroupTopology(ZoneGroupTopologyState)` - group membership and network topology
  - `GroupRenderingControl(GroupRenderingControlState)` - group volume and mute
  - `GroupManagement(GroupManagementState)` - group coordinator and member state
- `event_source`: `EventSource::UPnPNotification { subscription_id }` or
  `EventSource::PollingDetection { poll_interval }`
- `registration_id`, `speaker_ip`, `service`, and `observed_at`: the monotonic instant the
  values were observed (NOTIFY arrival, or when the poll request went out), which is what
  `sonos-state` orders writes by

A poll fills every field it can read and is emitted only when the state differs from the
previous poll. A NOTIFY fills the fields the speaker sent: all of them in the first one after a
SUBSCRIBE, the changed ones after that.

## Polling Fallback

A registration polls (every 5 s, backing off to 30 s on errors, never giving up) instead of
waiting for events when:

- **SUBSCRIBE fails**. The SUBSCRIBE is retried meanwhile, from 2 s doubling to 150 s, until
  it succeeds. A poll that succeeds after failed ones means the speaker is back, so the
  SUBSCRIBE goes out at once and the backoff starts over
- **No first NOTIFY** arrives within 1 s of a SUBSCRIBE. The first poll goes out at once, so
  the first state does not wait on a late NOTIFY, and the subscription is kept. If none has
  arrived by 15 s, the worker marks the device silent, so its next registration polls from
  the start, first poll at once, until a NOTIFY from the device arrives. Silence after the
  first NOTIFY is an idle speaker, which stays on events

Polling stops when a NOTIFY arrives on the registration's live subscription. Subscriptions are
renewed at half their granted timeout; a RENEW answered 412, or one for a subscription that has
expired, resubscribes at once, and polls only if that SUBSCRIBE fails. Until it is closed, a
registration is always subscribing, subscribed or polling.

## Configuration

None. The worker always runs on the crate-private `worker::Config::default()`, whose timings
are `registration::machine::Timing::default()`:

| Setting | Default | Meaning |
|-------|---------|---------|
| `callback_port_range` | `(3400, 3500)` | Port range the callback server binds within |
| `first_poll` | 1s | How long a subscription's first NOTIFY may take before the registration polls for the first state |
| `first_notify` | 15s | How long a subscription's first NOTIFY may take before the device is marked silent |
| `poll_interval` | 5s | Poll interval (fixed) |
| `poll_max` | 30s | Cap on the backoff after a failed poll |
| `retry_base` | 2s | First retry delay after a failed SUBSCRIBE or RENEW; doubles per failure |
| `retry_max` | 150s | Cap on the SUBSCRIBE/RENEW retry delay |

Renewal falls due at half each subscription's granted timeout. Tests pass fast timings to get
fallbacks, retries and polls within milliseconds.

## Callback Server

One `axum` route accepts any path, serves only `NOTIFY`, caps bodies at 64 KiB, and checks the
`SID`, `NT` and `NTS` headers independently. It binds the first free port in
`callback_port_range` on `0.0.0.0`. The callback URL every SUBSCRIBE sends uses one local
address, chosen before any speaker is known: RFC 1918 private first, CGNAT (where VPN tunnels
such as Tailscale live) last. The worker warns once per speaker that is on no subnet the host
has an address on.

## Source Layout

| Path | Contents |
|------|----------|
| `src/manager.rs` | `SonosEventManager`, `WatchGuard`, `WatchRegistry`, the `sublease` transport |
| `src/worker.rs` | The background thread: its loop, command handling, SID routing and the lease pool's clock |
| `src/registration/machine.rs` | The per-registration state machine and its timings |
| `src/registration/task.rs` | The task that runs a machine: GENA requests, polls, NOTIFY parsing |
| `src/callback/` | Callback server (`server.rs`) and SID router (`router.rs`) |
| `src/events/` | `EnrichedEvent`, `EventData`, `EventSource`, and NOTIFY conversion |
| `src/polling/` | Per-service `poll_sonos` (one `match` over `Service`) |

There are no examples in this crate. The integrated behaviour is demonstrated from the public
API:

```bash
cargo run -p sonos-sdk --example property_observer
cargo run -p sonos-sdk --example watch_grace_period_demo
```

## License

Licensed under either of [Apache License, Version 2.0](../LICENSE-APACHE) or
[MIT license](../LICENSE-MIT), at your option.

## See Also

- [`sonos-sdk`](../sonos-sdk) - the public API
- [`sonos-state`](../sonos-state) - reactive state management, this crate's consumer
- [`sonos-api`](../sonos-api) - UPnP operations, subscriptions and event parsing
