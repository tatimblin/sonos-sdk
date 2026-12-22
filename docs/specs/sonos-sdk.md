# sonos-sdk Specification

---

## 1. Purpose & Motivation

### 1.1 Problem Statement

The lower-level crates in this workspace each solve one problem well and none of them alone.
`sonos-discovery` finds speakers, `sonos-api` speaks UPnP/SOAP, `sonos-state` caches values and
announces changes, and `sonos-events` reference-counts subscriptions, receives their events and
falls back to polling. Building an application directly on those means:

1. **Discovering devices and tracking their IPs**, including across a DHCP move.
2. **Constructing and validating a typed operation** for every read and every command.
3. **Wiring the state cache** so a fetched value is visible to the rest of the process.
4. **Owning subscription lifetime** — knowing which UPnP service backs which property, when to
   subscribe, and when it is safe to tear down.
5. **Keeping those four in agreement**, especially around groups, where the coordinator owns
   playback state for every member.

`sonos-sdk` is the single crate an application depends on. It exposes a DOM-like surface —
`speaker.volume.get()`, `speaker.volume.fetch()`, `speaker.volume.watch()`, `speaker.play()` —
and owns the coordination behind it.

### 1.2 Design Goals

| Priority | Goal | Rationale |
|----------|------|-----------|
| P0 | Fully synchronous API | Every public method is a plain `fn`. The target consumer is a blocking render loop or a CLI; neither should need a runtime handle or an `.await` |
| P0 | DOM-like property access | `speaker.volume` is a field carrying `get`/`fetch`/`watch`, so the three ways to read one property are discoverable from one place and cannot drift apart |
| P0 | Read and control in one surface | Reading volume and setting it belong on the same type. Properties cover reads; methods on `Speaker` and `Group` cover commands |
| P0 | Correct under grouping | A grouped member must report its coordinator's playback state, and a command sent to a member must land where the reads look |
| P1 | Pay only for what you use | A fetch-only program creates no subscriptions, no callback server, no runtime and no threads. Event infrastructure is built on the first `watch()` |
| P1 | RAII subscription lifetime | Holding a `WatchHandle` holds a subscription; dropping it releases one. There is no `unwatch()` to forget |
| P1 | No leaks across construction | Dropping a `SonosSystem` releases the state manager, the event-worker thread, the runtime and the callback socket |
| P2 | Offline-constructible for tests | Consumers must be able to build a fully-formed system from a synthetic device list with provably zero network I/O |

### 1.3 Non-Goals

- **Low-level UPnP access.** Operations that the SDK does not surface are reached through
  `sonos-api` directly. This crate does not aim to expose all 52 of them.
- **Manual subscription management.** Ref counting, grace periods, renewal and polling fallback
  live in `sonos-events`, behind `sonos-state`. The SDK says which service a property needs
  and holds a guard.
- **Async.** There is no `tokio` dependency, no `async fn` and no `.await` in this crate. A
  tokio runtime exists inside `sonos-events`, created lazily on the first `watch()` and
  never surfaced here.
- **Persistence beyond a discovery cache.** The only thing written to disk is the device list
  (§4.6); property values live for the life of the `SonosSystem`.
- **Content browsing.** The household's Sonos favorites and Sonos playlists
  (`favorites()`, `playlists()`) and a group's queue (`speaker.queue`) are readable, but
  there is no music-library or music-service browsing or search.

### 1.4 Success Criteria

- [x] Every public method on `SonosSystem`, `Speaker`, `Group` and the property handles is
      synchronous
- [x] `speaker.volume.get()` returns the cached value with no network call
- [x] `speaker.volume.fetch()` performs one SOAP round trip and updates the shared cache
- [x] `speaker.volume.watch()` returns a `WatchHandle` whose `value()` is live for the handle's
      whole lifetime
- [x] `speaker.play()` and the rest of the control surface write the cache optimistically, so a
      subsequent `get()` reflects the command without waiting for an event
- [x] A `PerCoordinator` property read through a grouped member resolves to the coordinator
- [x] `drop(system)` releases the `StateManager` — asserted through a `Weak` that outlives it
- [x] `SonosSystem::from_devices_offline` performs no network I/O

---

## 2. Architecture

### 2.1 High-Level Design

```
+---------------------------------------------------------------------------+
|                          sonos-sdk (public)                               |
+---------------------------------------------------------------------------+
|  SonosSystem                             src/system.rs                    |
|    state_manager: Arc<StateManager>      (shared; sole owner of events)   |
|    api_client:    SonosClient            (clone of the SOAP singleton)    |
|    speakers:      RwLock<HashMap<String, Speaker>>   keyed on room name   |
|    last_rediscovery: AtomicU64           rediscovery cooldown             |
|    discovery:     Discovery              Sdk / Caller / Offline (8.5)     |
+---------------------------------------------------------------------------+
|  Speaker  src/speaker.rs            |  Group  src/group.rs                |
|    id / name / ip / model_name      |    id, coordinator_id()             |
|    volume, mute, bass, treble,      |    volume, mute,                    |
|    loudness, playback_state,        |    volume_changeable                |
|    position, current_track,         |    coordinator(), members(),        |
|    group_membership                 |    add_speaker(), remove_speaker(), |
|    play/pause/stop/seek/queue/...   |    dissolve(), set_volume(), ...    |
+---------------------------------------------------------------------------+
|  PropertyHandle<P>  src/property/handles.rs                               |
|    get()   -> Option<P>          cached read, one RwLock read             |
|    fetch() -> Result<P>          SOAP round trip + stamped cache write    |
|    watch() -> Result<WatchHandle<P>>   RAII lease + live read closure     |
|                                                                           |
|  GroupPropertyHandle<P>  src/property/handles.rs       same triad, group  |
+---------------------------------------------------------------------------+
                 |                    |                    |
                 v                    v                    v
+----------------------+  +----------------------+  +----------------------+
| sonos-state          |  | sonos-api            |  | sonos-discovery      |
| StateManager:        |  | SonosClient:         |  | get_with_timeout():  |
|  cache + fan-out     |  |  execute_enhanced    |  |  SSDP sweep          |
+----------------------+  +----------------------+  +----------------------+
                 |
                 v  (lazily, on first watch(): StateManager::start_events())
+---------------------------------------------------------------------------+
| sonos-events (one worker thread, one current-thread tokio runtime)        |
|   subscription ref counting, callback server, polling fallback            |
+---------------------------------------------------------------------------+
```

**Design Rationale**: the crate is a facade. The DOM-like shape — a property as a *field* that
carries its own verbs — was chosen over `speaker.get_property::<Volume>()` because it makes the
API navigable by autocomplete, and because it puts `get`, `fetch` and `watch` for one property
in one type where they cannot acquire inconsistent semantics.

Everything is synchronous because the two layers below the SDK already are: `sonos-api` blocks
on `ureq`, and `sonos-state` is a `std::thread` plus `std::sync::mpsc`. The async machinery
that does exist is confined to `sonos-events`' worker thread, which owns its own
current-thread runtime. A caller never sees it, and this crate does not depend on
`sonos-events` at all: it reaches the event manager through `StateManager::event_manager()` and
names `WatchGuard` through `sonos_state::WatchGuard`.

### 2.2 Module Structure

```
sonos-sdk/src/
├── lib.rs              # Public surface and re-exports
├── prelude.rs          # pub mod prelude — the common subset
├── system.rs           # SonosSystem: discovery, registry, groups, iter()  (private mod)
├── speaker.rs          # Speaker, SeekTarget, PlayMode                     (private mod)
├── group.rs            # Group, GroupChangeResult                          (private mod)
├── error.rs            # SdkError                                          (private mod)
├── cache.rs            # Discovery cache on disk                           (private mod)
├── refresh.rs          # Background refetch of watched values events omit (private mod)
└── property/           # pub mod property
    ├── mod.rs          # Re-exports every handle type
    └── handles.rs      # PropertyHandle, GroupPropertyHandle, WatchHandle, DiagnosticsHandle,
                        #   Fetchable / GroupFetchable (pub), FetchableWithContext (crate),
                        #   SpeakerContext, GroupContext, type aliases
```

| Module | Responsibility | Visibility |
|--------|---------------|------------|
| `system` | Construction, discovery, speaker/group registry, change iteration | `mod` (private); `SonosSystem` re-exported at `src/lib.rs` |
| `speaker` | `Speaker` plus the AVTransport and RenderingControl command surface | `mod` (private); types re-exported at `src/lib.rs` |
| `group` | `Group` plus group lifecycle and GroupRenderingControl commands | `mod` (private); types re-exported at `src/lib.rs` |
| `error` | `SdkError` | `mod` (private); re-exported at `src/lib.rs` |
| `cache` | Disk cache of discovered devices | `mod` (private); nothing is `pub` |
| `refresh` | Refetches a watched value that events do not carry when it goes stale, e.g. `Position` (§4.7) | `mod` (private); nothing is `pub` |
| `property` | Handle types and fetch traits | `pub mod` (`src/lib.rs`) |
| `prelude` | The subset most programs need | `pub mod` (`src/lib.rs`) |

Only `property` and `prelude` are public modules. Everything else reaches the user through
re-exports, so the module layout is free to change without breaking callers.

`Fetchable` and `GroupFetchable` are deliberately **not** re-exported at the crate root: they
are the extension points for adding a property to this crate, not part of a consumer's
vocabulary. They are reachable as `sonos_sdk::property::Fetchable`. `FetchableWithContext` is
crate-private: its implementors, `GroupMembership`, `Battery`, `RoomName`, `SoftwareVersion` and `BondedSet`,
each get a concrete `fetch()`, so no caller outside the crate can use the trait.

### 2.3 Key Types

#### `SonosSystem` (`src/system.rs`)

```rust
pub struct SonosSystem {
    state_manager: Arc<StateManager>,
    api_client: SonosClient,
    speakers: RwLock<HashMap<String, Speaker>>,  // keyed on display name
    last_rediscovery: AtomicU64,
    discovery: Discovery,                        // Sdk (new), Caller (from_ips), Offline (tests)
}
```

**Purpose**: the entry point. Discovers devices, owns the shared `StateManager` and SOAP client,
and hands out `Speaker` and `Group` handles.

It derives nothing — it is not `Clone`, not `Debug`, not `Default`. `new()` returns
`Result<Self, SdkError>`.

**Invariants**:
- Every visible discovered device has an entry in `speakers`; satellites and the hidden second
  speaker of a stereo pair do not (§3.1)
- The `StateManager` knows every discovered device
- The event manager is unset until the first `watch()` triggers lazy initialisation
- Dropping a `SonosSystem` releases its `StateManager` (§8.7)

**Household values**: a value that belongs to the whole household rather than a speaker is
reached through a method on the system, not a field, because the system's speaker set can
change. `alarms()` returns `Option<AlarmsHandle>`, a `PropertyHandle<Alarms>` built on the
speaker with the lowest id (`None` with no speakers); `favorites()` returns
`Option<FavoritesHandle>`, `playlists()` `Option<PlaylistsHandle>` and `software_update()`
`Option<SoftwareUpdateHandle>` on the same speaker (the private `household_context()`).
`SoftwareUpdate` is event-only: `CheckForUpdate`, the one action that returns it, asks Sonos
to check for updates, so its handle has no `fetch()` and `get()` is `None` until a
ZoneGroupTopology NOTIFY arrives. Every
speaker serves the same household copy, and sonos-state stores it once (`Scope::System`), so `get()` is the same whichever speaker
the handle picked; picking the same one each call keeps repeated `watch()`es on one
subscription. The handles are read-only (no `set()`).

**Alarm writes**: `create_alarm(&Alarm) -> Result<u32>` (the `AssignedID`; `alarm.id` is
ignored), `update_alarm(&Alarm)`, `delete_alarm(id)` and `set_alarm_enabled(id, bool)` send
AlarmClock's `CreateAlarm`, `UpdateAlarm` and `DestroyAlarm` to the `household_context()`
speaker. Each builds its operation first, and `AlarmSettings` validation (times `hh:mm:ss`,
volume 0-100, recurrence `ONCE`/`WEEKDAYS`/`WEEKENDS`/`DAILY`/`ON_<days 0-6>`, a play mode,
a room) fails with `SdkError::ValidationFailed` before any request. A `play_mode` of `None`
is sent as `NORMAL`. `UpdateAlarm` replaces every setting, so `set_alarm_enabled` fetches
`ListAlarms` afresh and sends the named alarm back with only `enabled` changed
(`InvalidOperation` if no alarm has the id). No write touches the store: Sonos bumps
`AlarmListVersion`, whose counter trigger refetches a watched `alarms()`.

**Ownership**: created once per application. `Speaker` and `Group` handles clone the
`Arc<StateManager>` and the `SonosClient`, so they are cheap and independent of the system's
own lifetime for reads — but the event infrastructure lives and dies with the manager.

#### `Speaker` (`src/speaker.rs`)

```rust
#[derive(Clone)]
pub struct Speaker {
    pub id: SpeakerId,
    pub name: String,             // name at discovery (prefers room_name); never changes
    pub ip: IpAddr,
    pub model_name: String,

    // RenderingControl
    pub volume: VolumeHandle,
    pub mute: MuteHandle,
    pub bass: BassHandle,
    pub treble: TrebleHandle,
    pub loudness: LoudnessHandle,
    pub balance: BalanceHandle,               // LF/RF volumes; concrete fetch()/set()
    pub output_fixed: OutputFixedHandle,      // read-only: no set(); gates volume writes
    pub trueplay: TrueplayHandle,             // SonarEnabled; set() switches it
    pub trueplay_available: TrueplayAvailableHandle, // read-only: no set()

    // Home theater (RenderingControl GetEQ/SetEQ; evented, fetched with GetEQ, not polled)
    pub sub_enabled: SubEnabledHandle,        // SubEnabled
    pub sub_level: SubLevelHandle,            // SubGain, -15..=15
    pub surround_enabled: SurroundEnabledHandle,
    pub surround_level: SurroundLevelHandle,  // TV, -15..=15
    pub music_surround_level: MusicSurroundLevelHandle, // music, -15..=15
    pub surround_mode: SurroundModeHandle,    // Ambient / Full
    pub night_mode: NightModeHandle,
    pub speech_enhancement: SpeechEnhancementHandle, // DialogLevel, u8 0..=4
    pub speech_enhance_enabled: SpeechEnhanceEnabledHandle, // read-only: no set()
    pub audio_delay: AudioDelayHandle,        // 0..=5
    pub height_channel_level: HeightChannelLevelHandle, // -10..=10

    // AVTransport
    pub playback_state: PlaybackStateHandle,
    pub position: PositionHandle,
    pub current_track: CurrentTrackHandle,
    pub play_mode: PlayModeHandle,
    pub crossfade_mode: CrossfadeModeHandle,
    pub sleep_timer: SleepTimerHandle,        // fetched when its generation moves (§4.7)
    pub transport_actions: TransportActionsHandle, // coordinator's; replaces get_current_transport_actions()
    pub transport_status: TransportStatusHandle, // coordinator's OK / ERROR_OCCURRED (GetTransportInfo)
    pub valid_play_modes: ValidPlayModesHandle, // coordinator's; event-only, no fetch()
    pub media_source: MediaSourceHandle,      // coordinator's transport URI and source name
    pub next_track: NextTrackHandle,          // coordinator's "up next"; event-only, no fetch()
    pub queue_position: QueuePositionHandle,  // coordinator's track number and count; two-call fetch()
    pub queue: QueueHandle,                   // coordinator's queue (Q:0); paged Browse fetch()
    pub alarm_running: AlarmRunningHandle,    // coordinator's AlarmRunning; event-only, no fetch()
    pub snooze_running: SnoozeRunningHandle,  // coordinator's SnoozeRunning; event-only, no fetch()

    // ZoneGroupTopology
    pub group_membership: GroupMembershipHandle,
    pub battery: BatteryHandle,               // Roam/Move only; fetch() -> Result<Option<Battery>>
    pub room_name: RoomNameHandle,            // ZoneName; follows a rename, unlike `name`
    pub software_version: SoftwareVersionHandle, // e.g. "92.0-71170"; follows a firmware update
    pub bonded_set: BondedSetHandle,          // stereo pair / home theater and each member's channels

    // DeviceProperties
    pub status_light: StatusLightHandle,      // not evented: fetched after every DP event (§4.7)
    pub button_lock: ButtonLockHandle,        // not evented: fetched after every DP event (§4.7)
    pub mic_enabled: MicEnabledHandle,        // read-only, event-only; None without a microphone

    // HTControl: Some only on a soundbar or the Amp (serves_ht_control)
    pub optical_connected: Option<OpticalConnectedHandle>, // TOSLinkConnected; event-only
    pub ir_repeater: Option<IrRepeaterHandle>,              // IRRepeaterState
    pub led_feedback: Option<LedFeedbackHandle>,            // LEDFeedbackState; not evented: fetched on watch (§4.7)

    // AudioIn: Some only on a speaker with a line-in (serves_audio_in)
    pub line_in_connected: Option<LineInConnectedHandle>, // LineInConnected; event-only
    pub line_in_level: Option<LineInLevelHandle>,         // Left/RightLineInLevel; settable (1-10)

    context: Arc<SpeakerContext>,
}
```

**Purpose**: one speaker, with 48 property handles and the full command surface. 43 are
always present; the five HTControl and AudioIn handles are `Option`s, `Some` only on a model
that serves the service (`serves_ht_control`, `serves_audio_in` in `src/speaker.rs`), so no
speaker is subscribed to a service it refuses. The home-theater settings are present on every
speaker: a soundbar reports them even with no sub or surrounds bonded, so a caller checks
`satellites()` before offering one.

**Invariants**:
- Every handle shares the one `Arc<SpeakerContext>`, so they cannot disagree about identity,
  address, state manager or client
- `ip` is refreshed from the store during construction and after a topology update

**Ownership**: `Clone`. Cloning clones four `Arc`s and a `SonosClient` (itself an `Arc` clone).

#### `Group` (`src/group.rs`)

```rust
#[derive(Clone)]
pub struct Group {
    pub id: GroupId,

    pub volume: GroupVolumeHandle,
    pub mute: GroupMuteHandle,
    pub volume_changeable: GroupVolumeChangeableHandle,
    pub name: GroupNameHandle,                // "Bedroom + 3"; from ZoneGroupTopology

    fallback_member_ids: Vec<SpeakerId>,      // members when made; read member_ids()
    context: Arc<GroupContext>,
    state_manager: Arc<StateManager>,
    api_client: SonosClient,
}
```

**Purpose**: a zone group. Every command it issues targets the group's coordinator, because the
coordinator is the only member with authority over group-wide state. `coordinator_id()`,
`coordinator()`, `is_coordinator()`, `add_speaker()`, `remove_speaker()`, `dissolve()` and every
GroupRenderingControl action resolve the coordinator through
`GroupContext::current_coordinator()`: the one the store names for `id` now, falling back to
the coordinator the handle was made with (held only in `GroupContext`) when the store does not
know the group. Sonos keeps a group's id when coordination moves to another member, so a
snapshot could name a former coordinator. There is no stored coordinator IP to go stale. Membership is read the same way: `member_ids()` returns
`StateStore::groups[id].member_ids` now, falling back to the members the handle was made with
when the store does not know the group, leaving out a stereo pair's hidden second speaker
either way (§3.1). `members()`, `member_count()`, `is_standalone()`, `speaker()` and `dissolve()` go through it, so `dissolve()` also removes a speaker that joined
after the handle was made. Before this, `member_ids` and `coordinator_id` were public fields
holding those snapshots.

`Group::from_info` (`src/group.rs`) is `pub(crate)`: a `Group` is always derived from the
topology the `StateManager` holds, never constructed by a caller from parts that might not
correspond to a real group.

Note the deliberate type asymmetry with `Speaker`: `Group::set_volume` takes `u16` and
`set_relative_volume` takes `i16`, matching the GroupRenderingControl UPnP arguments, where the
per-speaker equivalents take `u8`/`i8`.

#### `PropertyHandle<P>` (`src/property/handles.rs`)

```rust
#[derive(Clone)]
pub struct PropertyHandle<P: SonosProperty> {
    context: Arc<SpeakerContext>,
    _phantom: PhantomData<P>,
}
```

**Purpose**: the get/fetch/watch triad for one property on one speaker. The 48 `Speaker`
property fields are type aliases over it (`src/property/handles.rs`), so there is exactly one
implementation of each verb regardless of property.

| Method | Cost |
|--------|------|
| `get(&self) -> Option<P>` | One read lock on the state store, one clone |
| `watch(&self) -> Result<WatchHandle<P>, SdkError>` | Lazy event init on first call; then a ref-count increment. No speaker I/O on the caller's thread (a property kept current by refetching, §4.7, queues one background fetch), and no value until the first update lands |
| `is_watched(&self) -> bool` | One read lock |
| `speaker_id()` / `speaker_ip()` | Field reads |
| `watch_or_fetch(&self) -> Result<WatchHandle<P>, SdkError>` | `watch()` plus, if the store is empty, one `fetch()` — requires `P: Fetchable` |
| `fetch(&self) -> Result<P, SdkError>` | One SOAP round trip — requires `P: Fetchable` |

`GroupMembership`, `Battery`, `RoomName`, `SoftwareVersion` and `BondedSet` get a concrete
`fetch()` rather than a generic one, because Rust forbids two generic impl blocks defining the
same method and those properties are `FetchableWithContext` rather than `Fetchable`. All five read
`GetZoneGroupState` and pick this speaker out of it. `Battery::fetch()` returns `Result<Option<Battery>, SdkError>`: `Ok(None)`
is a speaker with no battery.

`GroupName` is the group counterpart: `GroupPropertyHandle<GroupName>` has a concrete
`fetch()` that reads `GetZoneGroupState` from the current coordinator and builds the name of
the group whose id is the handle's (`GroupName::from_zone_group`: the coordinator's `ZoneName`,
plus `+ N` for the other members not marked `Invisible`). It returns `SdkError::FetchFailed`
when the topology no longer lists the group. It is not `GroupFetchable`, so it has no
`watch_or_fetch()`; the startup topology read seeds it instead.

`Balance` gets a concrete `fetch()` and `set()` too: it spans two SOAP calls, `GetVolume` or
`SetVolume` on the `LF` and `RF` channels, which neither `Fetchable` nor `Settable` can
express. `set()` writes the channel with the higher target first, so moving from one side
to the other never passes through `0`/`0` (a silent speaker), even if the second call fails. It is not in the refresh table, so it has no `watch_or_fetch()`;
the first RenderingControl NOTIFY after `watch()` carries it.

`QueuePosition` gets a concrete `fetch()` for the same reason: the track number is
`GetPositionInfo`'s `Track` and the count `GetMediaInfo`'s `NrTracks`. The number is read
as a NOTIFY gives it (`current_track_number`): Spotify Connect answers `Track` `0` for its one
track, where the NOTIFY says `1`. `CurrentTrack`'s fetch likewise takes its URI from the
metadata's `<res>` (`current_track_uri`), since `TrackURI` names the Spotify Connect source
rather than the track. Both calls go to the
group coordinator, like a `Fetchable` AVTransport fetch. It has no `watch_or_fetch()`; it is in
the refresh table, so a regrouped speaker fetches it again, and every AVTransport NOTIFY
carries it.

`Queue` gets a concrete `fetch()` as `Favorites` does: `content_directory::browse_children`
pages `Browse` of `Q:0` 100 tracks at a time (live: 229 tracks took three requests, about
0.75 s), on the group coordinator, since a member's own `Q:0` is not the group's. It is in
both refresh tables: a new watch reads it, a regrouped speaker reads it again, and a moved
Queue `UpdateID` on the coordinator reads it again. It has no `watch_or_fetch()` and no
`set()`. The AVTransport queue methods on `Speaker` edit the queue of the speaker they are
called on, so they edit the group's queue only on the coordinator.

`GroupVolumeChangeable`, `ValidPlayModes`, `NextTrack`, `AlarmRunning`, `SnoozeRunning` and `MicEnabled` have no `fetch()` at all
(explained at `src/property/handles.rs`): no action returns them, so the value only ever arrives
on an event. `MicEnabled` has no `set()` either: no action sets it, and most models switch the
microphone with a physical button. A speaker without a microphone never sends it, so `get()`
stays `None` there rather than reading `false`. `OpticalConnected` (HTControl
`TOSLinkConnected`) has no `fetch()` for the same reason.

`alarm_running` and `snooze_running` are two handles rather than one alarm value because
they are two LastChange variables, and a later NOTIFY carries only the one that changed. Every
AVTransport NOTIFY carries both, so `watch()` fills them from the first one. No action returns
them: `GetRunningAlarmProperties` fails with UPnP error 800 when no alarm is running, so the
SDK does not read a fault as `false`. `Speaker::get_running_alarm_properties()` stays for the
alarm's id, group and start time, which no event carries. Both were seen live only as `false`:
the household has no alarm, and the SDK's tests do not create one.

The HTControl handles, `optical_connected`, `ir_repeater` and `led_feedback`, are `Option`s. Only
home-theater speakers serve HTControl: any other answers its SUBSCRIBE with 503 and its
actions with HTTP 500, and the event layer would retry that subscription and poll forever.
`Speaker::new` therefore creates them only when `serves_ht_control(model_name)` says the model
is a soundbar (Playbar, Playbase, Beam, Arc, Ray) or the Amp. An unknown model gets `None`:
a missing handle costs less than a subscription the speaker refuses.

The AudioIn handles, `line_in_connected` and `line_in_level`, are `Option`s for the same
reason. `serves_audio_in(model_name)` gives them to the Connect, Connect:Amp, Amp, Port,
Play:5, Five and Era 100/300, the models with a line-in jack (or, on the Era, a line-in
adapter). `LineInConnected` has no `fetch()`: no action returns it. `LineInLevel` is
`Settable` through `SetLineInLevel`, which refuses a level outside 1 to 10 before sending.

`Speaker::set_play_mode` checks `valid_play_modes` first, but only when the value can be
trusted: it is watched and `StateManager::is_notified(coordinator_ip, AVTransport)` says the
coordinator's AVTransport subscription is live and its latest update came by NOTIFY. A poll does
not carry `CurrentValidPlayModes`, a value from an earlier subscription stays in the store until
the next first NOTIFY, and after a regroup a member reads a new coordinator's copy its own
subscription does not refresh; in each case the value may be stale, and since the check fails
closed it would refuse a mode the source now allows. A mode a trusted value leaves out fails with
`SdkError::InvalidOperation` and nothing is sent; otherwise the mode is sent as before. This turns the Spotify Connect case (empty list; the speaker accepts `SetPlayMode` and
changes nothing) into an error. `set_crossfade_mode` has no such check: there the speaker
itself answers UPnP error 712.

The Master volume writes (`Speaker::set_volume`, `set_relative_volume` and `volume.set()`)
check `output_fixed` the same way, through `SpeakerContext::check_volume_writable`. A speaker
whose line-out is fixed ignores volume changes, so while `output_fixed` is watched,
this speaker's RenderingControl subscription is notified (`is_notified`: every NOTIFY carries
`OutputFixed`) and the value is `true`, the write fails with `SdkError::InvalidOperation` and
nothing is sent. A poll does not always carry `OutputFixed` (`GetOutputFixed` is an optional
poll call, and the Basement One satellites refuse it with UPnP 803), so while the subscription
polls, the stored value may be left from an earlier subscription and is not trusted.
Unwatched, polling, or before the subscription's first NOTIFY, the volume is sent as before. `balance.set()` writes the `LF`/`RF`
channel volumes and is not checked; `Group` volume writes are not checked either. No speaker
in the test household supports fixed output (`GetSupportsOutputFixed` is 0 everywhere), so this
is verified by unit tests only.

**`SpeakerContext`** holds `speaker_id`, `speaker_ip`, `state_manager` and `api_client`;
`SpeakerContext::new` returns `Arc<Self>` directly, because nothing ever wants an
unshared one. `GroupContext` is its group equivalent, additionally carrying
`group_id` and `coordinator_id`.

#### `WatchHandle<P>` (`src/property/handles.rs`)

```rust
#[must_use = "dropping the handle starts the grace period — hold it to keep the subscription alive"]
pub struct WatchHandle<P> {
    read: Box<dyn Fn() -> Option<P> + Send + Sync>,
    mode: Box<dyn Fn() -> WatchMode + Send + Sync>,
    _cleanup: WatchCleanup,
}
```

**Purpose**: an RAII lease on a subscription that is also a **live view** of the property.

| Method | Behaviour |
|--------|-----------|
| `mode()` | How updates are being delivered **now** — a live read, like `value()` |
| `value()` | Reads the store **on every call** and returns `Option<P>` by value |
| `has_value()` | The same read, discarding the value |
| `has_realtime_events()` | `mode() == WatchMode::Events` |

The type parameter is unbounded — a `WatchHandle<P>` carries a closure, not a property
constraint — and the type is not `Clone`, because each handle is exactly one hold.

**Invariants**:
- While the handle lives, `value()` reports the property's current value, including after a
  regrouping the handle knew nothing about
- Dropping the handle releases exactly one hold. The property stops emitting at once unless
  another handle watches it, even if other properties keep the subscription open; the
  subscription survives if any other holder remains, and otherwise enters a 50 ms grace period

#### `WatchMode` (`src/property/handles.rs`)

```rust
pub enum WatchMode {
    Events,     // real-time UPnP
    Polling,    // polling fallback in force, or the subscription could not be requested
    CacheOnly,  // no event manager; the watched-set entry is held, nothing subscribes
}
```

`mode()` is read live. A handle that resolved to `Events` builds its reader with
`mode_reader` (`src/property/handles.rs`), which asks
`StateManager::is_polling(ip, service)` about the subscription the handle holds — the
coordinator's for a `PerCoordinator` property. `sonos-events` switches a subscription to
polling when its NOTIFYs cannot arrive (no first NOTIFY within 15 s of the SUBSCRIBE, a
failed SUBSCRIBE, which is retried meanwhile, or a device that already missed a first NOTIFY)
and back when one arrives on its live subscription, and tells nobody; but every `EnrichedEvent` carries its `EventSource`, and the state worker
records the source of each subscription's latest update ([sonos-state.md](sonos-state.md)).
So the handle reports `Polling` from the first polled update and `Events` again from the next
NOTIFY. A handle that resolved to `Polling` (the event worker is gone) or `CacheOnly` holds no
subscription and is fixed.

Why "latest update's source" rather than asking the stream: the stream's polling flag lives on
its tokio runtime behind the event manager's command channel, which has no reply path. The
event source already crosses every layer, so reading it costs one set and no new plumbing. The
price is lag: the switch shows with the first polled update, not the instant polling starts
(at most one poll interval, 5 s by default).
`CacheOnly` is what an offline-constructed system produces, and what any system produces before
an `EventInitFn` has been installed. The cleanup for it is a `CacheOnlyGuard`
(`src/property/handles.rs`), which releases one reference-counted hold on
`(speaker_id, property_key)` — not the whole entry, so sibling watchers survive.

#### `SdkError` (`src/error.rs`)

```rust
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum SdkError {
    #[error("state management error: {0}")]
    StateError(#[from] sonos_state::StateError),

    #[error("api error: {0}")]
    ApiError(#[from] sonos_api::ApiError),

    #[error("speaker not found: {0}")]
    SpeakerNotFound(String),

    #[error("invalid ip address")]
    InvalidIpAddress,

    #[error("property fetch failed: {0}")]
    FetchFailed(String),

    #[error("validation failed: {0}")]
    ValidationFailed(#[from] sonos_api::operation::ValidationError),

    #[error("invalid operation: {0}")]
    InvalidOperation(String),

    #[error("discovery failed: {0}")]
    DiscoveryFailed(String),
}
```

Eight variants, and the enum **is** `#[non_exhaustive]` (`src/error.rs`). A downstream
`match` must carry a wildcard arm; in exchange, adding a variant is not a breaking change.

`SdkError::is_network_error()` reports an unreachable speaker. It exists because
`sonos-api` is not re-exported, so without it a consumer matching `ApiError(NetworkError(..))`
either adds a `sonos-api` dependency or matches on the display text. `StateError` never wraps
an `ApiError`: its only variant is `InvalidIpAddress`.

---

## 3. Code Flow

### 3.1 Primary Flow: System Initialisation

```
SonosSystem::new()                                    src/system.rs
        |
        +-- cache::load() / cache::is_stale()         src/cache.rs
        |     hit  -> use the cached device list and topology_ip
        |     miss -> sonos_discovery::get_with_timeout(3s), then cache::save()
        v
construct(devices, Discovery::Sdk, seed = set topology_ip)   src/system.rs
        |
        +-- assemble(devices, discovery)              src/system.rs       [no I/O]
        |     StateManager::new() + add_devices()
        |     build the EventInitFn, capturing a Weak<StateManager>
        |     SonosClient::new()  (clone of the SOAP singleton)
        |     refresh::install()  (hook only; thread starts on first use)
        |     build_speakers(devices, {} )            src/system.rs
        |
        +-- seed(&system)                             (new(): the remembered
        |                                              topology IP; tests: topology)
        |
        +-- ensure_topology()                         src/system.rs
        |     SOAP-polls zone_group_topology::state::poll, 3 speakers at a
        |     time, last-answering IP first, until one answers; applies IP
        |     updates, then initialize(topology); saves a new answering IP
        |     (after a failure, skipped for 15 s: topology_failed_at)
        |
        +-- rebuild_speakers_excluding_satellites()   src/system.rs
        |     rebuilds the name map now that satellite IDs are known
        |
        +-- refresh each Speaker.ip from the store    src/system.rs
```

**Step-by-step**:

1. **Cache or discover** (`src/system.rs`): `new()` prefers a non-stale cached device list
   (24-hour TTL, §4.6) and otherwise runs a 3-second SSDP sweep, saving the result.
   `from_ips(ips)` replaces this step for an application that finds speakers its own way. It
   reads each IPv4 address's device description (`sonos_discovery::get_from_ips`, up to 16 at
   once, 3 s each), asks those speakers for topology (`race_topology`, as step 3 does), and
   looks up every member the topology lists that `ips` left out, so one reachable IP finds the
   household. Step 3 then reuses that topology instead of fetching it again (or records the
   failure, so it is not retried at once). It returns `DiscoveryFailed` when no speaker is
   found, or when only satellites and hidden stereo-pair speakers are, checked on the speaker
   map after construction. The system's `Discovery`
   mode is `Caller`, which differs from `new()`'s `Sdk` in two ways: a lookup miss never
   reruns SSDP, which would replace the caller's speakers with whatever SSDP reaches, and the
   disk cache is never read or written, since it records what `new()` found. The test
   constructors use `Offline`, which also skips the topology fetch.

   Every speaker read from the network here, by SSDP in `new()` or by description fetch in
   `from_ips()`, is passed to `SonosClient::mark_reachable` (`mark_reachable` in
   `src/system.rs`), as is every speaker a rediscovery finds (`try_rediscover`). Discovery uses
   its own HTTP client, so without this a speaker whose connect timed out within the last 30 s
   (a Roam waking, a speaker that rebooted) stayed in sonos-api's unreachable memo after it
   answered, and the topology fetch that follows failed at once: `from_ips()` then built a
   system with no groups (`test_from_ips_reaches_a_speaker_the_memo_was_skipping`). Speakers
   read from the disk cache are not marked, since the cache proves nothing about now.

2. **Assemble** (`src/system.rs`): the in-memory half, which performs no network I/O. It
   creates the `StateManager`, registers every device with it, installs the lazy `EventInitFn`
   and the refresh hook (§4.7), clones the SOAP client and builds a provisional speaker
   map.

3. **Topology** (`src/system.rs`): `ensure_topology()` polls `ZoneGroupTopology` state from
   the known speaker IPs until one answers, applies the IP updates it reports, and calls
   `StateManager::initialize(topology)`. It also stores each member's `RoomName`,
   `SoftwareVersion` and `BondedSet`, and each group's `GroupName`, stamped as a fetch, so
   `speaker(name)` and `group(name)` follow a rename from the first lookup even when the
   discovery cache is stale, and `software_version.get()`, `bonded_set.get()` and
   `group.name.get()` have a value with no watch. Doing this *before* any subscription exists means group
   structure is already known when the first AVTransport event arrives, so coordinator
   suppression and member propagation work from event one.

   Every group lookup (`groups()`, `group()`, `group_by_id()`, `group_for_speaker()`) calls
   `ensure_topology()` again while no groups are known. When no speaker answers, it stamps
   `topology_failed_at`, and for the next `TOPOLOGY_RETRY_BACKOFF` (15 s) those calls return
   without polling. Without the stamp, a caller off the home network paid the connect timeout
   per cached IP on every lookup, and the TUI looks groups up on every frame and key press.
   15 s is long enough that a render loop does not re-poll, and short enough that a long-lived
   process picks the network back up within one pause. The stamp is never cleared, because
   nothing needs it cleared: the next poll only runs once it has expired, and once any topology
   is known, from a poll or a ZoneGroupTopology event (an event with no groups is ignored, so
   the groups never empty again), `ensure_topology()` returns before reading it. Tests count,
   delay and fail polls through `ensure_topology_with(probe)`, which takes the per-speaker fetch
   as a closure and writes no cache.

   **Which speakers it asks, and in what order.** `topology_candidates()` orders the IPs: first
   the one that last answered (`topology_ip`, persisted in the discovery cache, §4.6), then the
   rest by address, so the order is the same every run. `race_topology()` then
   asks `TOPOLOGY_RACE_WIDTH` (3) candidates at a time, each on its own thread, and takes the
   first answer; the next 3 are asked only once all of a round have failed. The probes run on
   detached threads, not `std::thread::scope`, because a scope waits for its slowest thread,
   which is exactly the hanging probe the race exists to skip. A losing probe ends within the
   SOAP client's timeouts and its answer is dropped. Every speaker returns the same topology, so
   the extra requests are harmless. When the IP that answered differs from
   `topology_ip`, `ensure_topology()` stores it and calls `cache::save_topology_ip()`; a run
   whose remembered IP answered writes nothing.

4. **Re-key** (`src/system.rs`): the speaker map is rebuilt, this time excluding the devices
   `hidden_speaker_ids()` names: satellites, and each group member topology marks
   `Invisible="1"` (the second speaker of a stereo pair).

5. **Refresh addresses** (`src/system.rs`): each `Speaker.ip` is re-read from the store,
   because topology may have reported a newer address than discovery did.

`assemble()` and `construct()` are shared by the production constructor and every offline test
constructor, so the Arc wiring and the *order* of the three topology-dependent steps each have
exactly one definition. That order is load-bearing — see below.

**Why satellite exclusion must precede name-keying.** `speakers` is keyed on `display_name()`
(`src/system.rs`), which prefers `room_name`. Every device in a bonded home theater — a
Playbar plus its surrounds and sub — reports the *same* `room_name`, so all of them hash to one
key and only one survives insertion. Satellites (`Invisible="1"`) are therefore skipped **inside**
`build_speakers()` (`src/system.rs`), before insertion, rather than filtered out of a
finished map.

Filtering afterwards can only inspect whichever device won the collision. If the winner is a
surround, removing it deletes the entire room from `speakers()` — while `groups()`, which reads
topology rather than the name map, still shows that room with a live volume. Skipping first
guarantees the visible coordinator, the one that accepts transport and volume commands, is the
only candidate for the key.

Satellite identity comes from topology and the key comes from the device list, so the map can
only be built correctly once both are known. That point is after `ensure_topology()`, which is
why `construct()` *rebuilds* the map there instead of mutating the provisional one.
`try_rediscover()` (`src/system.rs`) re-applies the same exclusion, since it replaces the
map wholesale.

**A stereo pair is one speaker.** Its second speaker is not a `<Satellite>` but a full
`ZoneGroupMember` marked `Invisible="1"`, with the same `ZoneName` as the first. Sonos shows
the pair as one room and plays it through the visible speaker, so the SDK hides the invisible
one the same way: no `Speaker` handle (so no `"Den (RINCON_…)"` duplicate), and
`Group::member_ids()` leaves it out, so `members()`, `member_count()` and
`is_standalone()` count the pair once, as `GroupName` already does. Commands for the pair go to
the visible speaker's handle; its `bonded_set` lists both speakers and their channels. There is
no stereo pair in the test household, so this follows the Sonos app and a `GetZoneGroupState`
fixture (`test_stereo_pair_is_one_speaker`, `test_stereo_pair_is_one_group_member`).

**Two genuinely visible speakers sharing a room name** are disambiguated rather than dropped:
the first keeps the plain room name and later ones are suffixed with their speaker ID
(`"Basement (RINCON_…)"`). Sonos prevents duplicate room names in its own app, so this state
implies something unusual — a rename observed mid-discovery, a stale cache entry for a replaced
unit — but silently discarding a controllable speaker is the worse outcome in every such case.
`speakers()` and `speaker_by_id()` consequently see the true device count.

**Why the init closure captures a `Weak<StateManager>`** (`src/system.rs`): the
`EventInitFn` built in `assemble()` needs the `StateManager` in order to call
`start_events()` on it — but the closure is then *stored on that same manager*, via
`set_event_init()`, which parks it in a `OnceLock`. A strong `Arc<StateManager>` capture would
close a reference cycle:

```
StateManager --OnceLock<EventInitFn>--> closure --Arc--> StateManager
```

Neither end could reach zero, so dropping a `SonosSystem` would free nothing — not the manager,
not its store, not the event-worker thread, and once anything called `watch()`, not the
`SonosEventManager` with its tokio runtime or the callback server's socket. A long-running
process that rebuilt its system on reconnect or config reload would accumulate all of it.

`Arc::downgrade` breaks the cycle at the only edge that can be weak without changing behaviour.
The closure `upgrade()`s on entry; while the system is alive that always succeeds, and the sole
way it can fail is a `watch()` racing teardown, where declining to build a runtime and bind a
socket for a dying system is exactly right. That failure logs at `debug` and returns `Ok(())`,
because a torn-down system is not a caller error.

The one-shot guard inside the closure is a plain `Arc<Mutex<bool>>`. Its only job is to keep two
concurrent first-`watch()` calls from each constructing an event manager; it deliberately does
not store the manager, because a second owner is what would recreate the cycle.

### 3.2 Secondary Flow: Property Fetch

```
speaker.volume.fetch()                     src/property/handles.rs
        |
        +-- P::build_operation()           the Fetchable impl, e.g.
        |
        +-- resolve target                 src/property/handles.rs
        |     PerCoordinator -> state_manager.resolve_subscription_target()
        |     PerSpeaker     -> own id, current IP from the store
        |
        +-- observed_at = Instant::now()          BEFORE the request
        |
        +-- api_client.execute_enhanced()         one blocking SOAP round trip
        |
        +-- P::from_response(response)
        |
        +-- state_manager.set_property_stamped(target_id, value,
        |       WriteStamp::observed_at(ChangeSource::Fetch, observed_at))
        |
        +-- Ok(value)                             returned regardless of the cache verdict
```

**Ordering, not just synchronisation.** A `fetch()` is a *read at request time* that lands at
*response time*. If a UPnP event arrives in that window carrying a newer value, the fetch
response must not overwrite it — otherwise a speaker visibly snaps back to its previous value a
moment after changing. Stamping before the request and letting
`sonos-state` compare observation instants is what prevents that; the store returns
`WriteOutcome::Stale` and declines the write. See
[sonos-state.md](sonos-state.md) §4.1a.

The caller still receives the value it fetched. It asked the device a question and got an
answer; only the shared cache declines to regress.

**Target resolution** is the same rule the read path uses. For a `PerCoordinator` service the
write is routed to the coordinator, so it lands in the bag `get()` reads from. For a
`PerSpeaker` service the current IP is re-read from the store first, so a fetch issued after a
DHCP move still reaches the device.

### 3.3 Secondary Flow: Property Watch

```
speaker.volume.watch()                     src/property/handles.rs
        |
        +-- lazy event init
        |     no event manager yet? call the stored EventInitFn once
        |
        +-- event manager present?
        |     yes, PerSpeaker     -> SonosEventManager::acquire_watch(..) -> WatchGuard
        |            (increments the (ip, service) ref count; 0 -> 1 subscribes)
        |     yes, PerCoordinator -> StateManager::acquire_coordinator_watch(..)
        |            -> CoordinatorWatch: a WatchGuard on the speaker's coordinator
        |               now, moved to the new coordinator after each topology
        |               change (new lease taken before the old one is released)
        |     yes, group handle   -> StateManager::acquire_group_watch(..)
        |            -> CoordinatorWatch on the group id's coordinator, moved
        |               when the topology names another coordinator for it
        |     no  -> StateManager::register_watch(..) -> CacheOnlyGuard
        |
        +-- build the read closure, capturing Arc<SpeakerContext>
        |     it calls the same get_property() that `get()` calls
        |
        +-- WatchHandle { read, mode: mode_reader(..), _cleanup }
        |
        +-- drop -> the WatchGuard it holds now drops its sublease Lease
              at zero leases, a 50 ms grace period starts
```

**The handle is a live view, not a snapshot.** `value()` invokes the stored closure, which reads
the store through the same accessor `get()` uses — `get_property` for `PropertyHandle`,
`get_group_property` for `GroupPropertyHandle`. That is what keeps the read correct rather than
merely fresh:

- It inherits **coordinator resolution** ([sonos-state.md](sonos-state.md) §4.3), so a
  `PerCoordinator` property read through a member's handle still resolves to the coordinator,
  including after a regrouping the handle knew nothing about.
- It inherits the **write-ordering guard** ([sonos-state.md](sonos-state.md) §4.1a). The store
  only ever holds the newest-*observed* value, so re-reading cannot resurrect staleness. A read
  has no stamp of its own; it observes whatever survived the ordering.
- It can legitimately return `None` where a cached copy would have returned `Some`: if the
  resolved location no longer holds a value — a dissolved group, a speaker that left the
  topology — the honest answer is "unknown".

**Why a boxed closure rather than a stored context.** The two `watch()` sites read different
stores with different keys (`PropertyHandle` by speaker, `GroupPropertyHandle` by group). An
enum or a second type parameter would put that difference in the public type; the closure keeps
`WatchHandle<P>` single-shaped and makes it impossible for the two sites to drift into different
notions of "current".

**Why `Option<P>` by value.** The store sits behind a `parking_lot::RwLock` shared with the event
worker. Returning `Option<&P>` would either pin that lock for the handle's lifetime or alias a
value the worker is free to replace. Properties are small and `Clone` by trait bound. This also
rules out `Deref<Target = Option<P>>`, which must return a reference and therefore requires a
stored value — i.e. a snapshot.

**`watch()` returns before any value is known.** It does no speaker I/O —
`acquire_watch` only enqueues a SUBSCRIBE for the event worker — so unless the store already
holds a value, `value()` and `get()` are `None` until the subscription's initial NOTIFY lands
(~100 ms on a LAN) or, under the fallback, the first poll. Fetching inside `watch()` was
rejected: it would turn a non-blocking call into a SOAP round trip per watch (up to the SOAP
timeout against an unreachable speaker), stall immediate-mode UIs that acquire handles while
rendering, and could not apply to properties without a `fetch()` (`GroupVolumeChangeable`).
Callers that need a value on return opt in with `watch_or_fetch()`.

`watch_or_fetch()` (`src/property/handles.rs`) is the composition: acquire the handle, and
if the store has no value yet, call `fetch()` and discard the result. Discarding is correct
because the fetch writes into the store the handle reads from, and a stale-rejected fetch is
handled for free — rejection means an event already delivered something newer, which is what
`value()` will then return.

### 3.4 Secondary Flow: Control Commands

Every command on `Speaker` and `Group` follows one shape:

```
speaker.set_volume(42)                          src/speaker.rs
        |
        +-- build the operation                 rendering_control::set_volume("Master", 42)
        |
        +-- Speaker::exec(operation)            src/speaker.rs
        |     operation.map_err(SdkError::ValidationFailed)?
        |     api_client.execute_enhanced(&self.context.speaker_ip.to_string(), op)
        |
        +-- on success, write the cache optimistically
              state_manager.set_property(&id, Volume(42))    src/speaker.rs
```

The optimistic write is what makes `speaker.set_volume(42)` immediately visible to
`speaker.volume.get()` without waiting for the device's own event. It is stamped
`ChangeSource::LocalAction` at write time, which is honest — the device just acknowledged the
action — and it resolves to the coordinator for `PerCoordinator` properties, so it lands where
the matching read looks.

The commands that write the cache are `play`/`pause`/`stop`,
`set_volume`, `set_relative_volume` (which writes the device's
*returned* volume rather than the requested delta), `set_mute`, `set_bass`,
`set_treble`, `set_loudness`, `set_balance`, and the group equivalents
`Group::set_volume` (`src/group.rs`), `set_relative_volume` and `set_mute`.

`set_volume`, `set_mute`, `set_bass`, `set_treble`, `set_loudness` and the group
`set_volume`/`set_mute` are thin wrappers over the generic handle write,
`PropertyHandle::<P: Settable>::set()` / `GroupPropertyHandle::<P: GroupSettable>::set()`
(`src/property/handles.rs`). `Settable` is the write-side twin of `Fetchable`: it names the
UPnP set operation and builds it from the value (`build_set_operation(&self)`), and `set()`
executes it and writes the cache. Keeping the operation on a trait and the
execute-then-cache sequence in one generic method means a new writable property needs only an
impl, and the bespoke methods cannot drift from `set()` because they are `set()`.

Commands with no corresponding cached property — `next`, `previous`, `seek`, the queue
operations, the alarm operations — write nothing and rely on the resulting device event.

`Group::exec` (`src/group.rs`) is the group counterpart and always targets the group's current
coordinator (`GroupContext::current_coordinator()`).

### 3.5 Error Flow

```
sonos_state::StateError            --> SdkError::StateError        (#[from])
sonos_api::ApiError                --> SdkError::ApiError          (#[from])
sonos_api::operation::ValidationError --> SdkError::ValidationFailed (#[from])
name lookup miss after rediscovery --> None from speaker(); SpeakerNotFound where a name is required
unparseable device IP             --> SdkError::InvalidIpAddress
coordinator self-add / self-remove --> SdkError::InvalidOperation
SSDP failure with no cache        --> SdkError::DiscoveryFailed
poisoned RwLock on `speakers`     --> treated as empty: the lookup returns None, the write is skipped
```

**Error handling philosophy**: upstream errors are wrapped with `#[from]` so `?` works and the
source chain is preserved. Errors the SDK originates carry a `String` because the interesting
detail is the message, not a further match. Lookups that can legitimately find nothing —
`speaker()`, `group()`, `coordinator()` — return `Option` rather than an error.

`Group::dissolve()` (`src/group.rs`) is the exception to "return `Result`": it returns a
`GroupChangeResult` (`src/group.rs`) carrying `succeeded` and `failed` vectors, because a
partial dissolve is a real and useful outcome that a single `Result` cannot express.

---

## 4. Features

### 4.1 Feature: DOM-like property access

#### What

Properties are fields on `Speaker` and `Group`, each carrying `get()`, `fetch()` and `watch()`.

#### Why

Grouping the three reads on one handle means they cannot drift apart, and makes the API
navigable by autocomplete rather than by documentation. It also gives each property one place to
express its own constraints: `GroupVolumeChangeable` simply has no `fetch()`, because no UPnP
operation returns it.

#### How

```rust
use sonos_sdk::prelude::*;

let system = SonosSystem::new()?;
let speaker = system.speaker("Living Room").unwrap();

// Cached read — no network
let volume = speaker.volume.get();

// Fresh read — one SOAP round trip, updates the shared cache
let fresh = speaker.volume.fetch()?;

// Reactive — hold the handle for as long as you want updates
let watch = speaker.volume.watch()?;
for _event in system.iter() {
    println!("volume now {:?}", watch.value());
}

// Commands live on the speaker itself
speaker.play()?;
speaker.set_volume(35)?;

// Fluent navigation
let group = speaker.group().unwrap();
let kitchen = group.speaker("Kitchen");
```

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Property as a struct field | `speaker.get_property::<Volume>()` | Discoverability, and a natural home for per-property differences in capability |
| Separate `get`/`fetch`/`watch` | One method with a freshness enum | Three different return types (`Option<P>`, `Result<P>`, `Result<WatchHandle<P>>`) and three different cost profiles; an enum would have to erase all of that |
| Hand-written type aliases over `PropertyHandle<P>` | A declarative macro generating a struct per property | The generic handle already carries every behaviour; a per-property struct would only restate it. Adding a property is one `Fetchable` impl plus one alias |
| Commands as methods, reads as handles | Commands on the handle too (`volume.set(35)`) | A command is an operation on the *speaker*, and several commands touch no property at all. Keeping the handle read-shaped keeps it honest |

### 4.2 Feature: Automatic, ordered state synchronisation

#### What

A successful `fetch()` or command writes its value into the shared `StateManager`, stamped with
when the value was *observed*, so the cache reflects it immediately without waiting for a device
event — and without ever overwriting something newer.

#### Why

Without the write, `get()` would disagree with the value `fetch()` just returned, and
`speaker.play()` would leave `playback_state.get()` reporting the old state until an event
arrived. Without the *ordering*, a slow fetch would clobber an event that overtook it, which is
visible as a value snapping back moments after changing.

#### How

```rust
// src/property/handles.rs (abridged)
pub fn fetch(&self) -> Result<P, SdkError> {
    let observed_at = Instant::now();   // BEFORE the request

    let response = self.context.api_client
        .execute_enhanced(&target_ip.to_string(), P::build_operation()?)?;
    let value = P::from_response(response);

    self.context.state_manager.set_property_stamped(
        &target_id,
        value.clone(),
        WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
    );

    Ok(value)
}
```

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Automatic cache update | Leave it to the caller | Every caller wants it, and the one that forgets produces a cache that silently disagrees with itself |
| Stamp before the request | Stamp when the response lands | Stamping on arrival makes every slow read look freshest, which is precisely the clobbering failure |
| Return the fetched value even when the cache rejects it | Return an error, or return the cached value | The caller asked the device a question and got an answer; substituting a different value would be worse. The cache-level decision is a separate concern |
| Optimistic write after a command | Wait for the device event | The device has already acknowledged the action; waiting makes every UI feel laggy for no added correctness |

### 4.3 Feature: `WatchHandle` is a live view

#### What

`WatchHandle::value()` reads the state store on every call and returns `Option<P>` by value. A
handle acquired once and held reports the property's *current* value for as long as it lives.
`has_value()` is the same read.

#### Why

A `WatchHandle` is an RAII lease on a subscription, and reading through a live lease should give
a live answer. A handle that cached its value at construction would report the store's contents
at the instant `watch()` returned, forever — so a handle held across a render loop would show one
value permanently, and a handle acquired before the first event would stay permanently empty.
The only workaround would be to re-`watch()` every frame, which is exactly the overlapping-hold
churn the grace period and the reference-counted watched set exist to absorb. Making the read
live removes the need for the pattern rather than merely making it survivable.

#### How

```rust
// src/property/handles.rs
pub struct WatchHandle<P> {
    read: Box<dyn Fn() -> Option<P> + Send + Sync>,
    mode: Box<dyn Fn() -> WatchMode + Send + Sync>,
    _cleanup: WatchCleanup,
}

// src/property/handles.rs
pub fn value(&self) -> Option<P> { (self.read)() }
```

`WatchCleanup` (`src/property/handles.rs`) is the RAII half, with three shapes:

| Variant | When | What drop does |
|---------|------|----------------|
| `Guard(WatchGuard)` | Event manager present, property of a speaker-owned service | Stops the pair emitting at once if no other watcher holds it, then releases one `(ip, service)` ref count; a 50 ms grace period starts at zero |
| `CacheOnly(CacheOnlyGuard)` | No event manager, or the subscription could not be acquired | Releases one hold on `(speaker_id, property_key)` in the watched set |
| `Coordinator(Arc<CoordinatorWatch>)` | Event manager present, property of a `PerCoordinator` service, or any group handle's property | Releases the watched-set entry it holds (the speaker's own, or a group's coordinator's) and the lease on whichever coordinator's subscription the watch holds *now* (it follows regroups) |

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| `value()` re-reads the store | Make the handle a pure lease and read through `speaker.volume.get()` | Splitting them makes every call site carry two things to keep in sync, and the handle's `#[must_use]` no longer guards the thing you actually read |
| Boxed closure | Store `Arc<SpeakerContext>` / `Arc<GroupContext>` in the handle | The two `watch()` sites read different stores with different keys; an enum or second type parameter would put that in the public type |
| Return `Option<P>` by value | Return `Option<&P>` | A borrow would pin the store's `RwLock` for the handle's lifetime, or alias a value the event worker may replace |
| No `Deref<Target = Option<P>>` | Keep `Deref` over a cached copy | `Deref` must return a reference, which requires a stored value — i.e. a snapshot |
| Accept one lock per `value()` | Cache with an invalidation flag bumped by the event worker | A generation counter is a second source of truth about freshness whose failure mode is silent staleness. An uncontended `parking_lot` read lock is tens of nanoseconds against a 16 ms frame budget |

### 4.4 Feature: Lazy event infrastructure

#### What

No subscription, no callback server, no tokio runtime and no worker thread exist until the first
`watch()` call anywhere in the process.

#### Why

A CLI that fetches a volume and exits should not bind a socket, spawn a runtime and hold a UPnP
subscription open. Making the cost opt-in on first use keeps the fetch-only path free while
`watch()` stays a single call for the user.

#### How

`assemble()` (`src/system.rs`) builds an `EventInitFn` and installs it on the `StateManager`
with `set_event_init()`. `PropertyHandle::watch()` (`src/property/handles.rs`) checks
`state_manager.event_manager()` and, on a miss, invokes the stored closure. The closure calls
`StateManager::start_events()`, which creates the `SonosEventManager` inside
`OnceLock::get_or_init`, wires the `WatchRegistry` and spawns the state event worker. Several
first `watch()` calls racing on different threads may all invoke the closure, but
`get_or_init` builds the manager once, and the rest are no-ops; the SDK holds no lock of its
own for this. The `SonosSystem` keeps no handle to the event manager: the `StateManager` owns
it.

A `watch()` on a system with no `EventInitFn` — an offline test system — succeeds in
`WatchMode::CacheOnly` rather than failing. The property is still registered in the watched set,
so a `set_property` write still produces a `ChangeEvent`; only the UPnP subscription is absent.

### 4.5 Feature: Group-aware reads, writes and subscriptions

#### What

For `PerCoordinator` services — AVTransport, GroupRenderingControl, GroupManagement — a property
accessed through any member resolves to the group's coordinator, for reads, for writes, and for
the subscription target.

#### Why

Sonos gives the coordinator authority over playback for the whole group. Members emit AVTransport
events carrying empty defaults. Subscribing a member, storing its events, or reading its own bag
would all produce wrong answers.

#### How

The SDK does not implement the rule; it routes through the one place that does.
`PropertyHandle::watch()` calls `StateManager::acquire_coordinator_watch()` for a
`PerCoordinator` property, `fetch()` calls `StateManager::resolve_subscription_target()`, and
`set_property()` resolves internally. See [sonos-state.md](sonos-state.md) §4.3 for the
predicate and the store-side machinery.

The `CoordinatorWatch` a speaker handle's `watch()` keeps (`WatchCleanup::Coordinator`) leases
the subscription of the speaker's coordinator and holds the speaker's own `(speaker_id,
property_key)` pair, so the speaker is notified through `system.iter()` when the coordinator's
value changes. When the speaker joins, leaves or changes group, the state layer moves the lease
to the new coordinator (sonos-state.md §3.2 and §3.3 say why it lives there): a speaker
watched while standalone follows the group it joins, and one watched as a member gets its own
events again once it leaves. The handle's `mode()` asks the watch where its subscription is
now. Dropping the handle releases the pair and whichever lease the watch holds then.

The move needs a topology event, so each such watch also holds the `ZoneGroupTopology`
subscription of its own speaker (shared by that speaker's watches); it emits no `group_membership` events unless that is
watched. On joining, the speaker's watchers are told the coordinator's values once the
topology event or the coordinator's fetch brings them, after the `x-rincon:` values of the
speaker's own join NOTIFY.

Group handles (`GroupPropertyHandle`) follow their group id the same way: `watch()` calls
`StateManager::acquire_group_watch()`, whose `CoordinatorWatch` leases the subscription of
the group's coordinator now and holds that coordinator's `(id, key)` pair, where group
`ChangeEvent`s are emitted. When coordination moves to another member under the same group id
(a delegation, or the coordinator leaving a group that carries on), the state layer moves both,
and tells the watch, on its new pair, each group value that changed in that move (the group's
name, which follows its coordinator).
`fetch()`, `set()` and `is_watched()` also ask the store for the group's coordinator now,
falling back to the one the handle was made with when the store does not know the group. So
do `Group`'s `coordinator()`, `is_coordinator()`, lifecycle and volume methods (see the
`Group` struct above), and so do its membership and `coordinator_id()`. A
group id is dissolved when its speakers join another group; `watch()` on a
handle whose group id the store no longer has (and the store knows some topology) returns
`SdkError::InvalidOperation`, saying to take a new `Group`, instead of a handle that would
read `None` forever. A watch taken before its group dissolved stops holding its old
coordinator's pair, so that speaker's next group emits nothing to it, and releases its leases on
that coordinator's subscriptions; it stays inert until dropped, and its `mode()` reports
`CacheOnly` meanwhile, since nothing delivers its updates. Before this, a group watch kept the coordinator its `Group` snapshot
named and did not move.

### 4.6 Feature: Disk-cached discovery

#### What

`SonosSystem::new()` reads a cached device list from disk before falling back to a 3-second SSDP
sweep, and writes the sweep's result back.

#### Why

SSDP costs a fixed 3 seconds every time, which dominates startup for a CLI that runs often.
Household topology changes rarely.

#### How

`src/cache.rs`, none of which is public:

| Item | Behaviour |
|------|-----------|
| `CACHE_TTL_SECS` | 24 hours |
| `cache_dir()` | `$SONOS_CACHE_DIR` if set, non-empty **and absolute**; otherwise `dirs::cache_dir().join("sonos")` |
| `load()` | Reads `cache.json`; rejects a file declaring more than 256 devices |
| `save()` | Writes `cache.json.tmp` then renames, removing the temp file if the rename fails. Takes the `topology_ip` to keep, so a rediscovery does not forget it |
| `topology_ip` | Optional field: the IP that last answered the topology fetch (§3.1 step 3). `#[serde(default)]` and omitted when `None`, so caches written before it load, and an older SDK, which does not deny unknown fields, ignores it |
| `save_topology_ip()` | Rewrites the cache with a new `topology_ip`, keeping the device list and `cached_at`, so the TTL still counts from the last discovery. `ensure_topology()` calls it only when a different IP answered |
| `is_stale()` | Older than the TTL — **or** stamped in the future, which means a clock change rather than a fresh cache |

A `speaker()` lookup that misses triggers `try_rediscover()` (`src/system.rs`), rate-limited
by `REDISCOVERY_COOLDOWN_SECS = 30` (`src/system.rs`), so a stale cache self-heals on the
first name that is not in it.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Atomic write via temp + rename | Write in place | A crash mid-write would otherwise leave a truncated JSON file that every subsequent start must fail to parse |
| Reject a cache declaring >256 devices | Trust the file | The file is user-writable; a bogus length is the cheapest way to make startup allocate wildly |
| Future timestamps are stale | Treat them as fresh | A clock that moved backwards would otherwise pin a stale cache until the TTL elapsed in the new frame |
| Absolute `SONOS_CACHE_DIR` only | Accept relative paths | A relative cache path resolves against the process CWD, so the same program caches to different places depending on where it was launched |

### 4.7 Feature: Watched values events omit stay current

#### What

A watched `speaker.position` is refetched with `GetPositionInfo` whenever it has jumped: the
track or transport state changed, or a new watcher arrived. A watched `speaker.sleep_timer` is
refetched with `GetRemainingSleepTimerDuration` on the coordinator whenever the coordinator's
`SleepTimerGeneration` moves to a new non-zero value, or a new watcher arrives; generation `0`
reads as no timer without a fetch. Watchers get an ordinary `ChangeEvent`.

A sleep timer that runs out sends no event, so a watched `remaining_ms` is the snapshot from the
last fetch and does not count down.

#### Why

Sonos events never carry `RelTime`, so without a refetch a cached `Position` is only as fresh as
the last manual `fetch()`. They carry only a counter for the sleep timer, never its remaining time.

#### How

`sonos-state` decides *when* a watched value is stale and calls a `RefreshFn` hook with the
speaker and the property key (its `REFRESH_TRIGGERS` table says which decoded changes, or which
service's events, or which moved counter, make which property stale; `Position` is stale after a
`CurrentTrack` or `PlaybackState` change, `SleepTimer` after a new non-zero
`SleepTimerGeneration`, `StatusLight` and `ButtonLock` after any DeviceProperties event, `Alarms` after AlarmClock's `AlarmListVersion` counter moves, `Favorites` after ContentDirectory's `FavoritesUpdateID` counter, or under polling its `FV:2` container version, moves, `Playlists` likewise after `SavedQueuesUpdateID` or the `SQ:` container version, `Queue` after the coordinator's Queue `UpdateID` for `Q:0` moves), and asks for every watched coordinator-owned property when a speaker
becomes or stops being a coordinator, because it drops its copy of them (sonos-state spec, 3.2).
`watch()` also asks for a refresh of `Position`, `SleepTimer`, `StatusLight`, `ButtonLock`, `LedFeedback`, `Alarms`, `Favorites`, `Playlists` and `Queue` (`REFRESHED_ON_WATCH`,
`refresh::refreshes`), because events never carry their value and the event that last moved it
may have arrived before anyone watched. `LedFeedback` has no trigger at all: a change sends no
NOTIFY, so after that first fetch a watch sees only the SDK's own `set()`.
`refresh::install()` (called from `assemble()`) supplies that hook: it queues the
`(speaker, key)` pair on a channel served by one `sonos-refresh` thread, spawned on the first
request. The worker drains the queue, deduplicates by pair (one event can queue the same
coordinator twice), and runs the key's fetch from the `FETCHES` table, a normal
`PropertyHandle<P>::fetch()` that writes through the store. A key with no row is logged and
skipped.

`FETCHES` has a row for every key the state layer can ask for: the five above and the other
coordinator-owned properties (`PlaybackState`, `CurrentTrack`, `PlayMode`, `CrossfadeMode`,
`TransportActions`, `TransportStatus`, `MediaSource`, `QueuePosition`, `Queue`). `TransportStatus` and
`PlaybackState` both come from `GetTransportInfo` but keep separate rows: the worker fetches
only the watched keys, so a shared row would write a value nobody asked for. `QueuePosition` needs two calls
(`GetPositionInfo` and `GetMediaInfo`), so it is not `Fetchable`: its row calls its concrete
`PropertyHandle<QueuePosition>::fetch()`. `Favorites` and `Queue` are paged, and their rows
call their concrete `fetch()` too. Another value that events omit, or only hint at (a counter that changes with
it), joins with one row in each table, whether a decoded change or any NOTIFY from its service marks it stale. Neither
the hook nor the worker changes.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| One lazily spawned worker thread | Fetch on the event thread | A SOAP round trip on the event path would delay every other event behind it |
| Worker holds a `Weak<StateManager>`; the hook owns the only `Sender` | Strong references | Dropping the system closes the channel and the thread exits, instead of the thread keeping the manager alive (the §3.1 cycle again) |
| Failed refetches are logged at `debug` and not retried by the worker | Retry | For `Position` the next jump queues another refetch. For a counter row (`SleepTimer`) the next event repeats a value already recorded, so the worker calls `StateManager::refresh_failed()`, which forgets it: the next event or poll carrying it (every 5 s while polling) refetches. A retry loop would hammer an unreachable speaker |

### 4.8 Feature: Diagnostic stream

#### What

`speaker.watch_diagnostics()` returns a `DiagnosticsHandle`. While one lives, every variable
that speaker's NOTIFYs carry, typed or not, arrives in `system.iter()` as
`PropertyChange::Diagnostic(RawVariable)` whenever its value changes. `RawVariable` is
re-exported at the crate root; its `Display` reads `AVTransport.CurrentPlayMode REPEAT_ALL`.

#### Why

A consumer such as `sonos watch --diagnostics` can show what a speaker sends that the SDK does
not type yet, without the SDK naming each variable.

#### How

The handle is one `direct` hold on the speaker's `(speaker_id, RawVariable::KEY)` pair through
the same `CacheOnlyGuard` a cache-only watch uses, so holds are counted and the last drop turns
diagnostics off. sonos-state does the rest (its spec, §4.7): it parses a NOTIFY body only for a
speaker with the pair held, and emits only changed values.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Opens no subscription | Subscribe every service the SDK knows | A member's GroupRenderingControl and a satellite's RenderingControl never send a first NOTIFY, which pushes the whole device into polling. Diagnostics report the services the consumer's property watches already hold, which `sonos watch` does |
| Per-speaker handle | One system-wide switch | Mirrors property watches and the watched-pairs rule; a consumer watching every speaker holds one per speaker |
| Infallible | `Result` like `watch()` | It only registers a pair; there is nothing to fail |

---

## 5. Data Model

### 5.1 Core Data Structures

The public data model is mostly re-exported. `sonos-sdk` defines `SonosSystem`, `Speaker`,
`Group`, `GroupChangeResult`, `SeekTarget`, `PlayMode`, `SdkError` and the handle types; the
property *values* come from `sonos-state` and the identity types from `sonos-api` through it.

#### `SeekTarget` (`src/speaker.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeekTarget {
    Track(u32),     // absolute queue position
    Time(String),   // absolute "HH:MM:SS"
    Delta(String),  // relative "+00:00:30" / "-00:00:30"
}
```

The private `unit()` and `target()` map each variant onto the UPnP `Unit` and
`Target` arguments, which is why the variants are not simply a string.

#### `PlayMode` (`src/speaker.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    Normal,             // "NORMAL"
    RepeatAll,          // "REPEAT_ALL"
    RepeatOne,          // "REPEAT_ONE"
    ShuffleNoRepeat,    // "SHUFFLE_NOREPEAT"
    Shuffle,            // "SHUFFLE"
    ShuffleRepeatOne,   // "SHUFFLE_REPEAT_ONE"
}
```

`Display` (`src/speaker.rs`) produces the UPnP strings. Neither enum is `#[non_exhaustive]`.

#### `GroupChangeResult` (`src/group.rs`)

```rust
#[derive(Debug)]
pub struct GroupChangeResult {
    pub succeeded: Vec<SpeakerId>,
    pub failed: Vec<(SpeakerId, SdkError)>,
}
```

With `is_success()` and `is_partial()`. Returned by `Group::dissolve()` and
`SonosSystem::create_group()`, both of which act on several speakers and can partially succeed.

### 5.2 Re-exported Types

`src/lib.rs` re-exports three groups of names.

**Property values and change events**, from `sonos-state` (`src/lib.rs`):

| Type | Purpose |
|------|---------|
| `Volume`, `Mute`, `GroupVolume`, `GroupMute`, `GroupVolumeChangeable` | Volume and mute values |
| `Bass`, `Treble`, `Loudness` | Speaker EQ |
| `SubEnabled`, `SubLevel`, `SurroundEnabled`, `SurroundLevel`, `MusicSurroundLevel`, `SurroundMode`, `NightMode`, `SpeechEnhancement`, `SpeechEnhanceEnabled`, `AudioDelay`, `HeightChannelLevel` | Home-theater settings (RenderingControl `GetEQ`/`SetEQ`): sub, surrounds, night mode, speech enhancement level 0-4 and the newer bars' read-only switch, lip-sync delay, height channels |
| `PlaybackState`, `TransportStatus`, `CurrentTrack`, `PlaybackSource`, `PlayMode`, `CrossfadeMode`, `SleepTimer`, `TransportActions`, `ValidPlayModes`, `MediaSource`, `NextTrack`, `QueuePosition`, `AlarmRunning`, `SnoozeRunning` | Transport state and errors, track metadata, the next track, the track number and count, where the audio comes from, play mode, crossfade, sleep timer, allowed transport actions and play modes, whether an alarm is playing or snoozed |
| `Battery`, `ChargingState` | Battery level, charging state and temperature of a Roam or Move |
| `RoomName` | The room name as the Sonos app shows it now (`ZoneName`) |
| `GroupName` | The group name as the Sonos app shows it (`"Bedroom + 3"`), built from the topology |
| `SoftwareVersion` | The firmware build the speaker runs (`SoftwareVersion`, e.g. `92.0-71170`) |
| `BondedSet`, `BondKind`, `BondedMember`, `ChannelRole` | The stereo pair or home theater a speaker belongs to, each member's channels and its role (`HTSatChanMapSet`, `ChannelMapSet`). A satellite's `ChannelRole` converts to and from the `SatelliteRole` that `Speaker::satellites()` reports (`satellite_role()`, `From<SatelliteRole>`), and both parse the map with one parser |
| `Balance` | Left/right balance (`LF`/`RF` channel volumes) |
| `OutputFixed` | Whether the line-out is fixed, so volume changes are ignored |
| `Trueplay`, `TrueplayAvailable` | Whether Trueplay room calibration is applied, and whether the speaker has one |
| `StatusLight`, `ButtonLock` | Whether the status light is on and the physical buttons are locked |
| `MicEnabled` | Whether the microphone is on (read-only, event-only) |
| `OpticalConnected`, `IrRepeater`, `LedFeedback` | A home-theater speaker's optical input, IR repeater mode and remote-command light (HTControl) |
| `LineInConnected`, `LineInLevel` | A line-in speaker's cable and input level (AudioIn) |
| `Alarms`, `Alarm`, `Recurrence`, `Weekday` | The household's alarms (`SonosSystem::alarms()`): time, days, room, what plays |
| `Favorites`, `Favorite`, `FavoriteKind` | The household's Sonos favorites (`SonosSystem::favorites()`): title, what plays, artwork, service. `PropertyHandle<Favorites>::fetch` pages `Browse` of `FV:2`, so it is not `Fetchable` |
| `SoftwareUpdate`, `UpdateItem` | The firmware update Sonos offers the household (`SonosSystem::software_update()`): version, kind, URL; `is_newer_than(&SoftwareVersion)`. Event-only |
| `Playlists`, `Playlist` | The household's Sonos playlists (`SonosSystem::playlists()`): id (`SQ:N`), title, URI, artwork; no track count. `PropertyHandle<Playlists>::fetch` pages `Browse` of `SQ:`, so it is not `Fetchable` |
| `Queue`, `QueueItem` | The group's queue (`speaker.queue`), every track in play order with its position, title, artist, album, art, URI and duration. Coordinator-owned. `PropertyHandle<Queue>::fetch` pages `Browse` of `Q:0` on the coordinator, so it is not `Fetchable` |
| `SpeakerId`, `GroupId` | Identity newtypes (defined in `sonos-api`, re-exported through `sonos-state`) |
| `ChangeEvent`, `ChangeIterator`, `ChangeSource`, `PropertyChange` | The `system.iter()` stream and its payload |
| `WriteOutcome`, `WriteStamp` | The write-ordering vocabulary |

`Property` and `SonosProperty` are re-exported separately (`src/lib.rs`) so a downstream
crate can write code generic over a property without depending on `sonos-state` directly.

`Mute`, `Bass`, `Treble` and `Loudness` are re-exported too, so a `set()` value can be named
without reaching into `sonos_state`. Not re-exported here but reachable through `sonos_state`:
`Position`, `GroupMembership`, `Topology`.

**Operation response types**, from `sonos-api` (`src/lib.rs`) — the return types of the
`Speaker` and `Group` methods that report something back, such as `GetDeviceCapabilitiesResponse`
and `SetRelativeVolumeResponse`. They are re-exported so a caller never has to add a `sonos-api`
dependency to name a return type.

**`sonos_discovery::Device`**, gated on `feature = "test-support"`: a `sonos_sdk::sonos_discovery`
module that contains only `Device`, so a test can build the device list that
`from_devices_offline` takes. The rest of the discovery crate is not reachable through this
one.

#### `prelude` (`src/prelude.rs`)

`SdkError`, `Group`, `Speaker`, `PlayMode`, `SeekTarget`, `SonosSystem`, plus the property
values `Bass`, `GroupId`, `GroupMute`, `GroupVolume`, `Loudness`, `Mute`, `PlaybackState`,
`SpeakerId`, `Treble` and `Volume`, and the change payload `ChangeSource` and `PropertyChange`.

Deliberately absent: `WatchHandle`, `WatchMode`, `PropertyHandle`, `GroupChangeResult`,
`CurrentTrack`, `ChangeEvent`, `ChangeIterator`. A program that needs those is doing something
specific enough to import them by name.

### 5.3 State Transitions

```
                SonosSystem::new()              first watch()
                       |                              |
 +-----------+         v          +--------------+    v     +------------------+
 | no system |------------------->| fetch-only   |--------->| live             |
 +-----------+                    | get/fetch OK |          | events flowing   |
                                  | no threads   |<---------| worker + runtime |
                                  +--------------+  drop()  +------------------+
```

**Invariants per state**:
- **fetch-only**: the `StateManager` exists and holds the device list and topology; no event
  manager, no worker thread, no runtime, no callback socket
- **live**: the event manager is set (`OnceLock`, one-way for a given system), the state event
  worker is running, and watched properties emit through `system.iter()`

The transition to *live* is one-way for a given `SonosSystem`. What does come back is
subscription state, managed by `sonos-events` after its 50 ms grace period.

### 5.4 Serialization

| Format | Use Case | Library | Notes |
|--------|----------|---------|-------|
| JSON | The discovery cache | `serde_json` | `CachedDevices { devices, cached_at }`, `src/cache.rs` |
| Serde derives | Property values, `Device` | `serde` | Inherited from `sonos-state` and `sonos-discovery`; this crate adds none |

---

## 6. Integration Points

### 6.1 Dependencies (Upstream)

| Crate | Purpose | Why This Dependency |
|-------|---------|---------------------|
| `sonos-state` (pkg `sonos-sdk-state`) | `StateManager`, property types, `ChangeIterator`, `WatchGuard` (re-exported from `sonos-events`) | The cache, the change stream, the coordinator-resolution and write-ordering rules the SDK routes through, and the event manager it creates on `start_events()` |
| `sonos-api` | `SonosClient`, `Service`, operations, `SpeakerId`/`GroupId` | Typed UPnP operations and the SOAP execution path |
| `sonos-discovery` (pkg `sonos-sdk-discovery`) | `Device`, `get_with_timeout()` | SSDP discovery |
| `thiserror` | `SdkError` derive | Workspace convention |
| `tracing` | Diagnostics | `trace`/`debug` on the watch and discovery paths |
| `serde`, `serde_json` | The discovery cache | The only thing this crate serializes |
| `dirs` | Platform cache directory | Resolving `~/.cache/sonos` and its platform equivalents |

**Not a dependency: `tokio`, or `sonos-events`.** The workspace defines `tokio`, but
`sonos-sdk` never opts in; it enters the graph only transitively, inside `sonos-events`. The
SDK uses the event manager only through `sonos-state` (`StateManager::start_events()`,
`event_manager()`, the `WatchGuard` re-export), so its normal dependencies on workspace crates
are `sonos-state`, `sonos-api` and `sonos-discovery`.

Dev-dependencies: `proptest`, `ctrlc`, `tracing-subscriber` — the last two for the examples,
which CI compiles.

### 6.2 Dependents (Downstream)

| Crate | How It Uses Us | API Stability Notes |
|-------|---------------|---------------------|
| End-user applications | The primary entry point | Pre-1.0; breaking changes may land in minor versions |
| Examples (`sonos-sdk/examples/`) | Six programs exercising discovery, properties, groups and the watch lifecycle | Compiled by CI via `--all-targets` |

### 6.3 External Systems

```
+-----------------+     UPnP/SOAP over HTTP           +-----------------+
|   sonos-sdk     |<--------------------------------->|  Sonos speakers |
| (via sonos-api) |                                   |                 |
+-----------------+                                   +-----------------+
        |  SSDP multicast 239.255.255.250:1900 (discovery)      ^
        |  HTTP NOTIFY inbound on 3400-3500 (events)            |
        +-------------------------------------------------------+
```

**Protocol**: UPnP/SOAP over HTTP on port 1400 for control; SSDP multicast for discovery;
inbound HTTP NOTIFY on a port in 3400-3500 for events.

**Authentication**: none. UPnP on the local network is an unauthenticated trust model.

**Error handling**: network errors surface as `SdkError::ApiError`; a device refusal surfaces as
the same variant carrying a `SoapFault` with the UPnP error code.

**Retry strategy**: none at this layer. Applications that need retries should implement them
around the call, distinguishing `SoapFault` codes in the 400s (retrying is futile) from the 500s
and 700s (may be transient).

---

## 7. Error Handling

### 7.1 Error Types

See §2.3 for the full `SdkError` definition. Three `#[from]` conversions cover the upstream
crates: `sonos_state::StateError`, `sonos_api::ApiError` and
`sonos_api::operation::ValidationError`.

### 7.2 Error Philosophy

| Principle | Implementation | Rationale |
|-----------|---------------|-----------|
| One error type at the SDK boundary | `SdkError` with `#[from]` on upstream errors | A caller handles one type; the source chain still reaches the original |
| `#[non_exhaustive]` | `src/error.rs` | Adding a variant as the surface grows must not be a breaking change |
| Absence is not an error | `speaker()`, `group()`, `coordinator()` return `Option` | "No speaker by that name" is a normal answer, not a failure |
| Partial success is expressible | `GroupChangeResult` | A dissolve that reaches three of four members is neither a success nor a failure |
| Validation before the network | `ValidationFailed` from `.build()` | A bad argument should not cost a round trip |

### 7.3 Error Recovery

| Error | Recoverable | Recovery Strategy |
|-------|-------------|-------------------|
| `StateError::InvalidIpAddress` | No | A `Device` carried an unparseable IP; fix the device list |
| `ApiError::NetworkError` | Yes | Retry with backoff; the speaker may be briefly unreachable |
| `ApiError::SoapFault(4xx)` | No | The request itself is wrong; retrying cannot help |
| `ApiError::SoapFault(5xx / 7xx)` | Sometimes | Device-side or state-dependent; may succeed later |
| `ValidationFailed` | No | A caller bug — the argument is out of range or malformed |
| `InvalidOperation` | No | A caller bug — e.g. adding a coordinator to its own group |
| `DiscoveryFailed` | Yes | Re-run discovery; check that SSDP multicast reaches the network |
| `SpeakerNotFound` | Yes | The name is wrong, or discovery is stale — a lookup miss already retries once |
| `InvalidIpAddress` | No | Malformed data from discovery or from a caller-supplied device list |

Starting events cannot fail, so there is no event-manager variant: a worker that cannot start
shows up as `acquire_watch` failing, and `watch()` then returns a `Polling` handle with no
subscription. `EventManager` and `LockPoisoned` were removed in 0.13; nothing produced either.

---

## 8. Testing Strategy

### 8.1 Testing Philosophy

111 `#[test]` functions — 60 unit, 51 integration — plus 32 doc-tests. None is a
`#[tokio::test]`, because nothing in the crate is async. 20 of the integration tests are
`#[ignore]`d because they need real hardware, leaving 91 that run by default.

```
              +-------------------------------+
              | Hardware integration (ignored)|  20 tests, run with --ignored
              +---------------+---------------+
      +-----------------------+-----------------------+
      |   Offline property tests (proptest)           |  31 tests in 14 proptest! blocks
      +-----------------------+-----------------------+
 +--------------------------------------------------------+
 |                     Unit tests                          |  handles 24, system 21,
 +--------------------------------------------------------+  group 12, speaker 3
```

**Running them**: the offline constructors are gated `#[cfg(any(feature = "test-support", test))]`,
and that `test` cfg covers only this crate's own unit tests. `tests/*.rs` are separate crates, so
they need the feature:

```bash
cargo test -p sonos-sdk --features test-support
```

A bare `cargo test -p sonos-sdk` fails to compile `tests/property_tests.rs`.

### 8.2 Unit Tests

**Location**: inline `#[cfg(test)] mod tests` — `src/property/handles.rs` (24),
`src/system.rs` (21), `src/group.rs` (12), `src/speaker.rs` (3).

**What is covered**:
- [x] Name-keyed registry behaviour: satellite exclusion, duplicate room-name disambiguation,
      case-insensitive lookup, lookup by the live room name after a rename, including the name seeded by the
      startup topology read; `group(name)` by the coordinator's live room name, and the group name
      seeded by the startup topology read
- [x] Group navigation: `coordinator()`, `members()`, `speaker()`, `is_coordinator()`,
      `member_count()`, `is_standalone()`, and membership read from the store after a speaker
      joins (`test_membership_follows_the_store`,
      `test_dissolve_removes_a_member_that_joined_later`)
- [x] Validation and guard clauses that return before any network call —
      `test_group_set_volume_rejects_over_100`, `test_add_speaker_rejects_coordinator_self_add`,
      `test_remove_speaker_rejects_coordinator_removal`,
      `test_dissolve_standalone_returns_empty_result`, and the `set_*_rejects_invalid` family
- [x] `WatchHandle` semantics: `value()` re-reads, `mode()` reports `CacheOnly` with no event
      manager, dropping one handle does not silence a sibling
- [x] `mode()` follows the delivery source (`test_mode_follows_delivery_source`, gated on
      `test-support`): a watch through a real event manager on loopback reports `Events`, then
      `Polling` after `StateManager::record_test_delivery(.., polled: true)`, then `Events` again.
      Fails if `mode_reader` ignores `is_polling` or `record_delivery` stops recording polled
      updates
- [x] Leak assertions (§8.7)

### 8.3 Component Tests

**Location**: `tests/property_tests.rs` — 31 tests inside 14 `proptest!` blocks, all offline,
none `#[ignore]`d. They build systems with `SonosSystem::from_devices_offline` and
`with_speakers`, then assert round-trip invariants over proptest-generated IDs, names and IPs:
a speaker registered under a generated name is retrievable by it, `speakers()` counts match the
device list, `speaker_by_id()` agrees with `speaker()`, and group membership is consistent in
both directions.

These tests deliberately build explicit `Device` lists rather than routing through
`with_speakers()`, which hardcodes `RINCON_{i:03}` and `192.168.1.{100+i}` and would discard the
generated values — leaving assertions that still pass while testing nothing.

### 8.4 Integration Tests

**Location**: `tests/integration_real_speakers.rs` (6), `tests/property_validation.rs` (6),
`tests/data_freshness.rs` (8). All 20 are `#[ignore]`d.

**Prerequisites**:
- [ ] At least one Sonos speaker on the LAN
- [ ] Inbound HTTP on a port in 3400-3500, or acceptance of the polling fallback

```bash
cargo test -p sonos-sdk --features test-support -- --ignored
```

`tests/data_freshness.rs` is structured so that adding a case is one `#[test] #[ignore]`
function using the shared helpers; its subject is whether `get()` after `fetch()` and after a
live event agrees with the device.

### 8.5 Offline Construction (`test-support`)

#### What

`SonosSystem::from_devices_offline(devices)` (`src/system.rs`) builds a fully-formed
`SonosSystem` from a caller-supplied device list while guaranteeing zero network I/O. It is
gated behind the `test-support` feature (or this crate's own `test` cfg). `with_speakers()`
and `with_groups()` share the guarantee through the `discovery` field, set to `Discovery::Offline`.

Two variants inject the topology a poll would have returned, so the topology-dependent
construction steps still run in their real order:

| Constructor | Seeds | Usable from |
|---|---|---|
| `from_devices_offline_with_topology(devices, seed)` | Arbitrary state, via a `&Self` closure | **This crate's tests only**: private and `#[cfg(test)]` |
| `from_devices_offline_with_groups(devices, groups)` | `(GroupId, coordinator, members)` tuples | Any crate with `test-support` |
| `from_devices_offline_with_home_theaters(devices, groups, home_theaters)` | Groups plus each main speaker's satellites and roles | Any crate with `test-support` |

`from_devices_offline_with_groups` exists because multi-member topology is otherwise unreachable
from outside this crate: `with_groups()` only ever builds single-member groups. A consumer could
not otherwise test anything depending on group size or coordinator identity.

#### Why

`SonosSystem` has exactly **two** paths that reach the network without the caller asking, and
both are catastrophic in a test process where the device IPs are synthetic:

1. **Construction** — `ensure_topology()` (`src/system.rs`) SOAP-polls
   `zone_group_topology::state::poll` against every known speaker IP whenever
   `group_count() == 0` and no failed poll is under 15 s old. Each round of three unreachable IPs costs the SOAP client's 1.5 s connect timeout once per 30 s (plus
   up to 10s each for the response and body when a host accepts but stalls), and the rounds run one after another.
2. **Lookup miss** — `speaker(name)` that misses calls `try_rediscover()` (`src/system.rs`),
   a 3s SSDP sweep rate-limited by `REDISCOVERY_COOLDOWN_SECS = 30`. Property tests
   generating random names pay the full cooldown per test binary.

Neither timeout represents a real failure — the IPs simply do not exist — so the suite spends
minutes proving nothing. Property tests that exercise only in-memory name/ID bookkeeping have no
reason to pay for either.

#### How

`discovery: Discovery` says who finds the system's speakers, and is consulted at the top of
both network entry points, so one field closes both paths rather than requiring each test to
remember which methods are safe:

| `Discovery` | Set by | Topology fetch | SSDP rediscovery on a miss | Disk cache |
|---|---|---|---|---|
| `Sdk` | `new()` | Yes | Yes | Read and written |
| `Caller` | `from_ips()` | Yes | No: it would replace the caller's speakers | Never touched |
| `Offline` | the test constructors | No | No | Never touched |

```rust
// src/system.rs
fn ensure_topology_with(&self, probe: TopologyProbe) -> Option<IpAddr> {
    if self.discovery == Discovery::Offline || self.state_manager.group_count() > 0 { return None; }
    // ... SOAP poll the speaker IPs, three at a time, until one answers ...
}

// src/system.rs
fn try_rediscover(&self, name: &str) {
    if self.discovery != Discovery::Sdk { return; }
    // ... 3s SSDP sweep ...
}
```

`from_devices_offline` runs the same `construct()` sequence as production; only the topology
*poll* is skipped. The post-topology steps still execute and, with no topology, are no-ops:
`get_satellite_ids()` is empty so the satellite re-key returns early, and no IPs have changed.

`from_devices_offline_with_topology(devices, seed)` exists for tests that must exercise those
steps. The `seed` closure runs after `assemble()` and before the satellite re-key — exactly the
window `ensure_topology()` occupies in production — so a test can inject the satellite IDs a real
poll would have returned. Such tests must **not** reproduce the sequence themselves: the *order*
of these steps is the substance of the behaviour (§3.1), so a test that re-implements the order
cannot detect production's order regressing.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| `discovery: Discovery` field | A separate `OfflineSonosSystem`, or a trait-abstracted transport; or separate `use_cache`/`rediscover` flags | One field, a few call sites, no API duplication. Three named modes read better than two flags whose valid combinations are exactly these three. A mock transport is the right long-term fix and a much larger one |
| The flag closes *both* paths | Skip only `ensure_topology()` | Skipping construction alone leaves the 30s rediscovery cooldown on every lookup miss — the larger of the two costs |
| Reuse `assemble()` for both paths | Copy the constructor body | The Arc wiring (§3.1) is subtle enough that two copies would drift |
| A wall-clock bound to prove no I/O | Mock transport, or a network namespace | Without a mock transport a time bound is the only pure-unit assertion available; the 500 ms threshold is ~10x headroom over the real cost and ~10x below the cheapest timeout it guards |

### 8.6 Signature Assertions

#### What

Action methods that require a live speaker are type-checked by never-called functions rather
than executed by `#[test]` fns:

```rust
#[allow(dead_code)]
fn _assert_action_signatures(speaker: &Speaker) {
    fn void<T>(_: Result<T, SdkError>) {}
    void(speaker.play());
    void(speaker.pause());
    // ...
}
```

Four exist: `_assert_action_signatures` (`src/speaker.rs`), `_assert_group_action_signatures`
and `_assert_group_lifecycle_signatures` (`src/group.rs`), and `_assert_create_group_signature`
(`src/system.rs`).

#### Why

These assertions are about **types, not behaviour**. Executing them is pure cost: each call
opens a real TCP connection to a synthetic IP and waits out the SOAP client's 1.5 s connect timeout,
and the returned `Result` is discarded unexamined.

Rust type-checks the body of a function even when nothing calls it, so a never-called `fn` fails
the build the instant a signature drifts — the exact guarantee a `#[test]` version provides —
while contributing no runtime. The `_` prefix and `#[allow(dead_code)]` document the intent and
silence the unused warning under `-D warnings`.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Never-called fn | Delete the assertions | Signature drift in a public API should break the build; the assertion has real value, only its execution does not |
| Never-called fn | `let _ = ...` inside a `#[test]` | Still executes the call and still pays the timeout — the cost is the invocation |
| Take params by reference | Construct fixtures inside the fn | Nothing constructs them, so params keep the fn free of fixture setup |

**Boundary**: this pattern applies *only* where the assertion is purely about types. Tests that
assert real behaviour on paths returning before any network call remain executing `#[test]` fns
(§8.2). Validation and guard-clause logic must keep running.

### 8.7 Leak Assertions (`state_manager_weak`)

#### What

`SonosSystem::state_manager_weak()` (`src/system.rs`) returns a
`std::sync::Weak<StateManager>`. It is private and `#[cfg(test)]`: only this crate's own tests
use it. Two tests do:
`test_dropping_system_releases_state_manager` and
`test_dropping_system_after_watch_releases_state_manager` (`src/system.rs`).

#### Why

The Arc cycle described in §3.1 is invisible to every other kind of test. Construction succeeds,
teardown "succeeds", and every functional assertion passes — the only symptom is that memory, a
thread, a runtime and a socket are never reclaimed. Detecting that requires a handle that
**outlives the system** and can then be asked whether the target is gone.

Nothing already public can answer the question. `state_manager()` (`src/system.rs`) returns
`&Arc<StateManager>` borrowed from `&self`, so it cannot survive the drop, and cloning the `Arc`
first would itself keep the manager alive and mask the condition under test. A `Weak` is the only
observer that does not perturb what it measures.

The second test exists because the first does not exercise the closure. The cycle is created at
`assemble()` time, but the closure only *runs* on the first `watch()`; testing both means the
assertion holds whether or not lazy init ever fired.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Private `#[cfg(test)]` `Weak` accessor | Assert `Arc::strong_count` via `state_manager()` while alive | A live count is not the invariant: `Speaker` handles legitimately hold their own `Arc`s, so the number tracks the device count. The invariant is "zero *after* drop" |
| Add a test-only accessor | Leave the cycle untested | The bug is silent by construction; an untested fix is indistinguishable from no fix |
| `Weak` | A `Drop` impl setting a flag | A flag proves `SonosSystem` dropped, which was never in doubt — the question is whether the *manager* was released |

### 8.8 Test Fixtures & Mocks

| Dependency | Strategy | Location |
|------------|----------|----------|
| `sonos-discovery` | Caller-supplied `Vec<Device>` | `from_devices_offline` and friends; `sonos_sdk::sonos_discovery::Device` is exposed under `test-support` so tests can name it |
| Topology | Injected via `from_devices_offline_with_groups` / `_with_home_theaters`, or `_with_topology` inside this crate | §8.5 |
| `sonos-api` | Not mocked | Anything needing a real SOAP response is an `#[ignore]`d hardware test |
| `StateManager` | Real instance | Cheap to construct; no I/O until a subscription exists |

---

## 9. Performance

### 9.1 Performance Goals

| Metric | Target | Rationale |
|--------|--------|-----------|
| `get()` latency | < 1 us | One uncontended read lock plus a clone of a small value; it is called per property per frame |
| `WatchHandle::value()` latency | < 1 us | Same cost as `get()` — it is the same read |
| `fetch()` latency | < 100 ms | One SOAP round trip on a LAN |
| `SonosSystem::new()` with a warm cache | < 50 ms | No SSDP; the cost is the topology poll |
| `SonosSystem::new()` with a cold cache | ~3 s | The SSDP sweep timeout, which is fixed |
| Memory per speaker | < 10 KB | Handles are `Arc` clones plus a `PhantomData` |

### 9.2 Critical Paths

1. **`PropertyHandle::get()`** (`src/property/handles.rs`)
   - **Complexity**: O(1) — one read lock, one or two hash lookups (coordinator resolution adds
     one), one clone
   - **Bottleneck**: the property's own clone cost, which is why property types are small
   - **Note**: `WatchHandle::value()` is this same read behind a boxed closure

2. **`PropertyHandle::fetch()`** (`src/property/handles.rs`)
   - **Complexity**: O(1) network calls
   - **Bottleneck**: network latency; blocking, and it blocks the calling thread
   - **Optimization**: the shared `SoapClient` singleton pools connections

3. **`SonosSystem::speaker()`** (`src/system.rs`)
   - **Complexity**: O(1) on a hit; a 3s SSDP sweep on a miss
   - **Bottleneck**: the miss path, rate-limited to once per 30 s per system
   - **Note**: only `Discovery::Sdk` systems (`new()`) take the miss path (§8.5)

4. **`SonosSystem::groups()`** (`src/system.rs`)
   - **Complexity**: O(groups x members), plus `ensure_topology()` if no topology is known
   - **Bottleneck**: the first call on a system with no topology, which SOAP-polls
   - **Order**: largest group first, then coordinator name, then group ID. The store is a
     hash map, so without the sort two calls could disagree on which group is "first"

### 9.3 Resource Management

| Resource | Acquisition | Release | Pooling |
|----------|-------------|---------|---------|
| `StateManager` | `SonosSystem::new()` | When the last `Arc` drops — including every `Speaker` and `Group` handle | Yes; one per system |
| `SonosClient` | `SonosSystem::new()` | Cheap clone of the process-wide SOAP singleton | Yes; the `ureq::Agent` is shared |
| Event manager, runtime, callback socket | First `watch()` anywhere | With the `StateManager` | One per system |
| UPnP subscription | `WatchHandle` acquisition at zero holds | Handle drop, after a 50 ms grace period | Reference-counted per `(ip, service)` |
| Discovery cache file | `SonosSystem::new()` on a cold start | Never; overwritten on the next cold start | N/A |

---

## 10. Security Considerations

### 10.1 Threat Model

| Threat | Likelihood | Impact | Mitigation |
|--------|------------|--------|------------|
| Hostile device answering SSDP | Low | Low | Device descriptions are validated (manufacturer and device type) before a speaker is created |
| Forged UPnP event on the LAN | Low | Medium | Events from IPs absent from the state manager's map are dropped; see [sonos-state.md](sonos-state.md) §10.1 |
| Tampered discovery cache | Low | Medium | The cache is user-writable by design. A declared device count above 256 is rejected; every cached IP is still contacted over plain UPnP, so a poisoned entry can misdirect commands |
| Denial of service via discovery | Low | Low | Discovery is bounded by a fixed 3s timeout |

### 10.2 Sensitive Data

| Data Type | Sensitivity | Protection |
|-----------|-------------|------------|
| Speaker IPs and UUIDs | Low | LAN-local; written to the discovery cache in plaintext |
| Speaker names | Low | User-configured |
| Track metadata | Low | Passed through, not persisted |

### 10.3 Input Validation

| Input Source | Validation | Location |
|--------------|------------|----------|
| Discovery responses | Device description must identify as Sonos; IP must parse | `sonos-discovery`; `Speaker::from_device` (`src/speaker.rs`) |
| Command arguments | `Validate` impls run at `.build()`, before any network call | `sonos-api`; surfaced as `SdkError::ValidationFailed` |
| Group membership operations | A coordinator may not be added to or removed from its own group | `src/group.rs` |
| `SONOS_CACHE_DIR` | Must be non-empty **and** absolute | `src/cache.rs` |
| Cache file contents | Rejected above 256 devices; a future timestamp counts as stale | `src/cache.rs` |
| Speaker names | None — trusted from the device | N/A |

---

## 11. Observability

### 11.1 Logging

`tracing` is a direct dependency and the crate emits records on the watch, discovery and
construction paths.

| Level | What's Logged | Example |
|-------|--------------|---------|
| `debug` | Lazy event-manager init, satellite exclusion, rediscovery, topology fetch failures | "Event manager not initialized, triggering lazy init"; "Topology fetch failed for {ip}" |
| `trace` | Every `watch()` call, with property service and speaker | `src/property/handles.rs` |
| `warn` | Duplicate room names, cache write failures | — |

Deeper diagnostics live downstream: event decoding in `sonos-state`; subscription lifetime,
delivery and polling in `sonos-events`.

### 11.2 Metrics

None exposed. `WatchHandle::mode()` is the closest thing — it reports whether a given watch is
receiving real-time events, polling, or nothing.

### 11.3 Tracing

No `#[instrument]` spans. Observability is event-based logging on the flows above.

---

## 12. Configuration

### 12.1 Configuration Options

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `test-support` | cargo feature | off | Exposes `from_devices_offline`, `from_devices_offline_with_groups`, `from_devices_offline_with_home_theaters`, `with_speakers`, `with_groups` and `sonos_sdk::sonos_discovery::Device`, and enables `sonos-state/test-support` (`StateManager::record_test_delivery`) |

There are no runtime configuration options. Discovery timeout (3 s), rediscovery cooldown (30 s),
cache TTL (24 h) and the watch grace period (50 ms) are all constants.

### 12.2 Environment Variables

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `SONOS_CACHE_DIR` | No | `dirs::cache_dir().join("sonos")` | Directory for `cache.json`. Ignored unless non-empty and absolute (`src/cache.rs`) |

---

## 13. Migration & Compatibility

### 13.1 API Stability

| API | Stability | Notes |
|-----|-----------|-------|
| `SonosSystem::new()` | Unstable | May gain a configuration argument |
| `SonosSystem::from_ips()` | Evolving | Takes any `IntoIterator<Item = Ipv4Addr>`; port 1400 is fixed |
| `speaker.<property>.get() / .fetch() / .watch()` | Stable | The core pattern |
| `WatchHandle` | Stable | `value()` is a live read; the handle is the subscription lease |
| `Speaker` command methods | Evolving | The set grows as operations are surfaced; existing signatures are stable |
| `Group` lifecycle methods | Evolving | `add_speaker`, `remove_speaker`, `dissolve`, `create_group` |
| `SdkError` | Stable | `#[non_exhaustive]`, so adding a variant is not breaking |
| `CurrentTrack` (re-exported) and `Position` (the value `speaker.position` returns) | Evolving | `#[non_exhaustive]` since 0.15, so a new field is not breaking. Build with `CurrentTrack::new()` and the `with_title`/`with_artist`/`with_album`/`with_album_art_uri`/`with_uri`/`with_duration_ms` chain (or assign fields), or `Position::new(position_ms, duration_ms)`; a struct literal, even with `..CurrentTrack::new()`, does not compile |
| `RawVariable` (re-exported) | Evolving | `#[non_exhaustive]`; build with `RawVariable::new(service, variable, value)` and `.with_channel(..)` |
| `property::{Fetchable, GroupFetchable}` | Unstable | Extension points for this crate, not part of the consumer vocabulary |
| `test-support` items | Unstable | Test scaffolding; shape follows the tests' needs |

### 13.2 Breaking Changes

**Policy**: pre-1.0, breaking changes may land in minor versions. Post-1.0, semantic versioning.

**Current deprecations**: none.

0.15 removed the `Speaker` getters that duplicated a property handle, with their response
re-exports: `get_crossfade_mode()` (`GetCrossfadeModeResponse`), `get_transport_settings()`
(`GetTransportSettingsResponse`), `get_remaining_sleep_timer()`
(`GetRemainingSleepTimerDurationResponse`) and `get_media_info()` (`GetMediaInfoResponse`). Use
`speaker.crossfade_mode.fetch()`, `speaker.play_mode.fetch()` and `speaker.sleep_timer.fetch()`.
For `get_media_info()`, `speaker.media_source` covers `current_uri` and `current_uri_meta_data`,
and `speaker.queue_position.fetch()?.total` covers `nr_tracks`. The handles ask the group
coordinator, which owns these values; the getters asked the speaker itself, so a group member
answered `GetRemainingSleepTimerDuration` with UPnP error 800 and `GetMediaInfo` with its own
`x-rincon:` link and a track count of 1. The dropped fields carry nothing:
`RecQualityMode` is always `NOT_IMPLEMENTED`, `CurrentSleepTimerGeneration` is the change
counter the SDK reads from events, `MediaDuration` is always `NOT_IMPLEMENTED`, and `NextURI`
and `NextURIMetaData` are always empty (`speaker.next_track` carries the next track from
events). The rule is one API per value: a getter stays only while it returns something no handle
has (`get_device_capabilities()`, `get_running_alarm_properties()`).

0.12 removed the `get_*` aliases deprecated since 0.2.0 (`get_speaker_by_name` → `speaker`,
`get_speaker_by_id` → `speaker_by_id`, `get_group_by_id` → `group_by_id`, `get_group_by_name` →
`group`, `get_group_for_speaker` → `group_for_speaker` or `speaker.group()`), along with
`Speaker::from_device`, `SdkError::WatcherClosed` and `property::FetchableWithContext`. Under
`test-support` it removed `from_discovered_devices` (use `from_devices_offline`), made
`state_manager_weak` and `from_devices_offline_with_topology` private to this crate's tests, and
narrowed the `sonos_discovery` re-export to `Device`.

0.15 removed `Speaker::get_current_transport_actions()` and the
`GetCurrentTransportActionsResponse` re-export. Use `speaker.transport_actions.fetch()`, which
returns a parsed `TransportActions` and asks the group coordinator: the old method asked the
speaker itself, and a group member answers `"Stop, Play"` whatever its group can do.

### 13.3 Version

Published as `sonos-sdk`, versioned from the workspace (`version.workspace = true`), so it moves
in lockstep with every other crate in the SDK. A per-crate `CHANGELOG.md` sits beside the
manifest.

---

## 14. Known Limitations

### 14.1 Current Limitations

| Limitation | Impact | Workaround | Planned Fix |
|------------|--------|------------|-------------|
| Blocking discovery | `SonosSystem::new()` can take 3 s on a cold cache | Accept it, or keep the cache warm | An async or incremental constructor |
| Blocking `fetch()` and commands | Each call occupies the calling thread for a round trip | Call from a worker thread | An async variant, which needs an async transport in `sonos-api` |
| No speaker may be added after construction | A speaker that appears later is invisible until a lookup miss triggers rediscovery | Look the speaker up by name — the miss path rediscovers | An explicit refresh method |
| Rediscovery is rate-limited to once per 30 s per system | A speaker that appears twice within the window stays invisible | Wait out the cooldown | Make the cooldown configurable |
| `Group::set_volume` takes `u16`, `Speaker::set_volume` takes `u8` | Surprising asymmetry | None needed | It mirrors the UPnP argument types; changing it would hide that |
| Multi-subnet households are not supported for events | Speakers on a subnet the callback URL cannot reach fall back to polling | Polling still delivers state, less promptly | Per-subscription callback URLs; see [sonos-events.md](sonos-events.md) §14.1 |
| No content browsing | Cannot list or search a music library, or read Sonos playlists | Use `sonos-api`'s `content_directory::browse_children` directly | Playlists on the same `Browse` path |
| A queue change carries the whole queue | Each add, remove or move re-reads every track (229 tracks: three requests) and clones the list into every watcher's `ChangeEvent` | Watch `queue_position` instead when only the count matters | A diff, if a consumer needs one |

### 14.2 Technical Debt

| Debt Item | Location | Severity | Remediation Plan |
|-----------|----------|----------|------------------|
| Command coverage is uneven across services | `src/speaker.rs`, `src/group.rs` | Low | AVTransport and RenderingControl are well covered; GroupManagement is reached only indirectly |

---

## 15. Future Considerations

### 15.1 Planned Enhancements

| Enhancement | Priority | Rationale | Dependencies |
|-------------|----------|-----------|--------------|
| `Position` in the prelude | P2 | It is already a handle on `Speaker`; the prelude lags the surface | — |
| Explicit `refresh()` on `SonosSystem` | P1 | Adding a speaker mid-session currently depends on a lookup miss | — |
| Concurrent topology prefetch | P2 | Bounds the worst case in §14.2 | — |
| Async variant | P2 | Lets the SDK be used from an async application without `spawn_blocking` | An async transport in `sonos-api` |
| Playlists | P2 | The last ContentDirectory list | `browse_children` and `DidlObject`, already in `sonos-api` |

### 15.2 Open Questions

- [ ] **Should `fetch()` fall back to the cached value on a network error?** It currently returns
      the error. Returning stale data silently would be worse for a caller that asked for
      freshness, but a `fetch_or_cached()` might be worth having explicitly.
- [ ] **Should property handles carry `set()`?** Commands live on `Speaker` and `Group` today
      (§4.1). A `volume.set(35)` would read well, but several commands map to no property at all,
      so the two surfaces would not be symmetric.
- [ ] **Should the discovery cache record topology as well as devices?** It would remove the
      topology poll from warm starts, at the cost of a staleness class that is harder to detect
      than a missing speaker.

---

## Appendix

### A. Glossary

| Term | Definition |
|------|------------|
| Property handle | `PropertyHandle<P>` or `GroupPropertyHandle<P>` — a field on `Speaker`/`Group` carrying `get`/`fetch`/`watch` for one property |
| DOM-like API | Properties accessed as fields rather than through a generic getter |
| `WatchHandle` | RAII lease on a subscription that also reads the property live (§4.3) |
| Watch mode | Whether a watch is served by UPnP events, by polling, or by the cache alone |
| Grace period | The 50 ms window after the last `WatchHandle` for an `(ip, service)` drops, during which the subscription survives and can be reclaimed |
| Coordinator | The speaker that owns playback state for its group |
| Satellite | A speaker marked `Invisible="1"` in topology — a home-theater surround or sub |
| `ChangeIterator` | Blocking per-subscriber iterator over `ChangeEvent`; each `system.iter()` returns an independent one that receives every event |
| Offline system | A `SonosSystem` built by a `test-support` constructor, with both network paths closed (§8.5) |

### B. References

- [sonos-state specification](sonos-state.md) — the cache, the change stream, coordinator
  resolution and write ordering
- [sonos-api specification](sonos-api.md) — UPnP operations and SOAP execution
- [sonos-events specification](sonos-events.md) — subscription reference counting, the grace
  period, the callback server and address selection, and the polling fallback
- [sonos-discovery specification](sonos-discovery.md) — SSDP discovery
- [docs/STATUS.md](../STATUS.md) — per-service implementation status across the layers
