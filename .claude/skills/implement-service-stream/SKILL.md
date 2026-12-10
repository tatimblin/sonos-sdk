---
name: implement-service-stream
description: Add event streaming support for a Sonos service in sonos-events. Implements event types, event processor integration, and polling fallback strategies. Use after implementing the service in sonos-api.
---

# Implement Service Stream Layer

## Overview

This skill adds event streaming support for a UPnP service to the sonos-events crate. It handles:
1. **State Type** - Define the canonical `{Service}State` in sonos-api
2. **Event Processing** - Convert sonos-api events into `EventData` variants
3. **Polling Fallback** - Implement a polling strategy for when UPnP events do not arrive

## Prerequisites

- Service already implemented in sonos-api (operations, events)
- Understanding of what state changes the service produces
- Access to a Sonos speaker for testing

## Quick Start

```bash
# 1. List existing event types
python .claude/skills/implement-service-stream/scripts/analyze_stream_events.py --list

# 2. Check what's already implemented for a service
python .claude/skills/implement-service-stream/scripts/analyze_stream_events.py --service AVTransport

# 3. After implementation, test polling
python .claude/skills/implement-service-stream/scripts/test_polling.py <speaker_ip> NewService
```

## Workflow

### Step 1: Define the Canonical State Type

The canonical per-service state type lives in **sonos-api**, not sonos-events. Both the
UPnP event path and the polling path produce it, which is what keeps the two in parity.

Add `sonos-api/src/services/new_service/state.rs`:

```rust
//! Canonical NewService service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use crate::SonosClient;

/// Complete NewService service state.
///
/// `#[non_exhaustive]` so a newly modelled event variable can be added as a field
/// without a breaking change; other crates build it from `NewServiceState::default()`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct NewServiceState {
    /// Description of field1
    pub field1: Option<String>,

    /// Description of field2
    pub field2: Option<u32>,
}

/// Poll a speaker for complete NewService state.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<NewServiceState> {
    let info = client.execute_enhanced(ip, super::get_state_operation().build()?)?;

    Ok(NewServiceState {
        field1: Some(info.field1),
        field2: Some(info.field2),
    })
}
```

**Key conventions:**
- Use `Option<T>` for every field — a UPnP event carries only what changed, and a poll may
  not be able to read every field (a property with no Get operation is always `None` when
  polled)
- Derive `Debug, Clone, Default, Serialize, Deserialize, PartialEq`. `PartialEq` is
  load-bearing: the registration task compares each poll with the last one and delivers it
  only when it differs
- Add doc comments for each field
- The UPnP event struct `NewServiceEvent` lives in `events.rs` and converts to this type
  through `into_state()`

### Step 2: Add EventData Variant

Update the `EventData` enum in `sonos-events/src/events/types.rs`. The variant is named
for the service with **no `Event` suffix**, and it wraps the sonos-api State type:

```rust
pub enum EventData {
    /// AVTransport service state
    AVTransport(AVTransportState),

    /// RenderingControl service state
    RenderingControl(RenderingControlState),

    /// ZoneGroupTopology service state
    ZoneGroupTopology(ZoneGroupTopologyState),

    /// GroupManagement service state
    GroupManagement(GroupManagementState),

    /// GroupRenderingControl service state
    GroupRenderingControl(GroupRenderingControlState),

    /// NewService service state
    NewService(NewServiceState),  // Add new variant
}
```

Import the State type next to the others at the top of `types.rs`:

```rust
pub(crate) use sonos_api::services::new_service::state::NewServiceState;
```

`EventData` has no `service_type()` method. The originating service travels on the
enclosing `EnrichedEvent`, not on the payload.

### Step 3: Add Event Processor Case

Update `convert_api_event_data()` in `sonos-events/src/events/processor.rs`. The incoming
event is type-erased, so the arm downcasts it and calls `into_state()`:

```rust
fn convert_api_event_data(
    service: sonos_api::Service,
    api_event_data: Box<dyn std::any::Any + Send + Sync>,
) -> Result<EventData, String> {
    // ... `use` lines and the `mismatch` closure ...

    Ok(match service {
        // ... existing arms ...

        sonos_api::Service::NewService => EventData::NewService(
            api_event_data
                .downcast::<sonos_api::services::new_service::NewServiceEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        // New-service wildcard: ... (keep it, add your arm above it)
        _ => return Err(format!("no EventData for {service:?}: add an arm here")),
    })
}
```

`Service` is `#[non_exhaustive]`, so this match ends in a wildcard arm and rustc does **not**
flag a missing arm: without one the service's NOTIFYs are logged at `warn` and dropped. Find
every such arm with `grep -rn "New-service wildcard" sonos-events/src sonos-state/src`.

### Step 4: Add a Polling Arm

Add an arm to the `match` in `poll_sonos()` in `sonos-events/src/polling/strategies.rs`.
Each arm is a non-capturing closure that calls the service's blocking sonos-api `poll()` and
wraps the result in its `EventData` variant; `poll_sonos` runs it on `spawn_blocking`.
Change detection is the registration task's job: it compares consecutive `EventData` values
with `PartialEq`, so a poll never compares fields itself.

```rust
let poll: fn(&SonosClient, &str) -> Result<EventData, ApiError> = match service {
    // ... existing arms ...
    Service::NewService => |client, ip| {
        new_service::state::poll(client, ip).map(EventData::NewService)
    },
    // New-service wildcard: ... (keep it, add your arm above it)
    _ => return Err(PollingError::Unsupported(service)),
};
```

`Service` is `#[non_exhaustive]`, so a new variant without an arm is not a compile error: it
falls into the wildcard, which sends no request and returns `PollingError::Unsupported`, so the
registration never delivers a polled state.
An action-only service (one with no Get operations, like GroupManagement) returns a constant
state from its arm without a request, so no change is seen after the first poll.

### Step 5: Add Tests

Event parsing is tested in sonos-api, next to `into_state()`, preferably against a real
captured NOTIFY. In sonos-events, add a test in `src/events/processor.rs` that parses a NOTIFY
with `EventProcessor` and converts it with `convert_api_event_data`: it fails if the arm is
missing, because the wildcard returns an error. The polling arm itself only runs against a real
speaker (see Step 6).

A service with no typed properties yet still needs an arm in sonos-state's `decode_event`
(returning `vec![]`) so the `New-service wildcard` there stays unreached. Its NOTIFYs then
reach consumers as diagnostics (`Speaker::watch_diagnostics()`) as soon as something holds a
subscription to it.

### Step 6: Verify

```bash
# Run tests
cargo test -p sonos-sdk-events

# Test polling against real speaker
python .claude/skills/implement-service-stream/scripts/test_polling.py <speaker_ip> NewService
```

## Files Modified

| File | Changes |
|------|---------|
| `sonos-api/src/services/{service}/state.rs` | Add `{Service}State` + `poll()` |
| `sonos-api/src/services/{service}/events.rs` | Add `{Service}Event` + `into_state()` |
| `sonos-events/src/events/types.rs` | Add EventData variant wrapping `{Service}State` |
| `sonos-events/src/events/processor.rs` | Add case in `convert_api_event_data()` |
| `sonos-events/src/polling/strategies.rs` | Add an arm to the `match` in `poll_sonos()` |

## Common Issues

### Event Fields Mismatch
If the sonos-api event has different field names than expected, check:
- The actual XML structure from UPnP events
- The getter methods on the sonos-api event struct

### Polling Not Detecting Changes
- Ensure the State type's `PartialEq` is stable across polls of an unchanged device — the
  registration task compares consecutive polls with it, so a field that differs every time
  (a timestamp, say) looks like a change on every poll
- Check that `poll()` reads all relevant state
- A field with no Get operation is always `None` when polled and can only change via events

## References

- [Event Types Patterns](references/event-types-patterns.md)
- [Processor Patterns](references/processor-patterns.md)
- [Polling Strategy Patterns](references/polling-strategy-patterns.md)
