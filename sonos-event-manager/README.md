# sonos-event-manager

> ⚠️ **INTERNAL CRATE - NOT FOR DIRECT USE**
> This crate is an **internal implementation detail** of the sonos-sdk workspace, bridging [`sonos-state`](../sonos-state) and [`sonos-stream`](../sonos-stream). It is published to crates.io as `sonos-sdk-event-manager` so that [`sonos-sdk`](../sonos-sdk) resolves as a dependency, but it is not intended for direct use and may change at any time without notice.

## Overview

`sonos-event-manager` provides reference-counted subscription management for Sonos device events. It is a **sync-first** facade over [`sonos-stream`](../sonos-stream): every async operation runs on a background worker thread with its own Tokio runtime, so nothing above this layer needs `async`/`await`.

## Architecture Role

```text
┌─────────────────┐     ┌──────────────────┐     ┌─────────────────────┐     ┌─────────────────┐
│   End Users     │────▶│    sonos-sdk     │────▶│ sonos-event-manager │────▶│  sonos-stream   │
│                 │     │  (Public API)    │     │     (Internal)      │     │   (Internal)    │
└─────────────────┘     └──────────────────┘     └─────────────────────┘     └─────────────────┘
                                 ▲                          ▲                          ▲
                                 │                          │                          │
                         Property Watchers          Reference Counting         Raw Event Processing
                         State Management           Subscription Lifecycle     UPnP/Polling Fallback
```

`sonos-state` sits alongside, owning the property store; this crate owns subscription lifetime.

## Responsibilities

- **Reference counting with a grace period**: one UPnP subscription per `(ip, service)`, held
  while any `WatchGuard` is, torn down 50 ms after the last one drops unless re-acquired.
  The counting, debounce and race handling are [`sublease`](https://crates.io/crates/sublease)'s;
  this crate supplies the transport.
- **Watched-set coordination**: a teardown clears the `WatchRegistry` (implemented by
  `sonos-state`) for that service, ordered against any concurrent `acquire_watch`.
- **Sync facade**: a worker thread owns the Tokio runtime and the `EventBroker`.

## Usage

```rust,ignore
let manager = SonosEventManager::new();
let guard = manager.acquire_watch(&speaker_id, "volume", ip, Service::RenderingControl)?;
let events = manager.take_events().expect("first call");
for event in events { /* ... */ }
drop(guard); // Unsubscribe 50 ms later, unless re-acquired
```

See [the spec](../docs/specs/sonos-event-manager.md) for the transport mapping and the
ordering rule `acquire_watch` depends on.

This crate has no examples of its own. The integrated behavior is demonstrated from the public
API:

```bash
cargo run -p sonos-sdk --example property_observer
cargo run -p sonos-sdk --example watch_grace_period_demo
```

## License

Licensed under either of [Apache License, Version 2.0](../LICENSE-APACHE) or
[MIT license](../LICENSE-MIT), at your option.

## See Also

- **[`sonos-sdk`](../sonos-sdk)** - the public API
- [`sonos-state`](../sonos-state) - reactive state management
- [`sonos-stream`](../sonos-stream) - Low-level event streaming and UPnP subscriptions
- [`sonos-api`](../sonos-api) - Core Sonos UPnP API definitions
