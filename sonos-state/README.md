# sonos-state

Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Published to crates.io as a transitive dependency; not intended for direct use, and its API carries no stability promise.

Provides property storage, change detection, and event iteration for the SDK.

> **Using this from an application?** Use [`sonos-sdk`](../sonos-sdk), which wraps everything here behind a DOM-like interface for accessing speaker properties.

## Overview

`sonos-state` provides the backing state management infrastructure for `sonos-sdk`. It handles:

- Property value storage and caching, scoped per speaker and per group
- Change detection for watched properties, with last-write-wins ordering
- Blocking iteration over change events
- UPnP event decoding and property updates
- Topology tracking: which speakers exist, which group each belongs to, and which are satellites

## Architecture

```text
sonos-sdk (Public API)
    │
    └── Speaker.volume.get() / fetch() / watch()
            │
            ▼
sonos-state (Internal State Management)
    │
    ├── StateManager (property storage + watch tracking + topology)
    ├── ChangeIterator (blocking event iteration)
    ├── decoder (EnrichedEvent -> PropertyChange)
    └── Property types (Volume, Mute, PlaybackState, etc.)
```

## Role in the SDK

The `sonos-sdk` crate provides the public-facing DOM-like API, and delegates to this crate:

- `speaker.volume.get()` → `state_manager.get_property::<Volume>(speaker_id)`
- `speaker.volume.watch()` → an event-manager `WatchGuard` plus a watch registration here
- `system.iter()` → `state_manager.iter()`

## Key Components

### StateManager

Central state management with property storage, watch tracking and topology. Each `iter()` gets
its own channel, so multiple consumers each see the full change stream.

Property access:
- `get_property::<P: SonosProperty>(&SpeakerId) -> Option<P>`
- `get_group_property::<P: Property>(&GroupId) -> Option<P>`
- `set_property::<P: SonosProperty>(&SpeakerId, P)`
- `set_property_stamped::<P: SonosProperty>(&SpeakerId, P, WriteStamp) -> WriteOutcome`
- `set_group_property` / `set_group_property_stamped`

Watch management:
- `register_watch(&SpeakerId, property_key)` / `unregister_watch(&SpeakerId, property_key)`
- `is_watched(&SpeakerId, property_key) -> bool`

Topology:
- `add_devices(Vec<Device>)`, `initialize(Topology)`
- `speaker_infos()`, `speaker_info(&SpeakerId)`, `get_speaker_ip(&SpeakerId)`
- `groups()`, `get_group(&GroupId)`, `get_group_for_speaker(&SpeakerId)`
- `set_home_theaters(...)`, `satellites(&SpeakerId)` and `get_satellite_ids()` for bonded surrounds and subs
- `set_invisible_members(...)` and `get_invisible_member_ids()` for the hidden second speaker of each stereo pair

Event iteration:
- `iter() -> ChangeIterator`

Events:
- `start_events()` creates this manager's `SonosEventManager` (once, however many callers
  race) and the thread that applies its events to the store; later calls are no-ops
- `event_manager()` returns it once started, for `acquire_watch()`
- `WatchGuard` is re-exported from `sonos-events`
- `record_test_delivery(...)` (feature `test-support`) records a NOTIFY or polled
  delivery, for testing `is_polling()` and `is_notified()`

### ChangeIterator

Blocking iterator over property change events:

- `recv() -> Option<ChangeEvent>` — block until an event arrives
- `recv_timeout(Duration) -> Option<ChangeEvent>` — block with a deadline
- `try_recv() -> Option<ChangeEvent>` — non-blocking
- `try_iter() -> TryIter<'_>` — drain what is already queued
- `timeout_iter(Duration) -> TimeoutIter<'_>` — iterate with a per-item deadline

`ChangeIterator` also implements `Iterator`, so `for event in manager.iter()` blocks on each
item until the channel closes.

### ChangeEvent

```rust,ignore
pub struct ChangeEvent {
    pub speaker_id: SpeakerId,
    pub change: PropertyChange,
    pub source: ChangeSource,
    pub timestamp: Instant,
}
```

`property_key()` and `service()` are methods, derived from `change` rather than stored beside
it, so the two cannot drift apart. `change` carries the new value, which is what lets a
consumer draining a backlog observe every value the property passed through — a
`Playing -> Transitioning -> Playing` sequence is three queued events but only one final store
value.

### Property Types

Sonos-specific property types with UPnP service metadata:

| Property | Scope | Service | Description |
|----------|-------|---------|-------------|
| `Volume` (u8) | Speaker | RenderingControl | Master volume (0-100) |
| `Mute` (bool) | Speaker | RenderingControl | Mute state |
| `Bass`, `Treble` (i8) | Speaker | RenderingControl | EQ settings (-10 to +10) |
| `Loudness` (bool) | Speaker | RenderingControl | Loudness compensation |
| `Balance` | Speaker | RenderingControl | Left/right balance, from the `LF`/`RF` channel volumes |
| `OutputFixed` (bool) | Speaker | RenderingControl | Line-out fixed: volume changes are ignored |
| `Trueplay` (bool) | Speaker | RenderingControl | Trueplay room calibration applied (`SonarEnabled`) |
| `TrueplayAvailable` (bool) | Speaker | RenderingControl | The speaker holds a Trueplay calibration (`SonarCalibrationAvailable`) |
| `SubEnabled` (bool) | Speaker | RenderingControl | The bonded sub plays (`SubEnabled`; home theater) |
| `SubLevel` (i8) | Speaker | RenderingControl | Sub level, -15 to +15 (`SubGain`) |
| `SurroundEnabled` (bool) | Speaker | RenderingControl | The bonded surrounds play |
| `SurroundLevel` (i8) | Speaker | RenderingControl | Surround level while playing TV, -15 to +15 |
| `MusicSurroundLevel` (i8) | Speaker | RenderingControl | Surround level while playing music, -15 to +15 |
| `SurroundMode` | Speaker | RenderingControl | How the surrounds play music: ambient or full |
| `NightMode` (bool) | Speaker | RenderingControl | Night mode |
| `SpeechEnhancement` (u8) | Speaker | RenderingControl | Speech enhancement level, 0 (off) to 4 (`DialogLevel`) |
| `SpeechEnhanceEnabled` (bool) | Speaker | RenderingControl | The separate speech enhancement switch of newer soundbars |
| `AudioDelay` (u8) | Speaker | RenderingControl | Lip-sync delay, 0 to 5 |
| `HeightChannelLevel` (i8) | Speaker | RenderingControl | Height (Atmos) channel level, -10 to +10 |
| `PlaybackState` | Speaker | AVTransport | Playing/Paused/Stopped/Transitioning |
| `Position` | Speaker | AVTransport | Track position and duration, in milliseconds |
| `CurrentTrack` | Speaker | AVTransport | Track metadata |
| `PlayMode` | Speaker | AVTransport | Repeat and shuffle mode (`CurrentPlayMode`) |
| `CrossfadeMode` (bool) | Speaker | AVTransport | Crossfade between tracks |
| `SleepTimer` | Speaker | AVTransport | Time left on the sleep timer; fetched when `SleepTimerGeneration` moves |
| `TransportActions` | Speaker | AVTransport | Transport actions the current source allows |
| `TransportStatus` | Speaker | AVTransport | `OK`, or `ERROR_OCCURRED` after a failed playback |
| `MediaSource` | Speaker | AVTransport | Transport URI and source name (what the group plays from) |
| `ValidPlayModes` | Speaker | AVTransport | Play modes the current source allows (event-only) |
| `NextTrack` | Speaker | AVTransport | Metadata of the track that plays next (event-only) |
| `QueuePosition` | Speaker | AVTransport | Current track number and track count |
| `Queue` | Speaker | Queue | The group coordinator's queue, every track; read with `Browse` of `Q:0` when the queue's `UpdateID` moves |
| `AlarmRunning` (bool) | Speaker | AVTransport | An alarm is playing on the group (event-only) |
| `SnoozeRunning` (bool) | Speaker | AVTransport | The running alarm is snoozed (event-only) |
| `GroupMembership` | Speaker | ZoneGroupTopology | Group ID and coordinator flag |
| `Battery` | Speaker | ZoneGroupTopology | Level, charging state and temperature (Roam, Move only) |
| `RoomName` | Speaker | ZoneGroupTopology | Room name (`ZoneName`), following a rename |
| `SoftwareVersion` | Speaker | ZoneGroupTopology | Firmware build (`SoftwareVersion`), following an update |
| `BondedSet` | Speaker | ZoneGroupTopology | Stereo pair or home theater and each member's channels (`HTSatChanMapSet`, `ChannelMapSet`) |
| `StatusLight` (bool) | Speaker | DeviceProperties | Status light on; fetched after every DeviceProperties event |
| `ButtonLock` (bool) | Speaker | DeviceProperties | Physical buttons locked; fetched after every DeviceProperties event |
| `MicEnabled` (bool) | Speaker | DeviceProperties | Microphone on (event-only; never sent by a speaker without one) |
| `OpticalConnected` (bool) | Speaker | HTControl | Optical cable plugged in (event-only; home-theater speakers only) |
| `IrRepeater` | Speaker | HTControl | IR repeater mode: on, off or disabled (home-theater speakers only) |
| `LedFeedback` (bool) | Speaker | HTControl | Status light acknowledges remote commands (not evented; home-theater speakers only) |
| `LineInConnected` (bool) | Speaker | AudioIn | Cable plugged into the line-in jack (event-only; line-in speakers only) |
| `LineInLevel` | Speaker | AudioIn | Line-in input level, left and right (line-in speakers only) |
| `GroupVolume` (u16) | Group | GroupRenderingControl | Group master volume |
| `GroupMute` (bool) | Group | GroupRenderingControl | Group mute state |
| `GroupVolumeChangeable` (bool) | Group | GroupRenderingControl | Whether group volume is settable |
| `GroupName` | Group | ZoneGroupTopology | Group name (`"Bedroom + 3"`): coordinator's room name plus the other rooms |
| `Alarms` | System | AlarmClock | The household's alarms; fetched when `AlarmListVersion` moves |
| `Favorites` | System | ContentDirectory | The household's Sonos favorites; read with `Browse` of `FV:2` when `FavoritesUpdateID` moves |
| `Playlists` | System | ContentDirectory | The household's Sonos playlists; read with `Browse` of `SQ:` when `SavedQueuesUpdateID` moves |
| `SoftwareUpdate` | System | ZoneGroupTopology | The firmware update offered to the household (`AvailableSoftwareUpdate`, event-only) |

Speaker-scoped properties are stored against a `SpeakerId`; group-scoped ones resolve
speaker → group first and are stored against a `GroupId`. System-scoped ones are stored once
for the household, whichever speaker reported them.

### Property Traits

```rust,ignore
// Base trait (src/property.rs)
pub trait Property: Clone + Send + Sync + PartialEq + 'static {
    const KEY: &'static str;
}

// Sonos-specific extension
pub trait SonosProperty: Property {
    const SCOPE: Scope;      // Speaker or Group
    const SERVICE: Service;  // UPnP service source

    fn to_change(&self) -> Option<PropertyChange>;
}
```

Both traits are re-exported from `sonos-sdk`, so downstream code can be generic over properties
without depending on this crate directly.

## Change Event Flow

1. UPnP event (or polling result) arrives from `sonos-events` as an `EnrichedEvent`, on the receiver `start_events()` takes from the event manager
2. `decoder` turns it into one or more `PropertyChange` values
3. Each change is applied to the store with a `WriteStamp`, yielding a `WriteOutcome`
4. A write that is `Changed` — a real difference, and not older than the stored observation — on a watched property emits a `ChangeEvent`
5. `ChangeIterator` delivers the event to each consumer

## Dependencies

- `sonos-api` - UPnP operations, service definitions and event types
- `sonos-events` - UPnP subscriptions, polling fallback, `EnrichedEvent`, and the `WatchRegistry` this crate implements
- `sonos-discovery` - `Device` from discovery

## License

Licensed under either of [Apache License, Version 2.0](../LICENSE-APACHE) or
[MIT license](../LICENSE-MIT), at your option.

## See Also

- [`sonos-sdk`](../sonos-sdk) - Public DOM-like API (use this for applications)
- [`sonos-api`](../sonos-api) - Stateless UPnP operations
