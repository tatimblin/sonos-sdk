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
- The event broker, which registers speaker/service pairs, subscribes, renews, and switches
  each registration between UPnP events and polling.
- The HTTP callback server that receives NOTIFY requests and routes each one to its
  subscription by SID.
- Firewall detection and the polling scheduler.

## Architecture Role

```text
sonos-sdk ──▶ sonos-state ──▶ sonos-events ──▶ sonos-api ──▶ soap-client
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

`acquire_watch` takes the lease first and then calls `WatchRegistry::register_watch`. A
teardown calls `unregister_watches_for_service` under the pool's lock, so a registration made
after the lease can never be wiped by a teardown already in flight. The `WatchRegistry` docs
list what an implementation may and may not do inside that call.

## Threads and Runtime

`SonosEventManager::new(registry)` spawns one background thread running one current-thread Tokio
runtime. That runtime owns the broker, the callback server, the subscriptions and the polling
tasks. The manager sends `Subscribe`/`Unsubscribe` commands to it over an unbounded channel,
and the worker handles them one at a time, in order.

The broker's tasks send each event straight to the `std::sync::mpsc::Sender` whose receiver
`new()` returns; no task forwards events in between, and `send` never blocks. Events do
not wait on a command: a SUBSCRIBE to an unreachable speaker delays later commands, not events.

Blocking SOAP and GENA calls run on Tokio's blocking pool, so an unreachable speaker does not
hold the runtime thread. If the runtime or the broker cannot be created, the worker logs and
exits, and every later `acquire_watch` that needs a subscription returns
`EventManagerError::WorkerDisconnected`.

The worker keeps running while the manager or any `WatchGuard` is alive. Once all are gone,
it handles the final teardowns and then drops the broker, which stops its tasks and shuts the
callback server down. The event receiver ends once the queued events have been delivered.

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

A registration polls instead of waiting for events when:

- **SUBSCRIBE fails**
- **No first NOTIFY** arrives within 15 s of a SUBSCRIBE. A device's first subscription that
  times out marks the device firewalled, and its later registrations poll from the start.
  Silence after the first NOTIFY is an idle speaker, which stays on events
- **The subscription is lost**: the speaker forgot it and resubscribing failed

Polling stops when a NOTIFY arrives for the registration. Subscriptions are renewed at half
their granted timeout, and resubscribed when a speaker has forgotten them.

## Configuration

None. The broker always runs on the crate-private `BrokerConfig::default()`:

| Setting | Default | Meaning |
|-------|---------|---------|
| `callback_port_range` | `(3400, 3500)` | Port range the callback server binds within |
| `base_polling_interval` | 5s | Poll interval (fixed) |
| `max_polling_interval` | 30s | Cap on the backoff after a failed poll |
| `max_concurrent_polls` | 50 | Cap on simultaneous polling tasks |
| `first_event_timeout` | 15s | How long a subscription's first NOTIFY may take before it polls, and before its device is called firewalled |
| `max_registrations` | 1000 | Cap on speaker/service registrations |
| `renewal_threshold` | 5min | The renewal loop checks at least every half of this. Renewal itself falls due at half each subscription's granted timeout |

Tests override the fields directly to get an OS-assigned callback port and polling that never
fires.

## Callback Server

One `axum` route accepts any path, serves only `NOTIFY`, caps bodies at 64 KiB, and checks the
`SID`, `NT` and `NTS` headers independently. It binds the first free port in
`callback_port_range` on `0.0.0.0`. The callback URL every SUBSCRIBE sends uses one local
address, chosen before any speaker is known: RFC 1918 private first, CGNAT (where VPN tunnels
such as Tailscale live) last. The broker warns once per speaker that is on no subnet the host
has an address on.

## Source Layout

| Path | Contents |
|------|----------|
| `src/manager.rs` | `SonosEventManager`, `WatchGuard`, `WatchRegistry`, the `sublease` transport |
| `src/worker.rs` | The background thread and its command loop |
| `src/broker.rs` | `EventBroker`: registration, subscription upkeep, polling switches |
| `src/callback/` | Callback server (`server.rs`) and SID router (`router.rs`) |
| `src/events/` | `EnrichedEvent`, `EventData`, `EventSource`, and NOTIFY processing |
| `src/subscription/` | Subscription lifecycle and the first-event detector |
| `src/polling/` | Polling scheduler and per-service `poll_sonos` (one `match` over `Service`) |
| `src/firewall.rs` | Per-device firewall detection |
| `src/registry.rs` | Speaker/service registrations |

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
