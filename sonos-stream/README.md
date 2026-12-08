# sonos-stream

> ⚠️ **INTERNAL CRATE - NOT FOR DIRECT USE**
> This crate is an **internal implementation detail** of the sonos-sdk workspace. It is published to crates.io as `sonos-sdk-stream` so that [`sonos-sdk`](../sonos-sdk) resolves as a dependency, but it is not intended for direct use and may change at any time without notice.

## Overview

`sonos-stream` provides low-level event streaming and subscription management for Sonos devices with automatic fallback between UPnP events and polling. It is the event pipeline underneath [`sonos-state`](../sonos-state), which in turn backs the public [`sonos-sdk`](../sonos-sdk) API.

## Architecture Role

```text
┌─────────────────┐     ┌──────────────────┐     ┌─────────────────┐     ┌─────────────────┐
│   End Users     │────▶│    sonos-sdk     │────▶│   sonos-state   │────▶│  sonos-stream   │
│                 │     │  (Public API)    │     │   (Internal)    │     │   (Internal)    │
└─────────────────┘     └──────────────────┘     └─────────────────┘     └─────────────────┘
                                                          ▲                       ▲
                                                          │                       │
                                                  Property Watchers        Event Streaming
                                                  State Management         UPnP Subscriptions
```

## Responsibilities

- **Event Processing**: Raw UPnP event handling, parsing, and enrichment
- **Subscription Lifecycle**: UPnP service subscription management with fallback
- **Network Resilience**: Firewall detection and polling fallback
- **Event Delivery**: One async event stream for UPnP and polling events alike

## Key Features

- **🔄 Transparent Event/Polling Switching**: Automatically switches between UPnP events and polling based on network conditions
- **🔥 Proactive Firewall Detection**: Once a device is known to be firewalled, its later registrations poll from the start
- **📡 Event Enrichment**: Every event carries its registration, speaker, service, source and observation instant
- **🛡️ Subscription Upkeep**: Renewal at half the granted timeout, and a fresh SUBSCRIBE when a speaker has forgotten the subscription
- **🔧 Resource Efficient**: Shared HTTP clients and connection pools

## Internal API Overview

`EventBroker::new` and `register_speaker_service` are async and must run on a Tokio runtime.
Consumers above this layer (`sonos-event-manager`) own that runtime on a background worker
thread and expose a sync API upward.

```rust,ignore
use sonos_stream::{EventBroker, Service};

let mut broker = EventBroker::new().await?;
let mut events = broker.event_iterator()?;

// Registering the same pair again returns the same ID and does nothing else.
let id = broker
    .register_speaker_service("192.168.1.100".parse()?, Service::AVTransport)
    .await?;

while let Some(enriched_event) = events.next_async().await {
    process_enriched_event(enriched_event);
}

broker.unregister_speaker_service(id).await?;
```

`event_iterator()` hands out the one receiver, so a second call fails. Dropping the broker
stops it: background and polling tasks are aborted, the callback server shuts down, and any
subscription still held is cancelled with an UNSUBSCRIBE. `next_async()` then returns `None`
once the queued events are drained.

## Event Types

The crate produces `EnrichedEvent` values carrying:

- **Event Data**: a service state snapshot, as one `EventData` variant
  - `AVTransport(AVTransportState)` - Transport state, track info, position, metadata
  - `RenderingControl(RenderingControlState)` - Volume, mute, bass, treble, loudness
  - `ZoneGroupTopology(ZoneGroupTopologyState)` - Group membership and network topology
  - `GroupRenderingControl(GroupRenderingControlState)` - Group volume and mute
  - `GroupManagement(GroupManagementState)` - Group coordinator and member state
- **Event Source**: `EventSource::UPnPNotification { subscription_id }` or `EventSource::PollingDetection { poll_interval }`
- **Context**: `registration_id`, `speaker_ip`, `service` and `observed_at`: the monotonic
  instant the values were observed (NOTIFY arrival, or when the poll request went out), which
  is what consumers order writes by

A poll fills every field it can read and is emitted only when the state differs from the
previous poll. A NOTIFY fills the fields the speaker sent: all of them in the first one after a
SUBSCRIBE, the changed ones after that.

## Network Resilience

The crate handles various network conditions transparently:

- **UPnP Events Available**: Real-time event notifications (preferred)
- **Firewall Blocked**: Detection and immediate polling fallback
- **No First Event**: polling when a subscription's initial NOTIFY never arrives. Silence after
  it is an idle speaker, which stays on events
- **Lost Subscription**: polling when the speaker drops the subscription and resubscribing fails
- **Subscription Failures**: Robust error handling with polling as safety net

## Dependencies

This internal crate depends on:

- [`callback-server`](../callback-server) - HTTP server for UPnP event callbacks and firewall detection
- [`sonos-api`](../sonos-api) - Service definitions, operations and event parsers


## Performance Characteristics

- **Low Latency**: Direct UPnP event processing when available
- **Predictable polling**: A fixed `base_polling_interval`, with error backoff capped at `max_polling_interval`
- **Memory Efficient**: Shared HTTP connection pools and event processors
- **CPU Efficient**: Event-driven architecture with polling only as fallback

## Configuration

None. `EventBroker::new()` always runs on the crate-private `BrokerConfig::default()`:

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

## Integration with sonos-state

The `sonos-state` crate consumes this crate through `sonos-event-manager`:

1. **Event Processing**: the event manager owns an `EventBroker` on a background worker thread
2. **Event Conversion**: `sonos-state`'s decoder converts `EnrichedEvent` → `PropertyChange`
3. **State Updates**: changes are applied to the store and watchers are notified
4. **Subscription Management**: subscriptions are created on demand, as properties are watched

## Error Handling

`BrokerError` is the one error the API returns. It wraps a `RegistryError` (unknown
registration, or the registration cap is full) or a `PollingError` (a registration whose
SUBSCRIBE failed could not fall back to polling either), or reports that the callback server
could not start or that the event iterator was already taken. A failed SUBSCRIBE on its own is
not an error: the registration polls instead.

## Thread Safety

- `EventBroker` is `Send + Sync`; its methods take `&self` apart from `event_iterator`
- It must be created inside a Tokio runtime, which its background tasks then run on
- Blocking SOAP and GENA calls run on Tokio's blocking pool, so an unreachable speaker does
  not hold the runtime thread. The exception is a subscription still held when the broker is
  dropped: its UNSUBSCRIBE is sent from `Drop`, on the runtime thread. Unregister first to
  avoid that

## Development Notes

**For sonos-sdk workspace maintainers**:

- Event enrichment happens in `events/processor.rs`
- Subscription lifecycle in `subscription/manager.rs`
- Per-service polling in `polling/strategies.rs` (one `match` over `Service`)
- Firewall detection integration in `broker.rs`

## License

Licensed under either of [Apache License, Version 2.0](../LICENSE-APACHE) or
[MIT license](../LICENSE-MIT), at your option.

## See Also

- [`sonos-sdk`](../sonos-sdk) - the public API
- [`sonos-state`](../sonos-state) - reactive state management
- [`callback-server`](../callback-server) - UPnP event callback infrastructure
- [`sonos-api`](../sonos-api) - Core Sonos UPnP API definitions
