# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

> **IMPORTANT: AI agents must read and follow the rules in [AGENTS.md](AGENTS.md) before making any changes to this repository.** This includes reading the relevant SPEC file before working on any crate, keeping documentation up to date, and following the standard development workflow.

## Project Overview

This is a Rust-based modular SDK for interacting with Sonos devices via their UPnP/SOAP interface. The project is structured as a Cargo workspace with multiple interdependent crates, each handling a specific aspect of Sonos device communication.

> **Project Status**: See [docs/STATUS.md](docs/STATUS.md) for the service completion matrix and development roadmap.

## Development Commands

### Building
```bash
# Build entire workspace
cargo build

# Build specific crate. Note the published package names differ from the
# directory names for every crate except sonos-sdk and sonos-api.
cargo build -p sonos-sdk
cargo build -p sonos-api
cargo build -p sonos-sdk-discovery      # sonos-discovery/
cargo build -p sonos-sdk-state          # sonos-state/
cargo build -p sonos-sdk-events         # sonos-events/

# Release build
cargo build --release
```

### Testing
```bash
# Run all tests (this is what CI runs)
cargo test --workspace --features sonos-sdk/test-support --locked

# Test specific crate (`--features` is package-scoped, so the sonos-sdk
# feature can only be named when sonos-sdk is in the selection)
cargo test -p sonos-api
cargo test -p sonos-sdk-discovery
cargo test -p sonos-sdk-events
cargo test -p sonos-sdk --features test-support

# Run tests with output
cargo test --workspace --features sonos-sdk/test-support -- --nocapture
```

> Bare `cargo test` fails to compile. See [docs/CONTRIBUTING.md](docs/CONTRIBUTING.md) for
> the full pre-push command set and what each flag is for.

### Running Examples
```bash
# Interactive CLI for testing operations (sonos-api)
cargo run -p sonos-api --example cli_example

# Reactive state management examples (sonos-sdk)
cargo run -p sonos-sdk --example property_observer
cargo run -p sonos-sdk --example sdk_demo

# State layer example (sonos-sdk-state - internal)
cargo run -p sonos-sdk-state --example minimal_example
```

### Linting and Formatting
```bash
# Format code
cargo fmt

# Run clippy
cargo clippy

# Check without building
cargo check
```

## Workspace Architecture

### Core Crates

#### Public-Facing Crates (User APIs)

**sonos-sdk** - High-level SDK facade
- Primary entry point for end users
- Re-exports the property value and change-event types from sonos-state and the operation
  response types from sonos-api. Discovery is internal; only `Device` is re-exported, under
  `test-support`
- Sync-first, DOM-like interface for controlling Sonos speakers

**sonos-api** - High-level type-safe API layer (largest crate)
- Implements the `UPnPOperation` trait for all UPnP operations
- Provides `SonosClient::execute_enhanced()` for operation execution, plus
  `subscribe()`/`subscribe_with_timeout()` for UPnP event subscriptions
- Covers the eleven services in the `Service` enum: AVTransport (30 ops),
  RenderingControl (16 ops: Get/Set Volume, Mute, Bass, Treble, Loudness, EQ,
  RoomCalibrationStatus + SetRelativeVolume, GetOutputFixed), GroupRenderingControl
  (6 ops), GroupManagement (4 ops),
  ZoneGroupTopology (1 op), DeviceProperties (5 ops: GetZoneAttributes, Get/Set
  LEDState, Get/Set ButtonLockState), AlarmClock (4 ops: ListAlarms, CreateAlarm, UpdateAlarm, DestroyAlarm), HTControl (4 ops:
  Get/Set IRRepeaterState, Get/Set LEDFeedbackState; home-theater speakers only), ContentDirectory (2 ops: Browse,
  GetSystemUpdateID; `browse_children()` pages Browse and `DidlObject::parse_list()` reads
  its DIDL-Lite for any container: queue, favorites, playlists), AudioIn (2 ops:
  Get/SetLineInLevel; line-in speakers only), Queue (no ops: its events carry the queue's
  version; Browse of `Q:0` reads the tracks)
- Stateless design - no device state; each operation is independent
- Owns the HTTP transport as the private `soap` module (`sonos-api/src/soap/`): one
  process-wide `SoapClient` over a shared `ureq` 3 agent (1.5 s connect, 10 s response,
  10 s body). A host that could not be reached fails at once for 30 s, unless
  something proves it back: any response, or `SonosClient::mark_reachable(ip)`, which
  sonos-sdk calls for speakers discovery just read and sonos-events for every NOTIFY.
  sonos-events' own requests use `always_attempting()` clients, which skip the check.
  `call()` returns the raw response body as a `String` after rejecting SOAP
  faults and malformed envelopes (a quick-xml scan), so callers can trust an `Ok`.
  GENA SUBSCRIBE/renew/UNSUBSCRIBE answered with a non-2xx status return
  `ApiError::HttpStatus(u16)`; `ApiError` is `#[non_exhaustive]`

#### Internal Crates (Workspace-only)

**sonos-state** - Reactive state management
- Sync-first API: a store of current values plus a change-event stream. No `.await` required
- Change delivery is a reference-counted set of watched `(speaker_id, property_key)` pairs plus
  an `EventFanout` that gives each subscriber its own unbounded `std::sync::mpsc` queue.
  Deliberately **not** `tokio::sync::watch`/`broadcast` — `blocking_recv()` panics inside a
  Tokio runtime, and a bounded ring buffer would drop events for slow consumers
- Only watched pairs emit events, so nothing decodes or fans out work nobody asked for
- Automatic UPnP subscription management with reference counting
- Demand-driven subscription lifecycle (subscribes only when properties are watched)
- Supports Volume, Mute, Bass, Treble, Loudness, PlaybackState, Position, CurrentTrack, GroupVolume, GroupMute, GroupMembership and more (see `sonos-state/src/property.rs`)
- Main entry point: `StateManager` with `register_watch()`, `iter()` and `get_property::<P>(speaker_id)`

**sonos-discovery** - Network device discovery
- SSDP-based discovery of Sonos devices on local network
- Provides simple `get()` and `get_with_timeout()` functions
- `get_iter()` yields each device as soon as its description is fetched (kept public for a
  planned sonos-cli startup screen)
- Automatic device filtering and deduplication
- `get_from_ips()` reads the speakers at known addresses without SSDP
- Called by `sonos-sdk`'s `SonosSystem::new()` and `SonosSystem::from_ips()`; `sonos-sdk`
  re-exports only `Device`, under `test-support`

**sonos-events** (package `sonos-sdk-events`) - UPnP event subscriptions
- Used only by sonos-state. Public surface is eight types: `SonosEventManager`,
  `WatchGuard`, `WatchRegistry`, `EventManagerError`, `EnrichedEvent`, `EventData`,
  `EventSource`, `RegistrationId`. Everything else is crate-private
- `SonosEventManager` is a sync facade. `acquire_watch()` returns a `WatchGuard` that holds
  one lease on the `(ip, service)` subscription; subscriptions are reference counted by the
  `sublease` crate's keyed pool, with a 50 ms teardown grace period after the last guard drops
- One background thread (`sonos-events`, `src/worker.rs`) runs one current-thread Tokio
  runtime. It owns the callback server and one task per `(ip, service)` registration, and
  drives the `sublease` pool's grace-period teardowns from its own loop. It never awaits
  network I/O: every SUBSCRIBE, RENEW, UNSUBSCRIBE and poll runs on Tokio's blocking pool
- Each registration is a pure state machine (`src/registration/machine.rs`,
  `Machine::handle(Input, now) -> Vec<Action>`) run by its own task
  (`src/registration/task.rs`). It renews at half the grant, retries a failed SUBSCRIBE
  or RENEW with backoff (2 s doubling to 150 s), and resubscribes at once when a RENEW
  is answered 412 or the subscription expired. Until it is closed it is always
  subscribing, subscribed or polling
- Callback server (`src/callback/`): an `axum` server with a single catch-all route,
  NOTIFY-only, 64 KiB body cap, independent SID/NT/NTS validation; `EventRouter` hands each
  NOTIFY to the worker, which routes it by SID to the registration's task
- Polls a service (every 5 s, errors back off to 30 s, never gives up) while events do
  not arrive: a failed SUBSCRIBE (retried until it succeeds; first poll 5 s later), no
  NOTIFY within 1 s of a SUBSCRIBE (first poll at once; the device is reported silent at
  15 s), or a device the worker already marked silent (first poll at once). A NOTIFY on
  the live SID stops polling; a speaker that has sent its first NOTIFY never polls for
  being idle
- NOTIFYs and polls both become `EnrichedEvent`s carrying sonos-api's state type in
  `EventData` and an `EventSource` saying where they came from. Each registration task
  sends them straight to the consumer's `std::sync::mpsc::Sender`;
  `SonosEventManager::new()` returns the receiver with the manager

### Key Design Patterns

**UPnPOperation Trait** - Central abstraction for all operations:
```rust
pub trait UPnPOperation {
    type Request: Serialize + Validate;
    type Response: for<'de> Deserialize<'de>;

    const SERVICE: Service;
    const ACTION: &'static str;

    fn build_payload(request: &Self::Request) -> Result<String, ValidationError>;
    fn parse_response(xml: &str) -> Result<Self::Response, ApiError>;
}
```

`build_payload` validates the request before serializing it, so an invalid request
fails without a network round trip. Operations are declared through the
`define_upnp_operation!`/`define_operation_with_response!` macros in
`sonos-api/src/operation/macros.rs`, which generate the `{Op}Request` struct, the
`UPnPOperation` impl, and a snake_case builder function (`PlayOperation` ->
`play_operation`) returning an `OperationBuilder`.

`parse_response` takes the raw response body as `&str`. The `soap` module hands back
text rather than a DOM: it owns transport and fault detection, while response *shape* is
service-specific and belongs to the operation.

**Stateless Design** - No device state management. Each operation is independent; the only shared state is the SOAP client's HTTP connection pool and its memo of unreachable hosts.

**Type Safety** - Strong typing for all requests and responses with serde serialization.

**Modular Services** - Operations grouped by UPnP service (AVTransport, RenderingControl, etc.).

**Resource Efficiency** - All clients share a singleton SOAP client with shared HTTP connection pool, reducing memory usage by ~95% in multi-client scenarios.

**Reference-Counted Observable Pattern** - Used in sonos-events (`SonosEventManager`) for efficient subscription management:
- First property watcher creates UPnP subscription (ref count 0→1)
- Multiple watchers share same subscription without duplication
- Last watcher dropping triggers cleanup after a 50 ms grace period (ref count 1→0)

**Multi-Layer Architecture** - Clear separation of concerns. `sonos-api` and
`sonos-discovery` are leaves with no workspace dependencies; everything else builds on them:
```
End Users → sonos-sdk → sonos-state → sonos-events → sonos-api
                                    → sonos-api
                                    → sonos-discovery
```

**Event Transparency with Fallback** - sonos-events switches between the two sources:
- Prefers real-time UPnP events when available
- Polls a registration whose SUBSCRIBE failed or whose first NOTIFY did not arrive within
  1 s, so the first state never waits on a late NOTIFY; a device with none by 15 s is
  remembered as silent, so its next registration polls at once
- One event stream whatever the source; `EventSource` says which

## Typical Development Workflow

### For Reactive Applications (Recommended)

1. **Device Discovery**: Use `sonos-discovery::get()` to find devices
2. **State Management**: Create `StateManager` from `sonos-state` crate
3. **Property Watching**: Use `register_watch(speaker_id, P::KEY)` to mark a pair as
   watched, or call `start_events()` and then `event_manager()`'s `acquire_watch(...)` to
   also open the UPnP subscription for as long as the returned guard lives. Then block on
   `iter()`
4. **Property Access**: Use `get_property<P>(speaker_id)` for non-reactive property access
5. **Testing**: Use the `property_observer` example to test state management

### For Direct Control (Lower-level)

1. **Device Discovery**: Use `sonos-discovery::get()` to find devices
2. **Operation Construction**: Create typed requests using structs from `sonos-api`
3. **Execution**: Build a `ComposableOperation` with the service's builder function, then send it with `SonosClient::execute_enhanced()`
4. **Testing**: Use the CLI example to test operations interactively

## Common Patterns

### Reactive State Management (Recommended)

Sync-first: register the watches you care about, then block on the change iterator.
The new value rides along on the event, so a burst of queued events shows every
value rather than the latest one repeated.

```rust
use sonos_state::property::SonosProperty;
use sonos_state::{PropertyChange, SpeakerId, StateManager, Volume};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Create state manager (sync - no .await)
    let manager = StateManager::new();

    // Discover and add devices
    let devices = sonos_discovery::get();
    manager.add_devices(devices.clone())?;

    let speaker_id = SpeakerId::new(&devices[0].id);

    // Non-reactive read of whatever the store already has
    if let Some(volume) = manager.get_property::<Volume>(&speaker_id) {
        println!("Current volume: {}%", volume.0);
    }

    // Register interest. Only watched (speaker, property) pairs emit events.
    manager.register_watch(&speaker_id, Volume::KEY);

    // Blocking iteration over changes
    for event in manager.iter() {
        if let PropertyChange::Volume(volume) = &event.change {
            println!("Volume changed: {}%", volume.0);
        }
    }

    Ok(())
}
```

See `sonos-state/examples/minimal_example.rs` for the full version including the
UPnP subscription each watch needs. Most end users should reach for `sonos-sdk`'s
`Speaker`/`Group` handles instead of driving `StateManager` directly.

### Basic Operation Execution (Resource Efficient)
```rust
use sonos_api::{services::av_transport, SonosClient};

// SonosClient::new() automatically uses shared SOAP client for efficiency
let client = SonosClient::new();
let play = av_transport::play_operation("1".to_string()).build()?;
client.execute_enhanced("192.168.1.100", play)?;
```

### Multiple Client Usage (Shares HTTP Resources)
```rust
// All clients automatically share the same HTTP agent and connection pool
let client1 = SonosClient::new(); // Efficient shared resources
let client2 = SonosClient::new(); // Shares same HTTP agent as client1
```

### Device Discovery
```rust
use sonos_discovery::get;

let devices = get();
for device in devices {
    println!("Found {} at {}", device.name, device.ip_address);
}
```

### Event Subscriptions
```rust
use sonos_api::{Service, SonosClient};

let client = SonosClient::new();
// Returns a ManagedSubscription that renews and unsubscribes on drop.
// `subscribe_with_timeout` takes an explicit lifetime instead of the 1800s default.
let subscription = client.subscribe(
    "192.168.1.100",
    Service::AVTransport,
    "http://192.168.1.50:8080/callback",
)?;
```

## Adding New Operations

### Adding UPnP Operations (sonos-api)
1. Create request/response structs with serde derives
2. Declare the operation with `define_upnp_operation!` (or implement `UPnPOperation`
   directly) giving `SERVICE`, `ACTION`, `build_payload()` and `parse_response()`, plus a
   `Validate` impl for the generated request struct
3. Add to appropriate service module in `sonos-api/src/services/`
4. Write comprehensive tests for payload construction and response parsing
5. Update the CLI example if the operation should be exposed for testing

### Adding Reactive Properties (sonos-state)
1. Define property struct implementing the `Property` trait
2. Implement `SonosProperty`: `KEY`, `SCOPE` (Speaker/Group), `SERVICE`, and
   `to_change()`. `to_change()` defaults to `None`, and a property that returns `None`
   updates the store but emits no `ChangeEvent` — override it or the property is
   unwatchable
3. Add a `PropertyChange` variant and decode into it in `sonos-state/src/decoder.rs`
4. Add property type to `sonos-state/src/lib.rs` exports
5. Test with the `property_observer` example

### Adding Event Types (sonos-events)
- Add an `EventData` variant in `sonos-events/src/events/types.rs`
- Convert sonos-api's event into it in `convert_api_event_data`
  (`sonos-events/src/events/processor.rs`)
- Add a polling arm in `poll_sonos` (`sonos-events/src/polling/strategies.rs`)
- The callback server, subscriptions and `SonosEventManager` usually need no changes:
  they work per `(ip, Service)` and do not look at the event body

## Testing Strategy

- Unit tests for all operations covering payload construction and response parsing
- Integration tests using the CLI example for end-to-end validation
- Mock tests for network operations using fixtures
- Property-based tests for edge cases with `proptest` (sonos-api, sonos-sdk, sonos-state); captured device-description fixtures in sonos-discovery

## Key Dependencies

### External Libraries by Purpose
- **Async Runtime**: `tokio` (`rt`, `sync`, `time`, `macros`; sonos-events adds `net`, and `io-util` is dev-only) - Used only by sonos-events, inside its one background thread. sonos-state and sonos-sdk are sync
- **XML**: `quick-xml` + `serde` - the single XML parser across the workspace. Used for SOAP request/response bodies, UPnP event `LastChange` payloads, DIDL-Lite metadata, SSDP device descriptions and SOAP fault scanning. There is no hand-rolled XML anywhere
- **HTTP**:
  - `ureq` 3 (blocking, one workspace version, `default-features = false` so no TLS) - SOAP/GENA transport in sonos-api's private `soap` module and device-description fetching in sonos-discovery
  - `axum` - HTTP server framework for the single NOTIFY route of sonos-events' callback server
  - `reqwest` - **dev-dependency only**, the test client that drives sonos-events' callback server end to end
- **URLs**: `url` - parsing SSDP `LOCATION` and topology `location` values in sonos-discovery and sonos-state
- **Concurrency**: `parking_lot` - non-poisoning locks (Drop safety) in sonos-state
- **Subscription pooling**: `sublease` (0.2.1) - keyed, reference-counted pool with RAII leases and a debounced teardown, used by sonos-events. Its `ManualTimer` is driven by the event worker's loop, so there is no timer thread. No dependencies of its own
- **Error Handling**: `thiserror` (2.x) - all error types are derived; no hand-written `Display`/`Error` impls remain
- **Tracing**: `tracing` - Distributed logging and diagnostics
- **Macros**: `paste` - identifier concatenation in sonos-api's operation macros

### Crate Dependencies Overview
```
sonos-sdk ──┬── sonos-state ──┬── sonos-events ──┬── sonos-api
            │                 │                  └── sublease
            │                 ├── sonos-api
            │                 └── sonos-discovery
            ├── sonos-api
            └── sonos-discovery
```
`sonos-api` and `sonos-discovery` depend on no other workspace crate. `sonos-sdk` has
no dependency on sonos-events; it reaches `WatchGuard` through sonos-state's re-export.

## Important Notes

- Every crate's API is blocking. The only async code is inside sonos-events, which runs it
  on its own background thread behind the sync `SonosEventManager`. The public
  `sonos-sdk` and `sonos-state` surfaces are sync — no `.await`
- Device communication happens on port 1400 typically
- Event subscriptions require firewall configuration for callbacks - automatic fallback to polling provided
- The project uses standard Rust 2021 edition features
- **User-Facing APIs**: Only sonos-sdk and sonos-api are intended for direct use
- **Internal Crates**: sonos-state, sonos-events, sonos-discovery are workspace implementation details (published to crates.io as transitive dependencies)