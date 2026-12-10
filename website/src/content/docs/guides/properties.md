---
title: Properties
description: "The three access patterns: get, fetch, and watch."
---

Every speaker property in the SDK supports three access patterns. This page explains when to use each one.

## Speaker properties

| Property | Type | Read the value with |
|----------|------|---------------------|
| `volume` | `Volume(u8)` | `.value() -> u8` |
| `mute` | `Mute(bool)` | `.is_muted() -> bool` |
| `bass` | `Bass(i8)` | `.value() -> i8`, −10 to +10 |
| `treble` | `Treble(i8)` | `.value() -> i8`, −10 to +10 |
| `loudness` | `Loudness(bool)` | `.is_enabled() -> bool` |
| `balance` | `Balance` | `.left`, `.right` (0-100 each), `.position() -> i8`, −100 (left) to +100 (right) |
| `output_fixed` | `OutputFixed(bool)` | `.is_fixed() -> bool`; read-only |
| `trueplay` | `Trueplay(bool)` | `.is_enabled() -> bool` |
| `trueplay_available` | `TrueplayAvailable(bool)` | `.is_available() -> bool`; read-only |
| `playback_state` | `PlaybackState` | `Playing`, `Paused`, `Stopped`, `Transitioning`; plus `.is_playing()`, `.is_paused()`, `.is_stopped()` |
| `position` | `Position` | `.position_ms`, `.duration_ms`, `.progress() -> f64` |
| `current_track` | `CurrentTrack` | `.title`, `.artist`, `.album`, `.album_art_uri`, `.uri` — each `Option<String>`; `.duration_ms: Option<u64>` (`None` for streams, Spotify Connect, TV, line-in); plus `.display() -> String` and `.album_art_url(ip) -> Option<String>` |
| `play_mode` | `PlayMode` | `Normal`, `RepeatAll`, `RepeatOne`, `ShuffleNoRepeat`, `Shuffle`, `ShuffleRepeatOne`; plus `.is_shuffle()`, `.is_repeat()` |
| `crossfade_mode` | `CrossfadeMode(bool)` | `.is_enabled() -> bool` |
| `sleep_timer` | `SleepTimer` | `.remaining_ms: Option<u64>`, `.is_active()` — a snapshot, see below |
| `transport_status` | `TransportStatus` | `Ok`, `ErrorOccurred` (the last playback attempt failed), `Other(String)`; `.is_ok()` |
| `transport_actions` | `TransportActions` | `.can_play()`, `.can_pause()`, `.can_stop()`, `.can_next()`, `.can_previous()`, `.can_seek_time()`, `.can_seek_track()`, `.can_set()`; `.contains(&str)` for any other action |
| `valid_play_modes` | `ValidPlayModes` | `.can_shuffle()`, `.can_repeat()`, `.can_repeat_one()`, `.can_crossfade()`, `.allows(PlayMode)` — events only, no `fetch()` |
| `next_track` | `NextTrack` | Same fields and methods as `CurrentTrack`; `.is_empty()` when there is no next track — events only, no `fetch()` |
| `queue_position` | `QueuePosition` | `.track` (1-based, `0` for none), `.total` — the queue's while the group plays it |
| `alarm_running` | `AlarmRunning(bool)` | `.is_running() -> bool` — an alarm is playing on the group; events only, no `fetch()` |
| `snooze_running` | `SnoozeRunning(bool)` | `.is_running() -> bool` — the running alarm is snoozed; events only, no `fetch()` |
| `media_source` | `MediaSource` | `.uri` (`""` when nothing is loaded), `.title: Option<String>` (station or service name); plus `.source() -> Option<PlaybackSource>`, `.is_empty()` |
| `group_membership` | `GroupMembership` | `.group_id`, `.is_coordinator` |
| `battery` | `Battery` | `.level` (0-100), `.charging` (`ChargingState`), `.temperature_c` — Roam and Move only, see below |
| `room_name` | `RoomName` | `.as_str() -> &str` — follows a rename, see below |
| `software_version` | `SoftwareVersion` | `.as_str() -> &str` — e.g. `"92.0-71170"`, see below |
| `bonded_set` | `BondedSet` | `.kind` (`BondKind`), `.members` (`BondedMember { id, channels }`), `.role_of(&id)` — see below |
| `status_light` | `StatusLight(bool)` | `.is_on() -> bool` — see below |
| `button_lock` | `ButtonLock(bool)` | `.is_locked() -> bool` — see below |
| `mic_enabled` | `MicEnabled(bool)` | `.is_enabled() -> bool` — read-only, events only, no `fetch()`, see below |
| `optical_connected` | `Option` of `OpticalConnected(bool)` | `.is_connected() -> bool` — soundbars and the Amp only, read-only, events only, no `fetch()`, see below |
| `ir_repeater` | `Option` of `IrRepeater` | `On`, `Off`, `Disabled` — soundbars and the Amp only, see below |
| `led_feedback` | `Option` of `LedFeedback(bool)` | `.is_on() -> bool` — soundbars and the Amp only, not evented, see below |
| `line_in_connected` | `Option` of `LineInConnected(bool)` | `.is_connected() -> bool` — line-in speakers only, read-only, events only, no `fetch()`, see below |
| `line_in_level` | `Option` of `LineInLevel` | `.left`, `.right` (`i32`) — line-in speakers only, settable (1 to 10), see below |

The home-theater settings (`sub_enabled`, `sub_level`, `surround_enabled`,
`surround_level`, `music_surround_level`, `surround_mode`, `night_mode`,
`speech_enhancement`, `speech_enhance_enabled`, `audio_delay` and
`height_channel_level`) are speaker properties too, listed in
[Volume and EQ](/sonos-sdk/guides/volume-and-eq/).

Property values are typed newtypes and enums, not bare integers and strings.
They derive `Debug`, `Clone`, `PartialEq`, `Serialize`, and `Deserialize` — no
`Display` (except `PlayMode`, `TransportActions`, `TransportStatus` and `ValidPlayModes`, which display as their UPnP
strings, and `RoomName` and `SoftwareVersion`, which display as their text), so format them
with `{:?}` or unwrap them with the accessor above.

The device reports only that a sleep timer was set, changed or cancelled, not
how long is left. A watched `sleep_timer` therefore updates on each of those:
a cancel reads as no timer at once, and a set or change makes the SDK fetch the
remaining time. `remaining_ms` is a snapshot from that fetch and does not count
down. A timer that runs out sends nothing, so the last snapshot stays until you
`fetch()` again.

`battery` has a value only on a battery speaker (Roam, Move). On any other
speaker `get()` stays `None` and `fetch()` returns `Ok(None)`. It arrives with
topology events, which are infrequent, so a watched level can be minutes old.

```rust
if let Some(battery) = speaker.battery.fetch()? {
    println!("{}% {:?}", battery.level, battery.charging);
}
```

`speaker.name` is the name the speaker had when it was discovered, and it never
changes. `room_name` is the name the Sonos app shows now: a watch follows a
rename. `system.speaker(name)` and `group.speaker(name)` match the current room
name, which the SDK reads when the system starts and keeps current through a
`room_name` watch or fetch or any other topology watch, and otherwise the
discovery name.

`software_version` is the firmware build the speaker runs, such as
`92.0-71170`. It is the internal build number, not the version the Sonos app
shows. The SDK reads it when the system starts, so `get()` has a value without
a watch, and a watch follows a firmware update.

The firmware update Sonos offers belongs to the household, not to a speaker,
so it is on the system: `system.software_update()`. Its `available` is the
offered `UpdateItem` (`version`, `kind`, `url`), or `None` when there is no
update. `is_newer_than(&version)` says whether a speaker runs an older build.
The update does not say which models it applies to, so a model Sonos no longer
updates also reads as behind. It has no `fetch()`: the only call that returns
it asks Sonos to check for updates, and the SDK never makes it. `get()` is
`None` until the first topology event arrives, so `watch()` it. It is
read-only: the SDK never starts an update.

```rust
let update = system.software_update().expect("a speaker").watch()?;
// ... once the first event has arrived:
if let Some(update) = update.value() {
    for speaker in system.speakers() {
        if let Some(version) = speaker.software_version.get() {
            if update.is_newer_than(&version) {
                println!("{} runs {version}", speaker.name);
            }
        }
    }
}
```

`bonded_set` says which stereo pair or home theater the speaker belongs to.
`.kind` is `Standalone`, `StereoPair`, `HomeTheater` or `WithSub` (one
speaker bonded only to a sub). `.members` lists every speaker in the set,
satellites included, with the channels Sonos gives it (`"LF,RF"`, `"LR"`);
`member.role()` turns those into a `ChannelRole` such as `Main`, `Left`,
`Right`, `LeftSurround`, `RightSurround` or `Sub`, with a `label()`. A home
theater's satellites are the same speakers `speaker.satellites()` lists:
`role.satellite_role()` gives the `SatelliteRole` that list reports, and
`ChannelRole::from(satellite.role)` goes the other way. In both a stereo pair
and a home theater only one speaker has a handle (the pair's visible one, the
home theater's main speaker), and its set lists the others.
The SDK reads it when the system starts, and a watch follows bonding and
unbonding in the Sonos app. It is read-only: the SDK cannot bond speakers.

```rust
if let Some(set) = speaker.bonded_set.get() {
    for member in &set.members {
        println!("{} plays {:?}", member.id, member.role());
    }
}
```

`status_light` and `button_lock` are not evented: when either changes, the
speaker sends a DeviceProperties event that does not say what changed. While
one is watched, the SDK fetches it when the watch starts and again after each
such event, so a change made in the Sonos app reaches the watch within a round
trip. Both can be set:

```rust
speaker.status_light.set(StatusLight(false))?;
```

`mic_enabled` says whether the microphone is on. It is read-only, because most
models switch the microphone with a physical button, and no action returns it,
so `watch()` it and the first event fills it. Only a speaker with a microphone
reports it: on a Playbar, Amp or Connect:Amp `get()` stays `None`, not `false`.

```rust
let _watch = speaker.mic_enabled.watch()?;
// ...after the first event:
match speaker.mic_enabled.get() {
    Some(mic) => println!("microphone {}", if mic.is_enabled() { "on" } else { "off" }),
    None => println!("no microphone, or no event yet"),
}
```

`optical_connected`, `ir_repeater` and `led_feedback` come from the HTControl service, which only
soundbars (Playbar, Playbase, Beam, Arc, Ray) and the Amp have. On any other
speaker the fields are `None`, so there is nothing to watch. `optical_connected`
says whether an optical cable is plugged in; a TV on HDMI leaves it `false`. No
action returns it, so `watch()` it and the first event fills it.

```rust
if let Some(optical) = &speaker.optical_connected {
    let _watch = optical.watch()?;
    // ...after the first event:
    println!("optical cable: {:?}", optical.get().map(|o| o.is_connected()));
}
if let Some(ir) = &speaker.ir_repeater {
    println!("IR repeater: {:?}", ir.fetch()?);
    ir.set(IrRepeater::Off)?;
}
```

`led_feedback` says whether the status light flashes to acknowledge a remote
command. It is not evented: changing it sends no event at all, so a watch
fetches it once when it starts and after that sees only the SDK's own `set()`.
Call `fetch()` to read a change made in the Sonos app.

```rust
if let Some(led) = &speaker.led_feedback {
    println!("LED feedback: {}", led.fetch()?.is_on());
    led.set(LedFeedback(false))?;
}
```

`line_in_connected` and `line_in_level` come from the AudioIn service, which only
speakers with a line-in jack have: Connect, Connect:Amp, Amp, Port, Play:5, Five,
and the Era 100 and 300 (through the line-in adapter). On any other speaker the
fields are `None`. `line_in_connected` says whether a cable is plugged in, not
whether the line-in is playing (that is `PlaybackSource::LineIn`). No action
returns it, so `watch()` it and the first event fills it. `line_in_level` is the
input gain the Sonos app sets as the line-in source level, 1 to 10 per channel;
`set()` refuses any other level before sending anything.

```rust
if let Some(cable) = &speaker.line_in_connected {
    let _watch = cable.watch()?;
    // ...after the first event:
    println!("line-in cable: {:?}", cable.get().map(|c| c.is_connected()));
}
if let Some(level) = &speaker.line_in_level {
    let level = level.fetch()?;
    println!("line-in level: {} / {}", level.left, level.right);
}
if let Some(level) = &speaker.line_in_level {
    level.set(LineInLevel::new(4, 4))?;
}
```

The input's name and icon (`AudioInputName`, `Icon`) are not typed; they show up
in [`watch_diagnostics()`](#diagnostics-every-variable-a-speaker-sends) while an AudioIn watch is open.

## Group properties

Accessed via `group.volume`, `group.mute`, `group.volume_changeable` and
`group.name`:

| Property | Type | Read the value with |
|----------|------|---------------------|
| `volume` | `GroupVolume(u16)` | `.value() -> u16` |
| `mute` | `GroupMute(bool)` | `.is_muted() -> bool` |
| `volume_changeable` | `GroupVolumeChangeable(bool)` | `.is_changeable() -> bool` |
| `name` | `GroupName` | `.as_str() -> &str` — e.g. `"Bedroom + 3"`, see below |

`volume` and `mute` support all three access patterns. `volume_changeable` has
`get()` and `watch()` but no `fetch()` — its value arrives with
GroupRenderingControl events.

`name` is the group's name as the Sonos app shows it: the coordinator's room
name, followed by `+ N` when N other rooms are grouped with it. The SDK reads
it when the system starts, so `get()` has a value without a watch, and a watch
follows a rename of the coordinator's room and every join or leave. It has no
`set()`: Sonos groups have no name of their own to set.

## get() — cached value

Returns the last known value from the internal cache. Instant, never makes a network call. Returns `None` if the property hasn't been fetched or received via events yet.

```rust
let cached: Option<Volume> = speaker.volume.get();
```

**Use when:**
- Displaying state in a UI that doesn't need to be perfectly fresh
- Checking a value you already fetched earlier
- Performance-critical loops where network latency is unacceptable

## fetch() — live network read

Makes a synchronous SOAP request to the device and returns the current value. Also updates the internal cache.

```rust
let volume: Volume = speaker.volume.fetch()?;
println!("{}%", volume.value());
```

**Use when:**
- You need the guaranteed-current value
- Initial page load or first display of a property
- After performing an action (e.g., confirming a write took effect)

**Performance:** ~5-15ms on a local network. Each call is independent — no connection state or session.

## watch() — reactive event stream

Subscribes to real-time changes via UPnP events. Returns a `WatchHandle` that keeps the subscription alive. Events arrive through `sonos.iter()`.

```rust
// Acquire once, outside the loop, and hold the handles.
let volume = speaker.volume.watch()?;
let mute = speaker.mute.watch()?;

for _event in sonos.iter() {
    println!("Volume: {:?}, Mute: {:?}", volume.value(), mute.value());
}
```

`sonos.iter()` only emits events for properties that are already being watched,
so acquire every handle you care about before entering the loop.

`WatchHandle` is a live view, not a snapshot: `value()` reads the current value on every call, so one handle held across a whole loop reports every change. It returns `Option<P>` by value — `None` if nothing has been observed yet. `has_value()` is the same live read as a bool, and `mode()` reports what is behind this watch right now: `WatchMode::Events` for real-time UPnP events, `WatchMode::Polling` while the SDK has fallen back to polling the speaker (it switches back to `Events` when events resume), `WatchMode::CacheOnly` when no event manager is configured and only `fetch()` will move the value.

`watch()` does not wait for a value. It returns immediately, and `value()` (like `get()`) is `None` until the speaker's first update arrives, typically around 100 ms later. Use `watch_or_fetch()` below when you need a value straight away.

Hold the handle for as long as you want updates. The subscription starts on the first `watch()` and is torn down 50ms after the last handle drops, so a handle that genuinely must be dropped and reacquired does not churn the subscription. The property itself stops appearing in `iter()` as soon as its last handle drops, even while handles for other properties of the same speaker keep the subscription open.

**Use when:**
- Building a live dashboard or TUI
- Reacting to physical button presses on the speaker
- Keeping a UI in sync without polling

### Reading the event instead of the handle

Each `ChangeEvent` carries the new value as a typed `PropertyChange`, so a
consumer draining a backlog observes every value the property passed through
rather than only whatever the store holds by the time it looks. `PropertyChange`
is `#[non_exhaustive]`, so a `match` needs a catch-all arm.

```rust
let _volume = speaker.volume.watch()?;

for event in sonos.iter() {
    match &event.change {
        PropertyChange::Volume(v) => println!("volume -> {}%", v.value()),
        other => println!("{} changed on {}", other.key(), event.speaker_id),
    }
}
```

`event.source` tells you where the value came from: `ChangeSource::Event` for a
device-pushed NOTIFY (or a poll standing in for one), `ChangeSource::LocalAction`
for a value this process wrote after a successful control call, and
`ChangeSource::Fetch` for an explicit `fetch()` read.

### Diagnostics: every variable a speaker sends

`speaker.watch_diagnostics()` reports every variable in that speaker's
NOTIFYs, including the many the SDK does not type, as
`PropertyChange::Diagnostic`. Each arrives only when its value changes. It is
off until you ask, and opens no subscription of its own: it covers the services
your other watches subscribe to. Polled updates carry nothing for it.

```rust
let _volume = speaker.volume.watch()?;
let _play_mode = speaker.play_mode.watch()?;
let _diagnostics = speaker.watch_diagnostics();

for event in sonos.iter() {
    if let PropertyChange::Diagnostic(raw) = &event.change {
        // e.g. "AVTransport.CurrentCrossfadeMode 1" or "RenderingControl.Volume[LF] 100"
        println!("{raw}");
    }
}
```

Values are passed whole: `ZoneGroupState` and track metadata run to kilobytes,
so shorten them for display.

### Subscription lifecycle

Subscriptions are reference-counted:

```rust
{
    let w1 = speaker.volume.watch()?;  // subscription starts (refcount: 1)
    let w2 = speaker.volume.watch()?;  // reuses subscription (refcount: 2)
    drop(w1);                           // refcount: 1, subscription stays
}
// w2 drops here → refcount: 0 → subscription cleaned up
```

The event system initializes lazily on the first `watch()` call. If you never watch, no background threads are spawned.

## Combining patterns

A common pattern is to `fetch()` for initial state, then `watch()` for updates:

```rust
// Get the current value immediately
let initial = speaker.volume.fetch()?;
println!("Current volume: {}%", initial.value());

// Then react to changes through the one handle
let volume = speaker.volume.watch()?;
for _event in sonos.iter() {
    println!("Volume changed to: {:?}", volume.value());
}
```

`watch_or_fetch()` does both in one call: it subscribes, and fetches once if nothing has been observed yet.

```rust
let volume = speaker.volume.watch_or_fetch()?;
println!("Starts populated: {:?}", volume.value());
```

## Writing properties

Writable properties have a `set()` on the handle that takes the property's own
value type:

```rust
speaker.volume.set(Volume::new(50))?;
speaker.mute.set(Mute::new(true))?;
speaker.bass.set(Bass::new(5))?;

group.volume.set(GroupVolume::new(40))?;
group.mute.set(GroupMute::new(false))?;
```

`set()` exists on `volume`, `mute`, `bass`, `treble`, `loudness`, `balance` and
`line_in_level` on a speaker, and on `volume` and `mute` on a group. Other handles have no `set()`,
so calling it on one is a compile error, not a runtime failure. Code that is
generic over properties can bound on `P: Settable` (or `GroupSettable`).

The older methods on `Speaker` and `Group` still work and do the same thing:

```rust
speaker.set_volume(50)?;
group.set_mute(false)?;
```

Either way it is a synchronous SOAP call that updates the cache on success,
recorded with `ChangeSource::LocalAction`. A value the operation rejects
(`Volume(150)`) returns `SdkError::ValidationFailed` and leaves the cache
alone.
