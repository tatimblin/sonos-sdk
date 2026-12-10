# Event Types Patterns

## Overview

A service's state type carries the complete state information received from UPnP events or
polling. It lives in **`sonos-api/src/services/{service}/state.rs`** as `{Service}State`.
`sonos-events/src/events/types.rs` holds only the `EventData` enum that wraps those types.

Both paths converge on the same type — `{Service}Event::into_state()` for UPnP events,
`state::poll()` for polling — which is what keeps events and polling in parity.

## State Struct Pattern

### Basic Structure

```rust
/// Complete {Service} event data containing all state information
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct NewServiceState {
    /// Description of what this field represents
    pub field1: Option<String>,

    /// Description of numeric field
    pub field2: Option<u32>,

    /// Boolean state
    pub enabled: Option<String>,  // Note: UPnP sends as string "true"/"false" or "1"/"0"
}
```

### Why Option<T>?

UPnP events often contain partial updates. A speaker might send:
- Only changed fields
- Different fields depending on the event trigger
- Missing fields for unsupported features

Using `Option<T>` allows:
- Partial event deserialization
- Distinguishing between "not present" and "empty value"
- Safe field access without panics

## EventData Enum

`EventData` in `sonos-events/src/events/types.rs` is the unified payload type. Each variant
is named for its service with **no `Event` suffix**, and wraps the canonical State type
from `sonos-api`:

```rust
#[non_exhaustive]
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

    // Add new variants here
}
```

`EventData` is `#[non_exhaustive]`, so the new variant is not a breaking change, and
sonos-state's `decode_event` already has a wildcard arm for it. That arm decodes it to
nothing: give it a real arm (implement-service-state) for its properties to reach users.

`EventData` carries no service accessor. The originating `Service` travels on the
enclosing `EnrichedEvent`, so the payload never has to re-derive it — and there is no map
that can disagree with the event's own routing.

## Existing State Type Examples

Every service state struct is `#[non_exhaustive]` and derives `Default`, so adding a
field for a newly modelled event variable is not a breaking change. Other crates
(sonos-events, sonos-state, their tests) cannot use a struct literal: they start from
`State::default()` and assign fields. A new state type follows the same pattern.

### AVTransportState (Transport State)

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct AVTransportState {
    pub transport_state: Option<String>,      // PLAYING, PAUSED_PLAYBACK, STOPPED
    pub transport_status: Option<String>,     // OK, ERROR_OCCURRED
    pub current_track_uri: Option<String>,    // URI of current track
    pub track_duration: Option<String>,       // HH:MM:SS format
    pub track_metadata: Option<String>,       // DIDL-Lite XML
    pub rel_time: Option<String>,             // Playhead HH:MM:SS (poll only)
    pub rel_count: Option<u32>,               // 1-based track number, 0 = none
    pub play_mode: Option<String>,            // NORMAL, REPEAT_ALL, SHUFFLE
    pub crossfade_mode: Option<String>,       // "0" off, "1" on
    pub next_track_uri: Option<String>,       // Event-only; a poll leaves None
    pub next_track_metadata: Option<String>,  // Event-only
    pub queue_length: Option<u32>,            // NumberOfTracks
    pub sleep_timer_generation: Option<u32>,
    pub current_transport_actions: Option<String>,
    pub current_valid_play_modes: Option<String>, // Event-only
    pub av_transport_uri: Option<String>,
    pub av_transport_uri_metadata: Option<String>,
    pub alarm_running: Option<bool>,          // Event-only
    pub snooze_running: Option<bool>,         // Event-only
}
```

### RenderingControlState (Audio Settings)

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct RenderingControlState {
    pub master_volume: Option<String>,        // 0-100 as string
    pub lf_volume: Option<String>,            // Left front channel
    pub rf_volume: Option<String>,            // Right front channel
    pub master_mute: Option<String>,          // "true"/"false" or "1"/"0"
    pub lf_mute: Option<String>,
    pub rf_mute: Option<String>,
    pub bass: Option<String>,                 // -10 to +10
    pub treble: Option<String>,               // -10 to +10
    pub loudness: Option<String>,             // Boolean as string
    pub other_channels: std::collections::HashMap<String, String>,
}
```

### ZoneGroupTopologyState (Complex Nested)

For complex hierarchical data, use nested structs. The nested types are
`#[non_exhaustive]` too; they have required fields and no `Default`, so each has a
`new(...)` constructor instead (`ZoneGroupMemberInfo::new(uuid, location, zone_name)`
fills the rest with defaults):

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ZoneGroupTopologyState {
    pub zone_groups: Vec<ZoneGroupInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ZoneGroupInfo {
    pub coordinator: String,
    pub id: String,
    pub members: Vec<ZoneGroupMemberInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ZoneGroupMemberInfo {
    pub uuid: String,
    pub location: String,
    pub zone_name: String,
    pub software_version: String,
    pub boot_seq: u32,
    pub network_info: NetworkInfo,
    pub satellites: Vec<SatelliteInfo>,
}
```

## Field Naming Conventions

| UPnP XML Element | Rust Field Name | Notes |
|-----------------|-----------------|-------|
| `CurrentTransportState` | `transport_state` | Drop "Current" prefix, snake_case |
| `CurrentVolume` | `master_volume` | Add channel qualifier |
| `ZoneName` | `zone_name` | Direct snake_case |
| `WirelessMode` | `wireless_mode` | Direct snake_case |

## Type Conversions

| UPnP Type | Rust Type | Notes |
|-----------|-----------|-------|
| String | `Option<String>` | Default for text |
| ui2, ui4 | `Option<u32>` or `Option<String>` | Often received as string |
| Boolean | `Option<String>` | UPnP sends "1"/"0" or "true"/"false" |
| XML (DIDL-Lite) | `Option<String>` | Store raw, parse later |
| Time (HH:MM:SS) | `Option<String>` | Parse in decoder layer |

## Testing Patterns

These tests live in sonos-events, outside sonos-api, so the `#[non_exhaustive]` State
cannot be built with a struct literal. Start from `default()` and assign fields:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_event_creation() {
        let mut event = NewServiceState::default();
        event.field1 = Some("value".to_string());

        assert!(event.field1.is_some());
        assert!(event.field2.is_none());
    }

    #[test]
    fn test_event_data_wraps_state() {
        let event = EventData::NewService(NewServiceState::default());

        assert!(matches!(event, EventData::NewService(_)));
    }

}
```

## Checklist for New State Types

- [ ] `{Service}State` defined in `sonos-api/src/services/{service}/state.rs` with
      `#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]` and
      `#[non_exhaustive]`
- [ ] All fields are `Option<T>`
- [ ] Doc comments on struct and fields
- [ ] `{Service}Event::into_state()` in `events.rs` produces it
- [ ] `state::poll()` produces it
- [ ] `EventData::{Service}({Service}State)` variant added
- [ ] `convert_api_event_data()` arm added in `sonos-events/src/events/processor.rs`
- [ ] Unit tests for creation
- [ ] `PartialEq` is stable across polls of an unchanged device — the registration task
      delivers a poll only when it differs from the last one
