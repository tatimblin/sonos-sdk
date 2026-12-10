# sonos-sdk

A sync-first, DOM-like SDK for controlling Sonos speakers. Access properties directly on speaker objects with a consistent three-method pattern.

## Features

- **Sync-First API**: All methods are synchronous - no async/await required
- **Cheap constructor**: `SonosSystem::new()` does discovery only; event infrastructure starts lazily on the first `watch()`
- **DOM-like Access**: Properties accessed directly on speaker objects (`speaker.volume.get()`)
- **Three Access Patterns**: `get()` for cached, `fetch()` for fresh, `watch()` for reactive
- **RAII Subscriptions**: UPnP subscriptions managed automatically via `WatchHandle` (drop to unsubscribe)
- **Fluent navigation**: `speaker.group()`, `group.speaker("name")`
- **Type Safety**: All properties are strongly typed
- **Blocking Iteration**: Event loop pattern for reactive applications

## Quick Start

```rust
use sonos_sdk::{SdkError, SonosSystem};

fn main() -> Result<(), SdkError> {
    // Create system with automatic device discovery (sync)
    let system = SonosSystem::new()?;

    // Get speaker by name
    let speaker = system
        .speaker("Living Room")
        .ok_or_else(|| SdkError::SpeakerNotFound("Living Room".to_string()))?;

    // Access properties directly on the speaker object
    let cached = speaker.volume.get();      // Cached value (instant)
    let fresh = speaker.volume.fetch()?;    // Fresh from device (SOAP call)
    let handle = speaker.volume.watch()?;   // Start watching for changes

    println!("Volume: {:?}, now {}%", cached, fresh.0);
    println!("Live value: {:?}", handle.value());
    Ok(())
}
```

## The Get/Fetch/Watch Pattern

Every property on a speaker provides three methods:

### `get()` - Cached Value (Instant)

Returns the cached value without any network calls. Fast and always available.

```rust
// Get cached volume - returns Option<Volume>
if let Some(vol) = speaker.volume.get() {
    println!("Volume: {}%", vol.0);
}

// Get cached playback state
if let Some(state) = speaker.playback_state.get() {
    println!("State: {state:?}");
}
```

### `fetch()` - Fresh Value (SOAP Call)

Makes a synchronous call to the device and updates the cache.

```rust
// Fetch fresh volume from device
let volume = speaker.volume.fetch()?;
println!("Fresh volume: {}%", volume.0);

// Fetch fresh playback state
let state = speaker.playback_state.fetch()?;
println!("Fresh state: {state:?}");
```

### `watch()` - Reactive Updates

Returns a `WatchHandle` that keeps the subscription alive. Changes appear in `system.iter()`.
`handle.value()` reads the property live from the store, so the handle is a view rather than a
snapshot. Dropping the handle starts a 50 ms grace period before unsubscribing, so code that
drops and re-acquires handles every frame does not churn UPnP subscriptions.

```rust
// Start watching volume — hold the handle to keep the subscription alive
let vol_handle = speaker.volume.watch()?;

// Start watching playback state
let _playback_handle = speaker.playback_state.watch()?;

// Access the current value via the handle
if let Some(vol) = vol_handle.value() {
    println!("Volume: {}%", vol.0);
}

// `mode()` reports whether the value is backed by UPnP events, polling, or cache only
println!("Watch mode: {:?}", vol_handle.mode());

// Dropping the handle starts the grace period; the subscription persists for 50ms
drop(vol_handle);
```

## Event Loop Pattern

Build reactive applications by iterating over property changes. A `ChangeEvent` carries the new
value in its `change` field, so you match on the change itself instead of re-reading the cache:

```rust
use sonos_sdk::{PropertyChange, SdkError, SonosSystem};

fn main() -> Result<(), SdkError> {
    let system = SonosSystem::new()?;

    let speaker = system
        .speaker("Living Room")
        .ok_or_else(|| SdkError::SpeakerNotFound("Living Room".to_string()))?;

    // Watch properties of interest — hold handles to keep subscriptions alive
    let _vol = speaker.volume.watch()?;
    let _playback = speaker.playback_state.watch()?;
    let _track = speaker.current_track.watch()?;

    println!("Listening for changes... (Ctrl+C to exit)");

    // Event loop - blocks until changes occur
    for event in system.iter() {
        println!(
            "Property '{}' changed on speaker {}",
            event.property_key(),
            event.speaker_id
        );

        match &event.change {
            PropertyChange::Volume(vol) => {
                println!("  New volume: {}%", vol.value());
            }
            PropertyChange::PlaybackState(state) => {
                println!("  New state: {state:?}");
            }
            PropertyChange::CurrentTrack(track) => {
                println!(
                    "  Now playing: {} - {}",
                    track.title.as_deref().unwrap_or("Unknown"),
                    track.artist.as_deref().unwrap_or("Unknown")
                );
            }
            other => println!("  {} changed", other.key()),
        }
    }

    Ok(())
}
```

`PropertyChange` is `#[non_exhaustive]`: it gains a variant whenever a property is added, so a
`match` over it needs a catch-all arm.

`event.property_key()` and `event.service()` are derived from the payload. The event's own
fields are `speaker_id`, `change`, `source` and `timestamp`.

### Diagnostics

`speaker.watch_diagnostics()` reports every variable the speaker's NOTIFYs carry, typed or not,
as `PropertyChange::Diagnostic(RawVariable)`, each time its value changes. It covers the services
your other watches subscribe to and opens none itself; drop the handle to stop.

### Non-Blocking Iteration

For applications that need to check for events without blocking. Bind the iterator first —
`try_iter()` and `timeout_iter()` borrow it:

```rust
use std::time::Duration;

let events = system.iter();

// Drain whatever is queued, without blocking
for event in events.try_iter() {
    println!("Event: {:?}", event.change);
}

// Wait with timeout
if let Some(event) = events.recv_timeout(Duration::from_secs(1)) {
    println!("Got event: {:?}", event.change);
}

// Or iterate with a per-item timeout
for event in events.timeout_iter(Duration::from_millis(250)) {
    println!("Event: {:?}", event.change);
}
```

## Available Properties

### Audio Control (RenderingControl)
| Property | Type | Description |
|----------|------|-------------|
| `volume` | `Volume` (u8) | Master volume (0-100) |
| `mute` | `Mute` (bool) | Mute state |
| `bass` | `Bass` (i8) | Bass EQ (-10 to +10) |
| `treble` | `Treble` (i8) | Treble EQ (-10 to +10) |
| `loudness` | `Loudness` (bool) | Loudness compensation |
| `balance` | `Balance` (`left`, `right`: u8) | Left/right channel volumes, 100/100 when centred; `.position()` gives -100..=100 |
| `output_fixed` | `OutputFixed` (bool) | Line-out fixed (Connect, Port): volume changes are ignored. Read-only; while watched, a fixed line-out makes the volume setters return `InvalidOperation` |
| `trueplay` | `Trueplay` (bool) | Trueplay room calibration applied |
| `trueplay_available` | `TrueplayAvailable` (bool) | The speaker holds a Trueplay calibration. Read-only |

### Home theater settings (RenderingControl)

Read with `GetEQ` and set with `SetEQ`. Every speaker has these handles, and a soundbar
reports the sub and surround settings even with none bonded: check `speaker.satellites()`
before offering one.

| Property | Type | Description |
|----------|------|-------------|
| `sub_enabled` | `SubEnabled` (bool) | The bonded sub plays |
| `sub_level` | `SubLevel` (i8) | Sub level (-15 to +15) |
| `surround_enabled` | `SurroundEnabled` (bool) | The bonded surrounds play |
| `surround_level` | `SurroundLevel` (i8) | Surround level while playing TV (-15 to +15) |
| `music_surround_level` | `MusicSurroundLevel` (i8) | Surround level while playing music (-15 to +15) |
| `surround_mode` | `SurroundMode` | How the surrounds play music: `Ambient` or `Full` |
| `night_mode` | `NightMode` (bool) | Night mode: quieter loud passages, louder quiet ones |
| `speech_enhancement` | `SpeechEnhancement` (u8) | Speech enhancement level, 0 (off) to 4; most soundbars use only 0 and 1. `.is_on()` |
| `speech_enhance_enabled` | `SpeechEnhanceEnabled` (bool) | The separate switch newer soundbars report beside the level. Read-only; always off on older soundbars |
| `audio_delay` | `AudioDelay` (u8) | Lip-sync delay (0 to 5) |
| `height_channel_level` | `HeightChannelLevel` (i8) | Height (Atmos) channel level (-10 to +10) |

### Playback (AVTransport)
| Property | Type | Description |
|----------|------|-------------|
| `playback_state` | `PlaybackState` | Playing/Paused/Stopped/Transitioning |
| `position` | `Position` | Current position and duration, in milliseconds |
| `current_track` | `CurrentTrack` | Track metadata (title, artist, album, art, uri) and length (`duration_ms`, `None` for streams and Spotify Connect) |
| `play_mode` | `PlayMode` | Repeat and shuffle: `Normal`, `RepeatAll`, `RepeatOne`, `ShuffleNoRepeat`, `Shuffle`, `ShuffleRepeatOne`. Set with `speaker.set_play_mode(..)` |
| `crossfade_mode` | `CrossfadeMode` (bool) | Crossfade between tracks. Set with `speaker.set_crossfade_mode(..)` |
| `sleep_timer` | `SleepTimer` | `.remaining_ms` when set, `None` when not. A snapshot that does not count down; a timer that runs out sends no event |
| `transport_actions` | `TransportActions` | Actions the source allows: `can_play()`, `can_pause()`, `can_next()`, `can_previous()`, `can_seek_time()`... |
| `transport_status` | `TransportStatus` | `Ok`, `ErrorOccurred` after a failed playback, or `Other(String)`; `.is_ok()` |
| `valid_play_modes` | `ValidPlayModes` | Play modes the source allows: `can_shuffle()`, `can_repeat()`, `can_repeat_one()`, `can_crossfade()`, `allows(PlayMode)`. Event-only (no `fetch()`) |
| `media_source` | `MediaSource` | What the group plays from: `.uri`, `.title` (station or service name), `.source()` (queue, TV, line-in, Spotify Connect/AirPlay...) |
| `next_track` | `NextTrack` | The track that plays next: same fields as `current_track` except `duration_ms`, `.is_empty()` when there is none. Event-only (no `fetch()`) |
| `queue_position` | `QueuePosition` | The current track's number and the track count: `.track` (1-based, 0 for none), `.total`. The queue's while the group plays it |
| `queue` | `Queue` | The group's queue: `.iter()` over `QueueItem { position, title, artist, album, album_art_uri, uri, duration_ms }`, `.len()`, `.update_id()`. The coordinator's; read again after every add, remove or move. Read-only |
| `alarm_running` | `AlarmRunning` (bool) | An alarm is playing on the group: `.is_running()`. Event-only (no `fetch()`) |
| `snooze_running` | `SnoozeRunning` (bool) | The running alarm is snoozed: `.is_running()`. Event-only (no `fetch()`) |

### Grouping (ZoneGroupTopology)
| Property | Type | Description |
|----------|------|-------------|
| `group_membership` | `GroupMembership` | Group ID and coordinator status |
| `battery` | `Battery` | Level, charging state and temperature; Roam and Move only, `fetch()` returns `Ok(None)` elsewhere |
| `room_name` | `RoomName` | Room name as the Sonos app shows it; follows a rename, unlike the fixed `speaker.name` |
| `software_version` | `SoftwareVersion` | Firmware build (e.g. `92.0-71170`); follows a firmware update |
| `bonded_set` | `BondedSet` | Stereo pair or home theater the speaker belongs to, with each member's channels and role; read-only |

### Device settings (DeviceProperties)
| Property | Type | Description |
|----------|------|-------------|
| `status_light` | `StatusLight` (bool) | Status light on. Not evented: a watch fetches it after every DeviceProperties event |
| `button_lock` | `ButtonLock` (bool) | Physical buttons locked. Not evented: a watch fetches it after every DeviceProperties event |
| `mic_enabled` | `MicEnabled` (bool) | Microphone on. Read-only and event-only (no `fetch()`); stays `None` on a speaker without a microphone |

### Home theater inputs (HTControl)

Only soundbars and the Amp serve HTControl, so these handles are `Option`s: `None` on any
other speaker.

| Property | Type | Description |
|----------|------|-------------|
| `optical_connected` | `OpticalConnected` (bool) | An optical (TOSLINK) cable is plugged in. Read-only and event-only (no `fetch()`). A TV on HDMI leaves it `false` |
| `ir_repeater` | `IrRepeater` | IR repeater mode: `On`, `Off` or `Disabled` |
| `led_feedback` | `LedFeedback` (bool) | Status light flashes to acknowledge a remote command. Not evented: a watch fetches it when it starts; `fetch()` to see a change made in another app |

### Line-in (AudioIn)

Only speakers with a line-in jack (Connect, Connect:Amp, Amp, Port, Play:5, Five, Era
100/300) serve AudioIn, so these handles are `Option`s: `None` on any other speaker.

| Property | Type | Description |
|----------|------|-------------|
| `line_in_connected` | `LineInConnected` (bool) | A cable is plugged into the line-in jack. Read-only and event-only (no `fetch()`) |
| `line_in_level` | `LineInLevel` | Line-in input level, `left` and `right` (`i32`, 1 to 10). Settable |

### Household Properties (AlarmClock, ContentDirectory, ZoneGroupTopology)

These belong to the whole household and hang off `SonosSystem`:

| Property | Type | Description |
|----------|------|-------------|
| `alarms()` | `Alarms` | Every alarm: `.iter()` over `Alarm { id, start_time, duration, recurrence, enabled, room, program_uri, volume, .. }`. Refetched whenever an alarm is created, changed or deleted. Change alarms with `system.create_alarm(&alarm)`, `update_alarm(&alarm)`, `set_alarm_enabled(id, on)` and `delete_alarm(id)` |
| `favorites()` | `Favorites` | Every Sonos favorite: `.iter()` over `Favorite { id, title, uri, metadata, album_art_uri, description, kind }`. Read again whenever a favorite is added, changed or removed. Read-only |
| `playlists()` | `Playlists` | Every Sonos playlist: `.iter()` over `Playlist { id, title, uri, album_art_uri }` (no track count). Read again whenever a playlist is saved, edited or deleted. Read-only |
| `software_update()` | `SoftwareUpdate` | The firmware update Sonos offers: `available: Option<UpdateItem { version, kind, url }>`. `.is_newer_than(&version)` compares it with a speaker's `software_version`. Event-only (no `fetch()`), read-only |

### Group Properties (GroupRenderingControl)

These live on `Group`, not `Speaker`, and follow the same get/fetch/watch pattern:

| Property | Type | Description |
|----------|------|-------------|
| `volume` | `GroupVolume` (u16) | Group master volume |
| `mute` | `GroupMute` (bool) | Group mute state |
| `volume_changeable` | `GroupVolumeChangeable` (bool) | Whether group volume can be set |
| `name` | `GroupName` | Group name as the Sonos app shows it (`"Bedroom + 3"`), from ZoneGroupTopology; follows a rename or regroup |

## Speaker Lookup

```rust
use sonos_sdk::SpeakerId;

// Get speaker by friendly name. Misses trigger a rate-limited SSDP rediscovery.
let kitchen = system.speaker("Kitchen");

// Get speaker by unique ID
let by_id = system.speaker_by_id(&SpeakerId::new("RINCON_123"));

// Get all speakers
for speaker in system.speakers() {
    println!("{}: {} ({})", speaker.name, speaker.model_name, speaker.ip);
}

// Get all speaker names
let names = system.speaker_names();
```

## Groups

`Group` exposes its members, its own audio properties, and membership changes:

```rust
// Every speaker belongs to a group, even when standalone
let group = speaker.group().expect("speaker is in a group");

println!("group {} has {} member(s)", group.id, group.member_count());
println!("standalone: {}", group.is_standalone());

// Navigate within the group
let coordinator = group.coordinator();
let members = group.members();

// Group-wide audio
group.set_volume(25)?;
group.set_mute(false)?;

// Membership changes
speaker.join_group(&group)?;
speaker.leave_group()?;
```

System-level group access mirrors speaker lookup: `system.groups()`, `system.group(name)`,
`system.group_by_id(&id)`, `system.group_for_speaker(&speaker_id)` and
`system.create_group(...)`. `system.group(name)` matches the coordinator's room name, the
live one first, so it follows a rename like `system.speaker(name)`.

## Speaker Actions

Beyond properties, `Speaker` exposes the AVTransport and RenderingControl write path directly:

```rust
use sonos_sdk::{PlayMode, SeekTarget};

speaker.play()?;
speaker.pause()?;
speaker.stop()?;
speaker.next()?;
speaker.previous()?;

speaker.seek(SeekTarget::Time("0:02:30".to_string()))?;
speaker.set_play_mode(PlayMode::ShuffleNoRepeat)?;
speaker.set_volume(40)?;
speaker.set_mute(false)?;
speaker.set_bass(2)?;
speaker.set_treble(-1)?;
speaker.set_loudness(true)?;
speaker.set_balance(0)?; // -100 fully left .. 100 fully right
```

Writes update the state cache optimistically once the SOAP call succeeds, so
`speaker.volume.get()` reflects the new value immediately. If the speaker silently rejects a
command, the cache stays stale until the next UPnP event corrects it — `watch()` is the
authoritative view.

## Error Handling

The SDK provides structured error types:

```rust
use sonos_sdk::SdkError;

match speaker.volume.fetch() {
    Ok(vol) => println!("Volume: {}%", vol.0),
    Err(SdkError::ApiError(e)) => println!("API error: {e}"),
    Err(SdkError::SpeakerNotFound(name)) => println!("Speaker not found: {name}"),
    Err(SdkError::FetchFailed(msg)) => println!("Fetch failed: {msg}"),
    Err(e) => println!("Other error: {e}"),
}
```

## Architecture

```text
sonos-sdk (Sync-First DOM-like API)
    ↓
sonos-state (State Management)
    ↓                    ↓
sonos-api           sonos-events (Subscriptions, Callback Server, Polling)
(UPnP Operations)        ↓
                    sonos-api
```

`sonos-sdk` and `sonos-api` are the user-facing crates. Everything below them is an
implementation detail, published only so this crate resolves as a dependency.

## Examples

```bash
cargo run -p sonos-sdk --example basic_usage_sdk
cargo run -p sonos-sdk --example property_observer
cargo run -p sonos-sdk --example sdk_demo
cargo run -p sonos-sdk --example watch_grace_period_demo
cargo run -p sonos-sdk --example group_lifecycle_test
```

## License

Licensed under either of [Apache License, Version 2.0](../LICENSE-APACHE) or
[MIT license](../LICENSE-MIT), at your option.

## See Also

- [`sonos-api`](../sonos-api) - Stateless UPnP operations against a single speaker
