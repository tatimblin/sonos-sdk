---
title: Volume & EQ
description: Volume control, relative adjustments, bass, treble, loudness, and group volume.
---

All setter methods are synchronous SOAP calls that update the internal state cache on success.

## Speaker volume

| Method | Signature | Description |
|--------|-----------|-------------|
| `set_volume` | `set_volume(volume: u8)` | Absolute volume (0–100) |
| `set_relative_volume` | `set_relative_volume(adjustment: i8)` | Relative adjustment, returns new level |
| `set_mute` | `set_mute(muted: bool)` | Mute or unmute |

```rust
use sonos_sdk::prelude::*;

fn main() -> Result<(), SdkError> {
    let sonos = SonosSystem::new()?;
    let speaker = sonos.speaker("Kitchen").unwrap();

    // Set absolute volume
    speaker.set_volume(40)?;

    // Adjust relative to current
    let result = speaker.set_relative_volume(5)?;
    println!("New volume: {}", result.new_volume);

    // Mute
    speaker.set_mute(true)?;

    Ok(())
}
```

## Equalizer

| Method | Signature | Range | Description |
|--------|-----------|-------|-------------|
| `set_bass` | `set_bass(level: i8)` | -10 to +10 | Bass EQ |
| `set_treble` | `set_treble(level: i8)` | -10 to +10 | Treble EQ |
| `set_loudness` | `set_loudness(enabled: bool)` | — | Loudness compensation |

```rust
speaker.set_bass(5)?;
speaker.set_treble(-3)?;
speaker.set_loudness(true)?;
```

Loudness boosts bass and treble at low volumes to compensate for human hearing characteristics.

## Balance

Balance is the volume of the left and right channels, 0-100 each, kept apart
from the master volume. Centred is 100 on both sides, and moving the slider
lowers the far side. `set_balance` takes the slider position, from -100 (fully
left) to 100 (fully right):

```rust
speaker.set_balance(-20)?; // left 100, right 80

let balance = speaker.balance.fetch()?;
println!("L {} R {} (position {})", balance.left, balance.right, balance.position());

// Or set the channels directly
speaker.balance.set(Balance::new(100, 100))?;
```

## Fixed line-out

A Connect or Port feeding an external amplifier can fix its line-out at full
level. The speaker then ignores volume changes and the amplifier sets the
volume. `output_fixed` reports it, and is read-only:

```rust
if speaker.output_fixed.fetch()?.is_fixed() {
    println!("{} has a fixed line-out: set the volume on the amplifier", speaker.name);
}
```

While `output_fixed` is watched, `set_volume`, `set_relative_volume` and
`volume.set()` return an error for a fixed line-out instead of sending a change
the speaker would ignore. Until the first event arrives, while the speaker is
polled instead of sending events, or without the watch,
the volume is sent as before:

```rust
let _fixed = speaker.output_fixed.watch()?;
// ...once the first event has arrived:
match speaker.set_volume(30) {
    Ok(()) => {}
    Err(SdkError::InvalidOperation(why)) => println!("{why}"),
    Err(e) => return Err(e.into()),
}
```

## Trueplay

Trueplay is Sonos's room calibration, made in the Sonos app. `trueplay_available`
says whether the speaker has a calibration, and `trueplay` whether it is applied.
Only `trueplay` can be set:

```rust
use sonos_sdk::Trueplay;

if speaker.trueplay_available.fetch()?.is_available() {
    speaker.trueplay.set(Trueplay::new(false))?; // compare without the tuning
}
```

## Read EQ values

```rust
let bass = speaker.bass.fetch()?;
let treble = speaker.treble.fetch()?;
let loudness = speaker.loudness.fetch()?;

println!(
    "Bass: {}, Treble: {}, Loudness: {}",
    bass.value(),
    treble.value(),
    loudness.is_enabled(),
);
```

## Home theater settings

A soundbar, or a speaker with a bonded sub, has settings of its own. Each one is
a property on the main speaker, read with `fetch()`, written with `set()` and
watchable like the EQ settings above:

| Property | Value | Range |
|---|---|---|
| `sub_enabled` | `SubEnabled(bool)` | on / off |
| `sub_level` | `SubLevel(i8)` | -15 to +15 |
| `surround_enabled` | `SurroundEnabled(bool)` | on / off |
| `surround_level` | `SurroundLevel(i8)` | -15 to +15, while playing TV |
| `music_surround_level` | `MusicSurroundLevel(i8)` | -15 to +15, while playing music |
| `surround_mode` | `SurroundMode` | `Ambient` or `Full`, for music |
| `night_mode` | `NightMode(bool)` | on / off |
| `speech_enhancement` | `SpeechEnhancement(u8)` | 0 (off) to 4; see below |
| `audio_delay` | `AudioDelay(u8)` | 0 to 5 (lip sync) |
| `height_channel_level` | `HeightChannelLevel(i8)` | -10 to +10, the height (Atmos) speakers |

```rust
use sonos_sdk::{MusicSurroundLevel, NightMode};

let basement = sonos.speaker("Basement").unwrap();
basement.night_mode.set(NightMode(true))?;
basement.music_surround_level.set(MusicSurroundLevel::new(3))?;
println!("TV surround level: {:?}", basement.surround_level.fetch()?);
```

A soundbar answers for every setting, sub settings included, even when no sub
is bonded. Check `speaker.satellites()` before offering a sub or surround
setting. Out-of-range values are rejected with `SdkError::ValidationFailed`
before anything is sent.

`speech_enhancement` is a level. Most soundbars use only 0 (off) and 1 (on),
so read it with `is_on()` unless you show levels. Newer soundbars, such as the
Arc Ultra, report 1 to 4 for low to max, and beside it a separate switch,
`speech_enhance_enabled`, which is read-only here: older soundbars always
report it off and refuse to change it.

```rust
use sonos_sdk::SpeechEnhancement;

basement.speech_enhancement.set(SpeechEnhancement::new(1))?;
println!("speech on: {}", basement.speech_enhancement.fetch()?.is_on());
```

`height_channel_level` matters on an Arc or Era 300, but every player answers
`fetch()` for it, usually with 0, and only home theater players (soundbars and
the Amp) send it as an event. A satellite has no speaker handle and refuses it.

## Group volume

Group volume adjusts all members proportionally. Controlled via the group
handle, which addresses the group's coordinator — sending GroupRenderingControl
operations to a non-coordinator is a UPnP error 701, and `Group` routes around
that for you:

| Method | Signature | Description |
|--------|-----------|-------------|
| `set_volume` | `set_volume(volume: u16)` | Absolute group volume (0–100) |
| `set_relative_volume` | `set_relative_volume(adjustment: i16)` | Relative adjustment, returns new level |
| `set_mute` | `set_mute(muted: bool)` | Mute/unmute entire group |
| `snapshot_volume` | `snapshot_volume()` | Save current levels for restore |

```rust
let group = sonos.speaker("Living Room").unwrap().group().unwrap();

// Absolute
group.set_volume(40)?;

// Relative
let result = group.set_relative_volume(-5)?;
println!("New group volume: {}", result.new_volume);

// Mute all
group.set_mute(true)?;
```

## Snapshot group volume

`snapshot_volume()` sends `SnapshotGroupVolume` to the coordinator, which
records the members' current volumes as the ratios that subsequent group volume
changes scale against. Call it after changing an individual member's volume so
the next `group.set_volume()` keeps the new balance:

```rust
let group = sonos.speaker("Living Room").unwrap().group().unwrap();

// Re-baseline the members' relative levels
group.snapshot_volume()?;

// Members now scale from that baseline
group.set_volume(20)?;
```

The SDK exposes no restore call. To put levels back, read each member's volume
first and set them again afterwards:

```rust
let group = sonos.speaker("Living Room").unwrap().group().unwrap();

let before: Vec<_> = group
    .members()
    .into_iter()
    .map(|s| s.volume.fetch().map(|v| (s, v)))
    .collect::<Result<_, _>>()?;

group.set_volume(20)?;

for (speaker, volume) in before {
    speaker.set_volume(volume.value())?;
}
```

## Watch for changes

All volume and EQ properties support the reactive `watch()` pattern:

```rust
// Acquire every handle before the loop: iter() only emits events for
// properties that are already being watched.
let volume = speaker.volume.watch()?;
let mute = speaker.mute.watch()?;
let bass = speaker.bass.watch()?;
let treble = speaker.treble.watch()?;
let loudness = speaker.loudness.watch()?;

for _event in sonos.iter() {
    println!("Vol: {:?}, Mute: {:?}, Bass: {:?}, Treble: {:?}, Loudness: {:?}",
        volume.value(), mute.value(), bass.value(), treble.value(), loudness.value());
}
```

Group volume is also watchable:

```rust
let group = sonos.speaker("Living Room").unwrap().group().unwrap();

let vol = group.volume.watch()?;
let mute = group.mute.watch()?;

for _event in sonos.iter() {
    println!("Group vol: {:?}, mute: {:?}", vol.value(), mute.value());
}
```
