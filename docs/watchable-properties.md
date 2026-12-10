# Watchable Properties

Reference for the properties the SDK exposes, and how reading, fetching and watching each
one behaves.

Regenerate the coverage view from the tree with:

```bash
python .claude/skills/implement-service-sdk/scripts/analyze_handles.py --coverage
```

## Property Reference

57 properties are defined in `sonos-state/src/property.rs`. 52 are reachable through a
handle on `Speaker` (48) or `Group` (4). `Alarms`, `Favorites`, `Playlists` and
`SoftwareUpdate` are system-scoped handles on `SonosSystem`, and `Topology` is system-level
with no handle. Evented variables with no property are listed in
[STATUS.md](STATUS.md#diagnostic-only-variables).

| Property | Key | Service | Exposed as | `fetch()` | Emits change events |
|---|---|---|---|---|---|
| `Volume` | `volume` | RenderingControl | `speaker.volume` | yes (`GetVolume`) | yes |
| `Mute` | `mute` | RenderingControl | `speaker.mute` | yes (`GetMute`) | yes |
| `Bass` | `bass` | RenderingControl | `speaker.bass` | yes (`GetBass`) | yes |
| `Treble` | `treble` | RenderingControl | `speaker.treble` | yes (`GetTreble`) | yes |
| `Loudness` | `loudness` | RenderingControl | `speaker.loudness` | yes (`GetLoudness`) | yes |
| `Balance` | `balance` | RenderingControl | `speaker.balance` | yes (`GetVolume` on `LF` and `RF`) | yes |
| `OutputFixed` | `output_fixed` | RenderingControl | `speaker.output_fixed` | yes (`GetOutputFixed`) | yes |
| `Trueplay` | `trueplay` | RenderingControl | `speaker.trueplay` | yes (`GetRoomCalibrationStatus`) | yes |
| `TrueplayAvailable` | `trueplay_available` | RenderingControl | `speaker.trueplay_available` | yes (`GetRoomCalibrationStatus`) | yes |
| `SubEnabled` | `sub_enabled` | RenderingControl | `speaker.sub_enabled` | yes (`GetEQ`) | yes |
| `SubLevel` | `sub_level` | RenderingControl | `speaker.sub_level` | yes (`GetEQ`) | yes |
| `SurroundEnabled` | `surround_enabled` | RenderingControl | `speaker.surround_enabled` | yes (`GetEQ`) | yes |
| `SurroundLevel` | `surround_level` | RenderingControl | `speaker.surround_level` | yes (`GetEQ`) | yes |
| `MusicSurroundLevel` | `music_surround_level` | RenderingControl | `speaker.music_surround_level` | yes (`GetEQ`) | yes |
| `SurroundMode` | `surround_mode` | RenderingControl | `speaker.surround_mode` | yes (`GetEQ`) | yes |
| `NightMode` | `night_mode` | RenderingControl | `speaker.night_mode` | yes (`GetEQ`) | yes |
| `SpeechEnhancement` | `speech_enhancement` | RenderingControl | `speaker.speech_enhancement` | yes (`GetEQ`) | yes |
| `SpeechEnhanceEnabled` | `speech_enhance_enabled` | RenderingControl | `speaker.speech_enhance_enabled` | yes (`GetEQ`) | yes |
| `AudioDelay` | `audio_delay` | RenderingControl | `speaker.audio_delay` | yes (`GetEQ`) | yes |
| `HeightChannelLevel` | `height_channel_level` | RenderingControl | `speaker.height_channel_level` | yes (`GetEQ`) | yes |
| `PlaybackState` | `playback_state` | AVTransport | `speaker.playback_state` | yes (`GetTransportInfo`) | yes |
| `Position` | `position` | AVTransport | `speaker.position` | yes (`GetPositionInfo`) | yes |
| `CurrentTrack` | `current_track` | AVTransport | `speaker.current_track` | yes (`GetPositionInfo`) | yes |
| `PlayMode` | `play_mode` | AVTransport | `speaker.play_mode` | yes (`GetTransportSettings`) | yes |
| `CrossfadeMode` | `crossfade_mode` | AVTransport | `speaker.crossfade_mode` | yes (`GetCrossfadeMode`) | yes |
| `SleepTimer` | `sleep_timer` | AVTransport | `speaker.sleep_timer` | yes (`GetRemainingSleepTimerDuration`) | yes (fetched when `SleepTimerGeneration` moves) |
| `TransportActions` | `transport_actions` | AVTransport | `speaker.transport_actions` | yes (`GetCurrentTransportActions`) | yes |
| `TransportStatus` | `transport_status` | AVTransport | `speaker.transport_status` | yes (`GetTransportInfo`) | yes |
| `ValidPlayModes` | `valid_play_modes` | AVTransport | `speaker.valid_play_modes` | **no** | yes |
| `MediaSource` | `media_source` | AVTransport | `speaker.media_source` | yes (`GetMediaInfo`) | yes |
| `NextTrack` | `next_track` | AVTransport | `speaker.next_track` | **no** | yes |
| `QueuePosition` | `queue_position` | AVTransport | `speaker.queue_position` | yes (`GetPositionInfo` + `GetMediaInfo`) | yes |
| `Queue` | `queue` | Queue | `speaker.queue` | yes (`Browse` of `Q:0` on the coordinator, paged) | yes (read when the queue's `UpdateID` moves) |
| `AlarmRunning` | `alarm_running` | AVTransport | `speaker.alarm_running` | **no** | yes |
| `SnoozeRunning` | `snooze_running` | AVTransport | `speaker.snooze_running` | **no** | yes |
| `GroupMembership` | `group_membership` | ZoneGroupTopology | `speaker.group_membership` | yes (`GetZoneGroupState`) | yes |
| `Battery` | `battery` | ZoneGroupTopology | `speaker.battery` | yes (`GetZoneGroupState`; `Ok(None)` without a battery) | yes |
| `RoomName` | `room_name` | ZoneGroupTopology | `speaker.room_name` | yes (`GetZoneGroupState`) | yes |
| `SoftwareVersion` | `software_version` | ZoneGroupTopology | `speaker.software_version` | yes (`GetZoneGroupState`) | yes |
| `BondedSet` | `bonded_set` | ZoneGroupTopology | `speaker.bonded_set` | yes (`GetZoneGroupState`) | yes |
| `StatusLight` | `status_light` | DeviceProperties | `speaker.status_light` | yes (`GetLEDState`) | yes (fetched after every DeviceProperties event) |
| `ButtonLock` | `button_lock` | DeviceProperties | `speaker.button_lock` | yes (`GetButtonLockState`) | yes (fetched after every DeviceProperties event) |
| `MicEnabled` | `mic_enabled` | DeviceProperties | `speaker.mic_enabled` | **no** | yes |
| `OpticalConnected` | `optical_connected` | HTControl | `speaker.optical_connected` (`Option`) | **no** | yes |
| `IrRepeater` | `ir_repeater` | HTControl | `speaker.ir_repeater` (`Option`) | yes (`GetIRRepeaterState`) | yes |
| `LedFeedback` | `led_feedback` | HTControl | `speaker.led_feedback` (`Option`) | yes (`GetLEDFeedbackState`) | only from the fetch when a watch starts and from the SDK's own `set()`; a change made elsewhere sends no NOTIFY |
| `LineInConnected` | `line_in_connected` | AudioIn | `speaker.line_in_connected` (`Option`) | **no** | yes |
| `LineInLevel` | `line_in_level` | AudioIn | `speaker.line_in_level` (`Option`) | yes (`GetLineInLevel`) | yes |
| `GroupVolume` | `group_volume` | GroupRenderingControl | `group.volume` | yes (`GetGroupVolume`) | yes |
| `GroupMute` | `group_mute` | GroupRenderingControl | `group.mute` | yes (`GetGroupMute`) | yes |
| `GroupVolumeChangeable` | `group_volume_changeable` | GroupRenderingControl | `group.volume_changeable` | **no** | yes |
| `GroupName` | `group_name` | ZoneGroupTopology | `group.name` | yes (`GetZoneGroupState`) | yes |
| `Alarms` | `alarms` | AlarmClock | `system.alarms()` | yes (`ListAlarms`) | yes (fetched when `AlarmListVersion` moves) |
| `Favorites` | `favorites` | ContentDirectory | `system.favorites()` | yes (`Browse` of `FV:2`, paged) | yes (read when `FavoritesUpdateID` moves) |
| `Playlists` | `playlists` | ContentDirectory | `system.playlists()` | yes (`Browse` of `SQ:`, paged) | yes (read when `SavedQueuesUpdateID` moves) |
| `SoftwareUpdate` | `software_update` | ZoneGroupTopology | `system.software_update()` | **no** | yes |
| `Topology` | `topology` | ZoneGroupTopology | `SonosSystem` | — | **no** |

These rows are the exceptions worth knowing:

- **`GroupVolumeChangeable` has no `fetch()`.** GroupRenderingControl exposes no
  `GetGroupVolumeChangeable`, so the property implements none of the fetch traits. `get()`
  and `watch()` work; its value arrives only from an event. Polling leaves it `None`.
- **`ValidPlayModes` has no `fetch()` either.** `CurrentValidPlayModes` is in AVTransport
  `LastChange` but no action returns it, so the first NOTIFY after `watch()` carries it and
  polling leaves it `None`. It is the coordinator's value. While it is watched and the
  coordinator's AVTransport events arrive by NOTIFY, `Speaker::set_play_mode` refuses a mode it leaves out (on Spotify Connect the list is
  empty and the speaker would otherwise accept `SetPlayMode` and change nothing).
- **`NextTrack` has no `fetch()` either.** Every AVTransport NOTIFY carries `NextTrackURI`
  and `NextTrackMetaData`, but no action returns them (`GetPositionInfo` has only the
  current track, and `GetMediaInfo`'s `NextURI` is `NextAVTransportURI`, which is always
  empty here). The first NOTIFY after `watch()` fills it and polling leaves it `None`. It
  is the coordinator's value; on Spotify Connect and other sources with no next track it
  `is_empty()`.
- **`AlarmRunning` and `SnoozeRunning` have no `fetch()` either.** Every AVTransport NOTIFY
  carries both, but no action returns them: `GetRunningAlarmProperties` fails with UPnP error
  800 when no alarm is running. The first NOTIFY after `watch()` fills them and polling leaves
  them `None`. They are the coordinator's values. For the running alarm's id, call
  `Speaker::get_running_alarm_properties()`.
- **`MicEnabled` has no `fetch()` and no `set()`.** Every DeviceProperties NOTIFY carries
  `MicEnabled`, but no action returns or sets it: most models switch the microphone with a
  physical button. The first NOTIFY after `watch()` fills it and polling leaves it `None`.
  Only a speaker with a microphone sends it (a Roam, One or Era does; a Playbar, Amp or
  Connect:Amp does not), so on a speaker without one `get()` stays `None`, not `false`.
  The topology's `MicEnabled` attribute is not used: it says `0` for every speaker, with a
  microphone or without.
- **`OpticalConnected`, `IrRepeater` and `LedFeedback` exist only on a home-theater speaker.** HTControl is
  served by soundbars (Playbar, Playbase, Beam, Arc, Ray) and the Amp; every other speaker
  answers its SUBSCRIBE with 503. So `speaker.optical_connected`, `speaker.ir_repeater` and
  `speaker.led_feedback` are `Option`s, `None` on any other model, and there is nothing to watch there.
  `OpticalConnected` (`TOSLinkConnected`) has no `fetch()`: no action returns it, so the
  first HTControl NOTIFY after `watch()` fills it and polling leaves it `None`. It reports
  the optical input only; a TV on an HDMI input leaves it `false`. `IrRepeater` is evented,
  fetchable (`GetIRRepeaterState`) and settable (`SetIRRepeaterState`). `LedFeedback`
  (`LEDFeedbackState`: whether the status light flashes to acknowledge a remote command) is
  fetchable and settable but not evented: changing it sends no NOTIFY, not even an empty one.
  `watch()` fetches it once when the watch starts; after that only `fetch()` sees a change
  made in another app.
- **`LineInConnected` and `LineInLevel` exist only on a speaker with a line-in.** AudioIn is
  served by the Connect, Connect:Amp, Amp, Port, Play:5, Five and Era 100/300; every other
  speaker answers its SUBSCRIBE with 503. So `speaker.line_in_connected` and
  `speaker.line_in_level` are `Option`s, `None` on any other model. `LineInConnected` has no
  `fetch()`: no action returns it, so the first AudioIn NOTIFY after `watch()` fills it and
  polling leaves it `None`. It says a cable is plugged in, not that the line-in is playing.
  `LineInLevel` is evented, fetchable (`GetLineInLevel`) and settable (`SetLineInLevel`, each
  level 1 to 10). `LineInConnected` is read-only; the input's name and icon reach consumers
  only as diagnostics.
- **`SleepTimer` is fetched on change.** AVTransport events carry `SleepTimerGeneration`,
  `0` when no timer is set and otherwise a counter the coordinator moves when a timer is set
  or changed, never the remaining time. A `0` reads as no timer at once; a new non-zero
  generation makes the SDK fetch `GetRemainingSleepTimerDuration` from the coordinator.
  `remaining_ms` is a snapshot from that fetch; it does not count down in the cache, and a
  timer that runs out sends no event, so the last snapshot stays until the next fetch.
- **`StatusLight` and `ButtonLock` are fetched on every DeviceProperties event.** Neither
  is evented: setting either sends a DeviceProperties NOTIFY in which no variable changed.
  So while one is watched, the SDK fetches it (`GetLEDState`, `GetButtonLockState`) after
  each DeviceProperties event from that speaker, and once when the watch starts. A NOTIFY
  that only bumps the household's `SettingsReplicationState` is dropped first and fetches
  nothing. Under polling, the poll reads both values itself.
- **`Queue` is the coordinator's, and read on change.** A group plays its coordinator's
  queue (`Q:0`); a member's own `Q:0` is not it (live: members of a 224-track group held 0
  tracks, or a stale copy), so every speaker reads the coordinator's copy and a watch
  subscribes the coordinator's Queue service. Its events carry only the queue's `UpdateID`;
  when that moves, the SDK reads every track again with `Browse`, 100 at a time, and a new
  watch reads them too. Each `ChangeEvent` carries the whole queue. Under polling, a
  one-track `Browse` reads the same `UpdateID`. Read-only.
- **`Alarms`, `Favorites` and `Playlists` belong to the household.** They are the
  system-scoped properties: every speaker reports the same list, so each hangs off
  `SonosSystem` (`alarms()`, `favorites()`, `playlists()`, handles on the speaker with the
  lowest id) and the store keeps one copy. Events never carry any of the lists. AlarmClock
  sends `AlarmListVersion`, whose counter every create, change or delete moves, and the SDK
  then fetches `ListAlarms`; ContentDirectory sends `FavoritesUpdateID` and
  `SavedQueuesUpdateID`, and the SDK then reads `FV:2` or `SQ:` with `Browse`, 100 entries
  at a time. A new watch fetches each too. `SonosSystem` creates, changes and deletes alarms
  (`create_alarm`, `update_alarm`, `set_alarm_enabled`, `delete_alarm`); the write moves
  `AlarmListVersion`, which refetches the list. Favorites and playlists are read-only for now. Under polling no
  action reports `FavoritesUpdateID` or `SavedQueuesUpdateID`; the poll reads the speaker's
  own version of `FV:2` and `SQ:` instead, and a watched list is read again when its
  version moves.
- **`SoftwareUpdate` belongs to the household too, and is event-only.** It is the
  firmware update Sonos offers (`AvailableSoftwareUpdate`, the same on every speaker), on
  `system.software_update()`. The one action that returns it, `CheckForUpdate`, asks Sonos
  to check, so the SDK never calls it: there is no `fetch()`, the poll does not carry it,
  and `get()` is `None` until a ZoneGroupTopology NOTIFY arrives. Any speaker's topology
  NOTIFY fills it, and a change is told on every speaker it is watched through.
  `SoftwareUpdate::is_newer_than(&speaker.software_version)` says whether a speaker is
  behind; the item does not say which models it applies to.
- **`Battery` exists only on a battery speaker** (Roam, Move). It is parsed from the
  member's `MoreInfo` topology attribute and keyed on `BattPct`, because a Connect:Amp
  fills the same attribute with `TargetRoomName:<room>`. On any other speaker `get()`
  stays `None` and `fetch()` returns `Ok(None)`. It updates only when a topology NOTIFY
  arrives. A Roam 2 on its charger at 99-100% sent none in 26 minutes of watching, so
  treat the value as possibly minutes old. Speakers can also disagree: the Roam's own
  `GetZoneGroupState` said `BattPct:99,BattTmp:35` for that whole time while every
  other speaker said `BattPct:100,BattTmp:36`, so `fetch()` (which asks the speaker
  itself) and an event from another speaker's subscription can differ by a point.
- **`Balance` is the `LF` and `RF` channel volumes**, which Sonos sends with Master in
  every volume NOTIFY and keeps apart from it. Centred is 100/100; the app's slider
  lowers the far side, so `left: 0, right: 100` is panned fully right
  (`position()` 100). There is no `<Balance>` state variable.
- **`OutputFixed` is read-only.** While `true` the line-out runs at full level and the
  speaker ignores volume changes. Only line-out devices (Connect, Port) can turn it on; a
  Connect:Amp, Amp, Roam 2 and Playbar each answered `GetSupportsOutputFixed` with `0`
  and reported `false`. Satellites answer `GetOutputFixed`
  with error 803. The SDK does not wrap `SetOutputFixed`: switching it on sends full-level
  audio to whatever amplifier is connected.
- **`Trueplay` and `TrueplayAvailable` are two properties** because they are two
  variables, `SonarEnabled` and `SonarCalibrationAvailable`, and they differ: switching
  Trueplay off leaves `TrueplayAvailable` true. Only `Trueplay` has `set()`; a
  calibration is made in the Sonos app. Switching it also
  changes values the tuning owns: on the Playbar, turning it off moved the rear audio
  delays from 0 to 1, and turning it back on restored 0. ZoneGroupTopology also reports
  the state per member as `RoomCalibrationState` (1 on, 3 off, 4 no calibration,
  5 satellite); the SDK reads RenderingControl instead, which has a fetch and a setter.
- **`Topology` emits no change events.** It is the one property whose `to_change()` is not
  overridden, because it is written wholesale by `initialize()` rather than per property.
  It updates the store but cannot ride in a `ChangeEvent`, so it is not watchable.

`to_change()` defaults to `None`. A new property that does not override it will store
values correctly and emit nothing — the symptom is a `watch()` that never fires.

## The Three Access Methods

Every handle offers the same three methods.

```rust
use sonos_sdk::prelude::*;
use sonos_sdk::SonosSystem;

let system = SonosSystem::new()?;
let speaker = system.speaker("Living Room").ok_or("no speaker")?;

// Cached read. No network call, no subscription. `None` until something populates it.
let cached = speaker.volume.get();

// Fresh read. Blocking SOAP call, and it updates the cache.
let fresh = speaker.volume.fetch()?;

// Reactive. Registers the watch and opens the UPnP subscription if this is the
// first holder.
let volume = speaker.volume.watch()?;
```

`watch()` does not wait for a value: it does no network I/O, so `value()` and `get()` are
`None` until the first event lands (~100 ms on a LAN). `watch_or_fetch()` is a fourth option:
it watches, and additionally does one `fetch()` to prime the cache so `value()` is populated
before the first event arrives.

### Hold the watch handle

`WatchHandle` is `#[must_use]`, and dropping it starts a 50 ms grace period after which
the subscription is torn down. Acquire it **once, outside** any render or event loop:

```rust
// Correct: one handle, held across the whole loop.
let volume = speaker.volume.watch()?;

for event in system.iter() {
    if event.property_key() == "volume" {
        // `value()` re-reads the store on each call, so the handle stays current.
        println!("volume now {:?}", volume.value());
    }
}
```

Re-acquiring inside the loop makes each iteration drop the previous handle, which
schedules a teardown that the next iteration then has to cancel. The 50 ms grace period
exists to absorb exactly that churn, but it is a safety net, not a licence.

`WatchHandle` is a live view, not a snapshot: it holds a read closure, so `value()`
reflects the store at call time. There is no `Deref` — use `value()`, `has_value()`,
`mode()` and `has_realtime_events()`.

### Watch modes

`WatchHandle::mode()` reports how updates are arriving right now; it is re-read on every
call, so an `Events` handle reports `Polling` once the fallback delivers an update and `Events`
again after the next NOTIFY:

| Mode | Meaning |
|---|---|
| `Events` | Real-time UPnP NOTIFY callbacks |
| `Polling` | Callbacks are blocked (firewall); the value is polled on an interval |
| `CacheOnly` | Neither is available; the handle reads the store and nothing refreshes it |

## How a Change Reaches You

```
Device NOTIFY
    │
    ▼
sonos-events callback server        routes by SID
    │
    ▼
sonos-events EventProcessor         enriches into EnrichedEvent { service, event_data: EventData }
    │
    ▼
sonos-state decoder                 EventData -> Vec<PropertyChange>
    │
    ▼
sonos-state event worker            writes the store, then, for each change:
    │                               is (speaker_id, property_key) in the watched set?
    ▼
EventFanout                         if watched, clone the ChangeEvent into every
    │                               subscriber's own unbounded mpsc queue
    ▼
manager.iter() / system.iter()      blocks on recv()
```

Three consequences follow from this shape:

- **Storage is unconditional, emission is not.** Values are written whether or not anyone
  is watching, so `get()` works without a `watch()`. Only pairs in the watched set produce
  a `ChangeEvent`, so nothing fans out work nobody asked for.
- **Each `iter()` is independent.** `EventFanout` gives every subscriber its own queue, so
  two loops each see every event rather than splitting the stream, and a slow consumer
  cannot starve a fast one. The cost is that a subscriber which never drains grows its
  queue without bound.
- **Identical values are not re-emitted.** The store reports whether a write actually
  changed the value, and an unchanged write emits nothing.

`ChangeEvent` carries `speaker_id`, `change` (the typed `PropertyChange`, new value
included), `source` and `timestamp`. The property key and service are **methods**, derived
from `change`:

```rust
for event in system.iter() {
    match &event.change {
        PropertyChange::Volume(v) => println!("volume {}", v.value()),
        PropertyChange::Mute(m) => println!("mute {:?}", m),
        _ => {}
    }

    // Also available:
    let _key: &'static str = event.property_key();
    let _service = event.service();
}
```

Matching on `event.change` is preferred over comparing `event.property_key()`: the new
value is already in hand, so no follow-up `get()` is needed, and a burst of queued events
shows every value rather than the latest one repeated.

## Related

- [Project Status](STATUS.md) — per-service coverage across all four layers
- [Adding Services](adding-services.md) — how to add a new property end to end
- `docs/specs/sonos-state.md` — the store, the watched set and `EventFanout` in detail
