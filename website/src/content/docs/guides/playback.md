---
title: Playback
description: Transport controls, seeking, play modes, crossfade, and URI sources.
---

All playback methods are synchronous SOAP calls that return `Result<(), SdkError>` unless otherwise noted.
`play()`, `pause()`, and `stop()` also write the resulting `PlaybackState` into the cache on success; the
other transport calls leave the cache to the device's own event.

## Transport controls

| Method | Description |
|--------|-------------|
| `play()` | Start or resume playback |
| `pause()` | Pause playback |
| `stop()` | Stop playback |
| `next()` | Skip to next track |
| `previous()` | Skip to previous track |

```rust
use sonos_sdk::prelude::*;

fn main() -> Result<(), SdkError> {
    let sonos = SonosSystem::new()?;
    let speaker = sonos.speaker("Living Room").unwrap();

    speaker.play()?;
    speaker.pause()?;
    speaker.stop()?;
    speaker.next()?;
    speaker.previous()?;

    Ok(())
}
```

## Seek

Seek accepts a `SeekTarget` enum:

| Variant | Example | Description |
|---------|---------|-------------|
| `SeekTarget::Time(String)` | `"0:02:30"` | Absolute position (H:MM:SS) |
| `SeekTarget::Track(u32)` | `3` | Jump to track number (1-based) |
| `SeekTarget::Delta(String)` | `"+0:00:30"` | Relative offset (prefix with +/-) |

```rust
// Seek to 2 minutes 30 seconds
speaker.seek(SeekTarget::Time("0:02:30".into()))?;

// Jump to track 3
speaker.seek(SeekTarget::Track(3))?;

// Skip forward 30 seconds
speaker.seek(SeekTarget::Delta("+0:00:30".into()))?;

// Skip backward 10 seconds
speaker.seek(SeekTarget::Delta("-0:00:10".into()))?;
```

## Play mode

| Mode | Description |
|------|-------------|
| `Normal` | Sequential playback |
| `RepeatAll` | Repeat entire queue |
| `RepeatOne` | Repeat current track |
| `Shuffle` | Shuffle with repeat |
| `ShuffleNoRepeat` | Shuffle without repeat |
| `ShuffleRepeatOne` | Shuffle, repeat one |

```rust
speaker.set_play_mode(PlayMode::Shuffle)?;
speaker.set_play_mode(PlayMode::RepeatAll)?;
speaker.set_play_mode(PlayMode::Normal)?;

// Read it back (the group coordinator's mode)
let mode = speaker.play_mode.fetch()?;
println!("Play mode: {mode}");
```

Not every source takes every mode; see
[Query available play modes](#query-available-play-modes).

## Crossfade

```rust
// Enable crossfade between tracks
speaker.set_crossfade_mode(true)?;

// Disable crossfade
speaker.set_crossfade_mode(false)?;

// Check current state (the group coordinator's setting)
let crossfade = speaker.crossfade_mode.fetch()?;
println!("Crossfade: {}", crossfade.is_enabled());
```

## Set transport URI

Controls what the speaker plays. Used behind the scenes for queues, radio, line-in, and grouping.

```rust
// Play a radio stream
speaker.set_av_transport_uri(
    "x-rincon-mp3radio://streams.example.com/jazz",
    "", // metadata (DIDL-Lite XML, optional)
)?;
speaker.play()?;

// Play from the speaker's queue
speaker.set_av_transport_uri("x-rincon-queue:RINCON_XXX#0", "")?;
speaker.play()?;
```

## Gapless playback

Pre-load the next source so the speaker transitions seamlessly:

```rust
speaker.set_next_av_transport_uri(
    "x-rincon-mp3radio://streams.example.com/next",
    "",
)?;
```

## Query available actions

Which actions are valid depends on the source and the queue position: a radio
stream has no `Next`, and `Previous` appears only past the first track or with
repeat on. Use `transport_actions` to enable or disable transport buttons. It
is the group coordinator's value, so a group member reports what its group can
do:

```rust
let actions = speaker.transport_actions.fetch()?;
println!("Available: {actions}");
// e.g. "Set, Stop, Pause, Play, X_DLNA_SeekTime, Next, X_DLNA_SeekTrackNr"
if actions.can_next() {
    speaker.next()?;
}
```

It is watchable too: the speaker sends a new list whenever it changes.

## Check for playback errors

`transport_status` is `Ok` while the transport is healthy and `ErrorOccurred`
when the last playback attempt failed, for example a stream that would not
load. Like `playback_state` it is the group coordinator's value:

```rust
if !speaker.transport_status.fetch()?.is_ok() {
    println!("Playback failed");
}
```

## Query available play modes

Not every source takes every play mode. The queue allows shuffle, repeat,
repeat one and crossfade; Spotify Connect allows none, and a speaker playing it
accepts `set_play_mode` and changes nothing. `valid_play_modes` says which are
allowed. No request returns it, so it has no `fetch()`: watch it, and the
speaker's first event fills it. While it is watched and its events arrive,
`set_play_mode` returns an error for a mode the source does not allow instead
of sending it. If events have fallen back to polling, which does not report
play modes, the mode is sent as before:

```rust
let modes = speaker.valid_play_modes.watch()?;
// ...once the first event has arrived:
if let Some(valid) = modes.value() {
    println!("Allowed: {valid}"); // e.g. "SHUFFLE,REPEAT,REPEATONE,CROSSFADE"
}
match speaker.set_play_mode(PlayMode::Shuffle) {
    Ok(()) => {}
    Err(SdkError::InvalidOperation(why)) => println!("{why}"),
    Err(e) => return Err(e.into()),
}
```

## Reactive playback state

The `playback_state` property is watchable. Acquire the handle before the loop —
`sonos.iter()` only emits events for properties already under watch:

```rust
let state = speaker.playback_state.watch()?;

for _event in sonos.iter() {
    println!("State: {:?}", state.value());
}
```

## Current track info

`CurrentTrack`'s text fields are all `Option<String>`, because a stream may supply any
subset of them. `duration_ms` is the track's length (`Option<u64>`), `None` for a
stream, Spotify Connect, TV or line-in. `display()` formats whatever is present as `"artist - title"`,
falling back to whichever half exists.

```rust
let track = speaker.current_track.fetch()?;
println!("{}", track.display());
println!("album: {:?}, art: {:?}", track.album, track.album_art_uri);
```

`album_art_uri` is whatever the speaker reported, which is often a path on the
speaker (`/getaa?s=1&u=...`) rather than a full URL. `album_art_url(ip)` returns
an absolute URL either way, resolving a path against the speaker that reported
the track:

```rust
if let Some(url) = track.album_art_url(speaker.ip) {
    println!("art: {url}");
}
```

`track.source()` classifies the track URI into a `PlaybackSource`. A speaker
grouped under a coordinator reports `PlaybackSource::GroupFollower` and carries
no track of its own, so read the coordinator instead:

```rust
use sonos_sdk::PlaybackSource;

if track.source() == Some(PlaybackSource::GroupFollower) {
    // ask speaker.group() for its coordinator's current_track
}
```

The track URI does not show queue playback. `media_source` is what the group
plays from: the transport URI, classified the same way, and the source's name
(a radio station, or `"Spotify"` for Spotify Connect). It is the group
coordinator's value, so a group member reports its group's source:

```rust
let media = speaker.media_source.fetch()?;
match media.source() {
    Some(PlaybackSource::Queue) => println!("playing the queue"),
    Some(PlaybackSource::Tv) => println!("playing the TV"),
    None => println!("nothing loaded"),
    Some(other) => println!("{other:?} {}", media.title.as_deref().unwrap_or("")),
}
```

`next_track` is the track that plays after this one, with the same fields as
`current_track` except `duration_ms`. No request returns it, so it has no
`fetch()`: watch it, and the speaker's first event fills it. It is empty when the source has no next
track, as on Spotify Connect or the last track of the queue:

```rust
let next = speaker.next_track.watch()?;
// ...once the first event has arrived:
if let Some(next) = next.value().filter(|n| !n.is_empty()) {
    println!("Up next: {}", next.display());
}
```

`queue_position` is the current track's number and the track count. They
count the queue while the group plays it; Spotify Connect reports track 1 of
1, and nothing loaded 0 of 0. Like `media_source` it is the group
coordinator's value:

```rust
let position = speaker.queue_position.fetch()?;
if speaker.media_source.fetch()?.source() == Some(PlaybackSource::Queue) {
    println!("Track {} of {}", position.track, position.total);
}
```

`queue` is the queue itself, every track in play order. It is the group
coordinator's too: a group plays its coordinator's queue, whichever member you
ask.

```rust
let queue = speaker.queue.fetch()?;
for item in queue.iter() {
    println!("{:>3}. {}", item.position, item.display());
}
```

Events say only that the queue changed, so `watch()` reads it when it starts
and again after every track added, removed or moved. Each change carries the
whole queue, which can run to hundreds of tracks. Album art is usually a path
on the speaker: `item.album_art_url(ip)` makes it a URL. The queue is
read-only from this handle. `add_uri_to_queue()` and the
`remove_*_from_queue()` methods edit it, but they act on the speaker you call
them on, and a group member's own queue is not the group's. Call them on the
coordinator:

```rust
let coordinator = speaker.group().and_then(|g| g.coordinator()).unwrap_or(speaker.clone());
let queue = coordinator.queue.fetch()?;
// A track's object ID is `Q:0/<position>`; `update_id()` is the queue
// version `remove_track_from_queue()` asks for.
coordinator.remove_track_from_queue("Q:0/3", queue.update_id())?;
```

Watch for track changes:

```rust
let track = speaker.current_track.watch()?;

for _event in sonos.iter() {
    if let Some(t) = track.value() {
        println!("Now playing: {}", t.display());
    }
}
```

## Position

`Position` reports milliseconds, and `progress()` turns it into a 0.0–1.0
fraction for a progress bar:

```rust
let pos = speaker.position.fetch()?;
println!("{}ms of {}ms ({:.0}%)", pos.position_ms, pos.duration_ms, pos.progress() * 100.0);
```

Speakers don't include the position in their events, so a watched `Position`
doesn't tick on its own. The SDK fetches it when the watch starts and again
whenever the track or play state changes. In between, the value is a snapshot:
to show a moving progress bar, add the time elapsed since the last update
while the speaker is playing. If you only need the track's length, read
`current_track`'s `duration_ms`: it arrives with every track change, with no fetch.

```rust
let position = speaker.position.watch()?;
// position.value() updates on track changes, play, pause and stop.
```

## Sonos favorites

Favorites belong to the household, not to one speaker, so they are on the system:

```rust
let favorites = system.favorites().expect("a speaker").fetch()?;
for favorite in favorites.iter() {
    println!(
        "{} ({}) {:?}",
        favorite.title,
        favorite.description.as_deref().unwrap_or(""), // usually the music service
        favorite.kind, // InstantPlay, Shortcut, or None when the device does not say
    );
}
```

A favorite that plays directly carries its `uri` and `metadata`, which
`set_av_transport_uri(uri, metadata)` accepts. A shortcut (such as a Sonos Radio
collection) opens a view in the Sonos app instead, and has no `uri`.

`watch()` on `system.favorites()` reads the list when it starts and again each
time a favorite is added, changed or removed, on any speaker or in the Sonos
app: events say only that the list changed. The list is read-only from the SDK.
