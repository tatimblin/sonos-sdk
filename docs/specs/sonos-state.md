# sonos-state Specification

---

## 1. Purpose & Motivation

### 1.1 Problem Statement

`sonos-state` is the cache-and-notify layer between raw UPnP events and the DOM-like
`sonos-sdk` surface. Without it, every consumer would have to solve the same four problems:

1. **Events are stringly-typed XML deltas.** A UPnP `LastChange` payload carries whatever
   happened to change, as strings, in service-specific shapes. Somebody must turn
   `master_volume: Some("42")` into a typed `Volume(42)`.

2. **Events are addressed by IP, state is addressed by identity.** Speakers arrive over the
   wire as an `IpAddr`; applications think in terms of a speaker's stable UUID. DHCP can move
   a speaker's IP mid-session, so the mapping is not a one-time setup step.

3. **Group semantics do not match subscription semantics.** For `PerCoordinator` services
   (AVTransport, GroupRenderingControl, GroupManagement) only the coordinator holds real
   values; a group member's own events carry empty defaults. Naively storing every event
   overwrites good coordinator data with junk from members.

4. **Sync consumers need to know *that* something changed.** The SDK's target consumer is a
   blocking TUI render loop. It does not want an async stream per property; it wants one
   blocking "something you care about moved" channel it can drain per frame.

The design answer to (4) shapes the whole crate: **`ChangeEvent` carries the value it
announces.** It is `{speaker_id, change: PropertyChange, source, timestamp}`, where
`PropertyChange` is the same typed enum the decoder already produces.

Carrying the value is what makes a queued backlog observable. A consumer draining three queued
events sees every value the property passed through; reading the store per event would instead
show whatever the store holds *now*, so a `Playing -> Transitioning -> Playing` burst would read
as `Playing` three times and the intermediate state would be unrecoverable. It also saves one
store lock per event per watcher.

Reusing `PropertyChange` rather than a parallel value type keeps the channel a single
non-generic type: the enum is closed over the 12 decodable properties (`src/decoder.rs:59`), so
`ChangeEvent` stays concrete no matter how many watchers or property types exist.
`property_key()` and `service()` are derived from the payload rather than stored beside it, so
they cannot drift from the value.

The store is the right source for a *full repaint* — a dashboard redrawing every field wants
current state, not one property's history. Both readings are available: the event is
authoritative for "what changed", the store for "what is true now".

### 1.2 Design Goals

| Priority | Goal | Rationale |
|----------|------|-----------|
| P0 | Fully synchronous public API | The SDK is sync-first; `sonos-state` must be usable from a blocking render loop with no runtime handle and no `.await` |
| P0 | Value-carrying change notifications | A consumer draining a backlog observes every value the property passed through, with no store lock per event |
| P0 | Monotonically ordered writes | A slow `fetch()` response must not overwrite a newer event-derived value; writes are ordered by *observation* time, not arrival time |
| P0 | Type-safe typed properties | `Property::KEY` + `SonosProperty::{SCOPE, SERVICE}` associate a property with its storage location and UPnP service at compile time |
| P0 | Coordinator-correct reads and writes | Group members must observe the coordinator's playback state without duplicating it in the store |
| P1 | Notify only what is watched | The `watched` set gates emission, so an unwatched property updates the cache silently instead of waking the consumer |
| P1 | Lazy event plumbing | Nothing subscribes and no thread spawns until the first `watch()`; a fetch-only application pays no event cost |
| P1 | Non-poisoning locks | `parking_lot::RwLock` keeps a panic in one consumer from poisoning shared state for the rest |

### 1.3 Non-Goals

- **Device control.** No SOAP writes originate here. `sonos-sdk` performs the write, then
  calls `set_property()` so the cache reflects it immediately instead of waiting for an event.
- **Subscription lifecycle.** Ref counting, grace periods, renewal, and polling fallback all
  live in `sonos-events`. This crate only says *which* service it needs, starts the event
  manager (`start_events`), and holds the `WatchGuard` indirectly through the SDK handle.
- **Discovery.** `sonos-discovery::Device` values arrive via `add_devices()`.
- **Persistence.** State is in-memory only, for the life of the `StateManager`.
- **Per-property async streams.** There is no `watch_property()` returning a future or a
  channel receiver. The single `ChangeIterator` is the notification surface.

### 1.4 Success Criteria

- [x] Every public method on `StateManager` is synchronous
- [x] `ChangeEvent` carries the new value as a typed `PropertyChange`
- [x] A queued `Playing -> Transitioning -> Playing` burst is fully observable through `iter()`
- [x] A `fetch()` observed before a stored event is rejected rather than applied
- [x] Unwatched property updates mutate the cache without emitting an event
- [x] Setting a property to its existing value emits nothing (`PropertyBag::set` returns `WriteOutcome::Unchanged`)
- [x] `PerCoordinator` events from non-coordinators are held, not stored, and applied only if the speaker becomes a coordinator within 5 s
- [x] A speaker that becomes or stops being a coordinator forgets its coordinator-owned values and counters
- [x] Group members watching a coordinator-owned property are notified without copying data
- [x] `set_property()` writes to the bag `get_property()` reads from, for every property
- [x] A watched coordinator-owned value is reported when a regroup changes what it reads
- [x] Coordinator-owned watches follow regroups with no `group_membership` watch, and open no `group_membership` events
- [x] Releasing one watcher of a property leaves the others watching and receiving
- [x] Topology-driven IP changes update both the store and the reverse IP map

---

## 2. Architecture

### 2.1 High-Level Design

```
                          +---------------------------------+
                          |            sonos-sdk            |
                          |  speaker.volume.watch()         |
                          |  speaker.volume.get()           |
                          |  system.iter()                  |
                          +----------------+----------------+
                                           |
       register_watch / get_property / set_property / iter
                                           v
+----------------------------------------------------------------------------+
|                      StateManager  (src/state.rs:634)                       |
|                                                                            |
|  store:         Arc<parking_lot::RwLock<StateStore>>                        |
|  watched:       Arc<RwLock<WatchCounts>>   (refcounted, see 4.2)           |
|  ip_to_speaker: Arc<RwLock<HashMap<IpAddr, SpeakerId>>>                     |
|  fanout:        Arc<EventFanout>           ---------------+                 |
|  event_manager: OnceLock<Arc<SonosEventManager>>          |                 |
|  event_init:    OnceLock<EventInitFn>                     |                 |
|  key_to_service / refresh / _worker                       |                 |
+---------------------------------+-------------------------+-----------------+
                 |                                         |
     read/write  |               EventFanout (src/iter.rs:82) clones each
                 |               event into one mpsc queue per subscriber
                 v                                         |
+----------------------------------------+                 v
| StateStore        (src/state.rs:350)   |   ChangeIterator (src/iter.rs:173)
|  speakers / ip_to_speaker              |                 |
|  speaker_props: HashMap<SpeakerId, Bag>|                 | blocking recv()
|  group_props:   HashMap<GroupId, Bag>  |                 |
|  speaker_to_group / home_theaters      |                 |
|  PropertyBag = HashMap<TypeId, Box<Any>>  (:545)         |
+--------------------+-------------------+                 |
                     ^                                     |
     apply() + emit  |                                     |
+--------------------+-------------------------------------+------------------+
|            event worker thread  (src/event_worker.rs:32, std::thread)        |
|  run_event_loop (:82): for event in the receiver from SonosEventManager::new() <-block  |
|    each event body wrapped in catch_unwind (:92) -> a panic skips one event  |
|    ZoneGroupTopology -> decode_topology_event -> apply_topology_changes      |
|    otherwise         -> ip_to_speaker -> coordinator gate -> decode_event    |
|                      -> PropertyChange::apply -> maybe emit ChangeEvent      |
+----------------------------------------------------------------------------+
                     ^
                     |  EnrichedEvent
+----------------------------------------------------------------------------+
|   sonos-events: subscriptions, callback server, polling fallback (1 thread)  |
+----------------------------------------------------------------------------+
```

**Design Rationale**: the crate is a cache plus a notification stream, and the two are
deliberately separate. `StateStore` is the only thing that holds current values; the fan-out
carries change notifications. That split is why the whole API can be sync — there is no need
for a per-property broadcast primitive and no generic parameter leaks into the channel type,
because `ChangeEvent` is one concrete type.

`parking_lot::RwLock` guards the store rather than `std::sync::RwLock` because a panic in a
consumer thread must not poison state the render loop still needs.

### 2.2 Module Structure

```
src/
+-- lib.rs            # Public surface and root re-exports (no prelude; the SDK has one)
+-- state.rs          # StateManager, StateStore, PropertyBag, ChangeEvent,
|                     #   WriteStamp/WriteOutcome, WatchCounts,
|                     #   StateWatchRegistry
+-- event_worker.rs   # spawn_state_event_worker: the std::thread event loop
+-- coordinator_watch.rs # CoordinatorWatch: a PerCoordinator watch that follows
|                     #   its speaker's (or group's) coordinator across regroups
+-- decoder.rs        # PropertyChange enum + per-service decode functions
+-- diagnostic.rs     # RawVariable + the generic NOTIFY body reader for diagnostics
+-- replication_filter.rs # drops DeviceProperties NOTIFYs that only bump the
|                     #   household-wide settings counters
+-- iter.rs           # EventFanout, ChangeIterator, TryIter, TimeoutIter
+-- property.rs       # Property, Scope, SonosProperty, the 13 property types + GroupInfo
+-- model/            # SpeakerId/GroupId re-exports, SpeakerInfo
|   +-- mod.rs
|   +-- id_types.rs
|   +-- speaker.rs
+-- error.rs          # StateError, Result
```

| Module | Responsibility | Visibility |
|--------|---------------|------------|
| `state` | Manager, store, type-erased bags, watch registry | `pub` |
| `event_worker` | Background thread draining the event manager | `pub(crate)` (`src/lib.rs:71`) |
| `coordinator_watch` | `CoordinatorWatches`, the registry of live `CoordinatorWatch`es that the event worker moves after a topology change | private (`CoordinatorWatch` re-exported) |
| `decoder` | `EnrichedEvent` -> `Vec<PropertyChange>` (`decode_event` is `pub(crate)`; `decode_topology_event` and `parse_track_metadata` are `pub` for the SDK's polling and `fetch()` paths) | `pub` |
| `diagnostic` | `RawVariable`; `raw_variables` reads every variable out of a NOTIFY body, whatever the service | private (`RawVariable` re-exported) |
| `replication_filter` | `ReplicationFilter`: tells the event worker to drop a DeviceProperties NOTIFY whose only change is `SettingsReplicationState` | private |
| `iter` | Per-subscriber fan-out; blocking / try / timeout iteration over `ChangeEvent` | `pub` (`EventFanout` is `pub(crate)`) |
| `property` | `Scope`, `SonosProperty`, built-in property types | `pub` |
| `model` | Identity and static device metadata | `pub` |
| `error` | Error types | `pub` |

### 2.3 Key Types

#### `StateManager` (`src/state.rs:634`)

```rust
pub struct StateManager {
    store: Arc<RwLock<StateStore>>,                               // parking_lot
    watched: Arc<RwLock<WatchCounts>>,                            // refcounted, 4.2
    ip_to_speaker: Arc<RwLock<HashMap<IpAddr, SpeakerId>>>,
    event_manager: OnceLock<Arc<SonosEventManager>>,
    fanout: Arc<EventFanout>,                                     // src/state.rs:661
    _worker: Mutex<Option<JoinHandle<()>>>,                       // std::sync::Mutex
    key_to_service: Arc<RwLock<HashMap<&'static str, Service>>>,
    refresh: Arc<OnceLock<RefreshFn>>,                            // sonos-sdk installs it
    deliveries: Arc<RwLock<Deliveries>>,                         // HashMap<(IpAddr, Service), Delivery>
    event_init: OnceLock<EventInitFn>,
}
```

**Purpose**: the single sync entry point. Owns the cache, the watched set, and the
subscriber fan-out.

**Why `OnceLock` for `event_manager` and `event_init`**: live events are opt-in and expensive
(subscriptions, a callback HTTP server, a thread). A fetch-only application should pay none of
that. `event_init` (`src/state.rs:54`) is a closure installed by the SDK;
`PropertyHandle::watch()` calls it on the first watch (`sonos-sdk/src/property/handles.rs:472`),
and it calls `start_events()` (`src/state.rs:1240`). `start_events` creates the
`SonosEventManager` itself, inside `OnceLock::get_or_init`, so the manager is built at most once
however many first `watch()` calls race; only the call that created it then installs
`StateWatchRegistry`, takes the event receiver and spawns the worker. Later calls are no-ops. No
caller-side lock is needed, and because this `StateManager` built the manager, its receiver is
always still there to take.

**Why `fanout` is an `Arc<EventFanout>` and not a channel pair**: the event worker thread
holds its own `Arc` to the fan-out, the store and the watched set, so it can publish without a
reference to `StateManager`. Every `iter()` registers a **new subscriber with its own queue**
(4.1b), so concurrent iterators each receive every event rather than competing over one
receiver. `StateManager` is not `Clone`; the SDK shares it as an `Arc<StateManager>`.

**Why `deliveries`**: `sonos-events` falls back to polling a subscription whose NOTIFYs cannot
arrive (no first NOTIFY within 15 s, a failed SUBSCRIBE, or a device that already missed a
first NOTIFY), and returns to events when one arrives, without telling anyone. The event worker records each
event's `EventSource` against its `(ip, service)` — `Delivery::Poll` for `PollingDetection`,
`Delivery::Notify` for `UPnPNotification` — before any filtering, since a polled update nobody watches is still
evidence of the fallback. It records only while the subscription is live
(`is_live`: a `WatchGuard` still holds one of the service's properties on that
speaker), checked under the `deliveries` write lock. Each guard releases its hold as it drops,
and `StateWatchRegistry::subscription_ended` then removes the pair, so a later subscription
starts as events, and an event already queued or routed when the subscription ended cannot put
the pair back (it would
otherwise keep a speaker's own topology view counting as live after it stopped). `is_polling(ip, service)` reads the mode; the
SDK's `WatchHandle::mode()` is its consumer. `is_notified(ip, service)` is its opposite for a
live pair (latest update by NOTIFY); `Speaker::set_play_mode` trusts `ValidPlayModes` only then. The topology flow (3.2) reads presence alone: an
`(ip, ZoneGroupTopology)` entry means that speaker's own topology view is arriving.

**Invariants**:
- Every speaker in `store.speakers` has a matching `ip_to_speaker` entry, maintained on
  `add_devices()` (`src/state.rs:799`), `update_speaker_ip()` (`:861`), and topology IP updates
- `_worker` holds at most one thread; the thread exits when the event manager's receiver ends
- The worker thread holds the event receiver, never the `SonosEventManager`. The `OnceLock` in
  `StateManager` is the manager's only lasting owner, so dropping the `StateManager` drops the
  manager. Its final unsubscribes are queued, the event channel closes, and this thread exits

#### `StateWatchRegistry` (`src/state.rs:709`)

```rust
struct StateWatchRegistry {
    watched: Arc<RwLock<WatchCounts>>,
    ip_to_speaker: Arc<RwLock<HashMap<IpAddr, SpeakerId>>>,
    key_to_service: Arc<RwLock<HashMap<&'static str, Service>>>,
    deliveries: Arc<RwLock<Deliveries>>,
}
```

**Purpose**: implements `sonos_events::WatchRegistry` (`sonos-events/src/manager.rs`) so the
event manager can add and remove watches without depending on `sonos-state`.

**Why it is not `StateManager` itself**: the registry is handed to `sonos-events`, which
must not depend on `sonos-state`. Keeping it a separate struct holding only the `Arc`-shared
fields it needs keeps that dependency edge one-way and keeps the store, the worker handle and
the fan-out out of reach of the event manager. `key_to_service` exists so
`is_live` (`src/state.rs:942`) can reverse a `Service` back into the property keys that
belong to it.

#### `StateStore` (`src/state.rs:350`)

```rust
pub(crate) struct StateStore {
    pub(crate) speakers: HashMap<SpeakerId, SpeakerInfo>,
    pub(crate) ip_to_speaker: HashMap<IpAddr, SpeakerId>,
    pub(crate) speaker_props: HashMap<SpeakerId, PropertyBag>,
    pub(crate) groups: HashMap<GroupId, GroupInfo>,
    pub(crate) group_props: HashMap<GroupId, PropertyBag>,
    pub(crate) speaker_to_group: HashMap<SpeakerId, GroupId>,
    pub(crate) home_theaters: HashMap<SpeakerId, Vec<SatelliteMember>>,
    pub(crate) invisible_members: HashSet<SpeakerId>,
    counters: HashMap<(SpeakerId, &'static str), u32>,
}
```

**Purpose**: plain in-memory cache. No channels, no reactivity — reactivity is the manager's
fan-out. The type and everything on it are crate-private; nothing here is public API. The set
of satellite IDs is not stored separately: `get_satellite_ids()` derives it from
`home_theaters`, so the two cannot disagree. `invisible_members` holds the group members
topology marks `Invisible="1"` (a stereo pair's second speaker); `get_invisible_member_ids()`
reads it and `set_invisible_members()` and each applied topology event replace it.

**Key method — `get_resolved<P>()` (`src/state.rs:448`)**: if `P::SERVICE.scope()` is
`PerCoordinator` *and* `P::SCOPE == Scope::Speaker`, the read is redirected to the
coordinator's bag via `resolve_coordinator()` (`:431`). This is how a group member reports the
group's playback state without any data being copied into its own bag. Group-*scoped*
properties are excluded from that redirect because they already live in `group_props`.
`resolve_write_target()` (`:462`) applies the identical rule to writes, so a write lands where
the matching read looks.

**System scope**: a `Scope::System` property (`Alarms`, `Favorites`, `Playlists`, `SoftwareUpdate`) is household-wide, so the store keeps one
copy in `system_props`, a single `PropertyBag`. `get_resolved()` and `set()` route it there
whatever the speaker id: written through one speaker, it reads the same through every other.
Watches and change events stay keyed on `(speaker, key)`: the SDK watches a system property
through one chosen speaker, and a change emits on the speaker the write named.
`SoftwareUpdate` is the exception: every speaker's ZoneGroupTopology view carries it and any of
them can arrive first, so `apply_software_update` emits a change on every speaker that watches
it.

**Key methods — `record_counter()` / `forget_counter()`**: `counters` holds the last value of
each change counter a speaker's events carry (`SleepTimerGeneration`), keyed by the property
it stands for. `record_counter()` stores a value and returns whether it moved (a first value
counts as moved), which is how a `Trigger::Counter` row tells a new value from a repeat (§3.1
step 9). `forget_counter()`, reached through the public `StateManager::refresh_failed()`,
drops the value so the next one recorded counts as moved again.

**Invariants**:
- Every `member_id` of a group in `groups` has a `speaker_to_group` entry (`add_group`, `:401`)
- `clear_groups()` (`:421`) clears `groups`, `group_props`, and `speaker_to_group` together,
  so no mapping outlives its group

#### `PropertyBag` (`src/state.rs:545`)

```rust
pub(crate) struct PropertyBag {
    values: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
    stamps: HashMap<TypeId, WriteStamp>,
    keyed: HashMap<&'static str, Keyed>, // type_id, to_change, coordinator_owned
}
```

`keyed` lets the event worker read a stored value back by property key as a `PropertyChange`
(`resolved_coordinator_owned`, `group_change`) without naming its type.

**Purpose**: heterogeneous storage keyed by `TypeId::of::<P>()`, so adding a property type
requires no change to the store. The parallel `stamps` map records when each value was
*observed*, which is what makes write ordering possible without widening the value type.

**Why `set` returns `WriteOutcome` (`:578`)**: three outcomes matter and a boolean can only
express two. `set` first rejects a write whose observation is older than the stored stamp
(`Stale`), then compares against the current value (`Unchanged`), and only otherwise reports
`Changed`. Every emission path is gated on `Changed`, which is what keeps UPnP's habit of
re-sending identical `LastChange` payloads from waking the consumer. A `Stale` write leaves both
the value and the stamp untouched; an `Unchanged` write still records the stamp (`:603`),
because that observation is the most recent one and later writes must order against it.

#### `ChangeEvent` (`src/state.rs`)

```rust
pub struct ChangeEvent {
    pub speaker_id: SpeakerId,
    pub change: PropertyChange,   // the new value, typed
    pub source: ChangeSource,     // Event | LocalAction | Fetch
    pub timestamp: Instant,       // when the value was *observed*
}

impl ChangeEvent {
    pub fn property_key(&self) -> &'static str;  // derived from `change`
    pub fn service(&self) -> Service;            // derived from `change`
}
```

**Purpose**: announce *and deliver* a change. `change` is the payload; `property_key()` and
`service()` are derived from it rather than stored, so the label cannot disagree with the value.
`source` lets a consumer distinguish a device report from this process's own optimistic write.

`timestamp` is the observation instant, not the send instant — the same `WriteStamp` that
ordered the write (see below), so an event and its store entry always agree.

#### `ChangeSource` / `WriteStamp` / `WriteOutcome` (`src/state.rs`)

```rust
pub enum ChangeSource { Event, LocalAction, Fetch }   // authority, descending

pub struct WriteStamp {
    pub observed_at: Instant,   // when the observation was made, NOT when written
    pub source: ChangeSource,
}

pub enum WriteOutcome { Changed, Unchanged, Stale }
```

**Purpose**: order writes by when the underlying observation happened. The distinction is
load-bearing for `fetch()`: it reads the device at *request* time but calls `set_property` at
*response* time, a gap of up to hundreds of milliseconds. Stamped at write time it would always
look newest and would clobber any event that arrived while it was in flight — the visible bug
being a speaker snapping back to its previous volume a moment after changing.

`PropertyBag::set` therefore checks staleness *before* comparing values, so a rejected write
neither changes the value nor advances the stamp. The stamp *is* recorded on an `Unchanged`
write, because that observation is still the most recent one and later writes must order against
it.

`WriteOutcome` exists because once writes are ordered, "the value differs" and "the write was
allowed" are separate questions. Only `Changed` emits a notification; `WriteOutcome::changed()`
(`src/state.rs:174`) is the predicate every emission path uses.

#### `Property` / `SonosProperty` (`src/property.rs:25`, `:68`)

```rust
pub trait Property: Clone + Send + Sync + PartialEq + 'static {
    const KEY: &'static str;    // src/property.rs:30
}

pub trait SonosProperty: Property {
    const SCOPE: Scope;                                  // src/property.rs:70
    const SERVICE: Service;                              // src/property.rs:76
    fn to_change(&self) -> Option<PropertyChange> { None }  // src/property.rs:92
}
```

**Purpose**: `KEY` is the domain-agnostic identifier; `SCOPE` (`Speaker | Group | System`,
`src/property.rs:54`) and `SERVICE` are the Sonos-specific additions. `SERVICE` is what lets
`watch()` know which UPnP service to subscribe to from the property type alone, with no lookup
table to keep in sync. `to_change()` converts a value back into the `PropertyChange` that
`ChangeEvent` carries; it defaults to `None`, and a property that does not override it cannot
be announced — `maybe_emit_change()` (`src/state.rs:1098`) warns and drops the notification.

Every built-in property implements `SonosProperty` (`src/property.rs`) and overrides
`to_change()`. AVTransport events carry only `SleepTimerGeneration` for `SleepTimer`, never the
remaining time: the decoder turns generation `0` into `SleepTimer::off()`, and any other
generation is a `Trigger::Counter` refresh (§3.1 step 9). A timer that runs out sends no event,
so `remaining_ms` stays the last fetched snapshot until something reads or sets it again.
`CurrentTrack.duration_ms` is `CurrentTrackDuration` (events) or `TrackDuration`
(`GetPositionInfo`), `None` for `""`/`NOT_IMPLEMENTED` (streams, Spotify Connect, a group
member's own copy) and `0:00:00` (nothing loaded). It rides on `CurrentTrack`, not `Position`:
events never carry `RelTime`, so an event `Position` would pair the old track's playhead with
the new track's length until the refresh worker's fetch; the decoder emits `Position` only when
`RelTime` is present (polls). `CurrentTrack.uri` is `None` for an empty `CurrentTrackURI`
(nothing loaded), as the fetch reads it.

A poll and a NOTIFY of the same AVTransport state decode to the same `PropertyChange`s, apart
from the event-only `AlarmRunning`, `SnoozeRunning`, `ValidPlayModes` and `NextTrack` (no
action returns them, so a poll leaves the evented value standing) and the poll-only
`Position`. `decoder::av_transport_parity` checks this against three live captures
(`src/fixtures/av_transport/`): Spotify Connect playing, Spotify Connect paused (whose title is
a single space, read as no title) and nothing loaded. A new AVTransport property must be listed
there as shared, event-only or poll-only.
`TransportStatus` is `Ok`, `ErrorOccurred`, or `Other(String)` for any other value of
`TransportStatus` (events) and `CurrentTransportStatus` (`GetTransportInfo`); it is
coordinator-owned like `PlaybackState` and in `COORDINATOR_OWNED`.
`TransportActions` keeps every token of `CurrentTransportActions`, known or not, and its
`can_*()` accessors match case-insensitively; the coordinator sends it only when it changes.
`ValidPlayModes` does the same for `CurrentValidPlayModes` (`SHUFFLE`, `REPEAT`, `REPEATONE`,
`CROSSFADE`; empty on Spotify Connect), and `allows(PlayMode)` says whether a mode's shuffle and
repeat are both allowed (`Normal` always is). No action returns it, so it is event-only; it is
coordinator-owned but not in `COORDINATOR_OWNED`, because there is nothing to fetch.
`NextTrack` is the same for `NextTrackURI` and `NextTrackMetaData` (DIDL-Lite, read with the
`CurrentTrack` parser): the fields of `CurrentTrack` except `duration_ms`, in its own type
because the store keeps one value per type, with an empty URI read as `None` (`is_empty()`: no next track). Every
AVTransport NOTIFY carries it, no action returns it, and it is coordinator-owned but not in
`COORDINATOR_OWNED`.
`AlarmRunning` and `SnoozeRunning` are AVTransport's `AlarmRunning` and `SnoozeRunning`
(`0`/`1`), two types because a later NOTIFY carries only the one that changed. Every NOTIFY
carries both and no action returns them (`GetRunningAlarmProperties` fails with UPnP error 800
when no alarm runs), so they are event-only, coordinator-owned and not in `COORDINATOR_OWNED`.
`MicEnabled` is DeviceProperties' `MicEnabled` (`0`/`1`), per speaker and event-only: no action
returns it. Only a speaker with a microphone sends it; on one without, the value stays absent,
because the topology's `MicEnabled` attribute says `0` for every speaker and cannot tell
"no microphone" from "off".
`OpticalConnected` and `IrRepeater` are HTControl's `TOSLinkConnected` (`0`/`1`) and
`IRRepeaterState` (`On`/`Off`/`Disabled`; anything else reads as `Disabled`), per speaker. Only
home-theater speakers serve HTControl. `OpticalConnected` is event-only (no action returns it)
and reports the optical input only, not an HDMI one. `LedFeedback` is HTControl's
`LEDFeedbackState` (`On`/`Off`), per speaker. It is never decoded from an event: a change sends
no NOTIFY, so only a fetch or a local `set()` writes it, and it has no `REFRESH_TRIGGERS` row.
`LineInConnected` and `LineInLevel` are AudioIn's `LineInConnected` (`0`/`1`) and
`LeftLineInLevel`/`RightLineInLevel` (one value, `{ left, right }`), per speaker. Only speakers
with a line-in serve AudioIn. `LineInConnected` is event-only (no action returns it) and says a
cable is plugged in, not that the line-in is playing.
`MediaSource` is the transport URI (`AVTransportURI`, `""` when nothing is loaded) with the
`dc:title` of its metadata (`AVTransportURIMetaData`); both arrive in the same NOTIFY when the
source changes, and the decoder emits it only for an event carrying the URI. A group member
reports `x-rincon:{coordinator}` for itself, so it is coordinator-owned like `TransportActions`.
`QueuePosition` is `CurrentTrack` (the current track's 1-based number, `0` for none) with
`NumberOfTracks`; every NOTIFY carries both, and the decoder emits it only when both are present.
They count the transport's media, so they are the queue's only while the group plays it: a
member and Spotify Connect report 1 of 1, nothing loaded 0 of 0. It is coordinator-owned and in
`COORDINATOR_OWNED`. `Queue` is the tracks of `Q:0` (`QueueItem`s: 1-based position, title,
artist, album, album art, URI, duration) with the container's `UpdateID`, built by
`Queue::from_didl` from sonos-api's `DidlObject`s. Its service is `Service::Queue`, which is
per-coordinator, so it is coordinator-owned and in `COORDINATOR_OWNED`: a group plays its
coordinator's queue, and a member's own `Q:0` is not it (live: members of a 224-track group
held 0 tracks, or a stale copy). No event carries the tracks; every change carries the whole
list.

**Lists are shared, not copied**: `Queue`, `Favorites`, `Playlists` and `Alarms` keep their
items in an `Arc<[T]>`, so a clone is one reference-count bump. The store's copy, the
`PropertyChange` each reader's event carries, every subscriber's copy of that event and every
`get_property()` all point at the one list `Browse` or `ListAlarms` built. Measured with a
counting allocator, writing a 229-track queue (about 96 KB of strings) with 16 iterators
allocated 1.8 MB in 20,667 allocations when each held a `Vec`, and 39 allocations with no
per-track copies once shared; `get_property()` fell from 1,147 allocations to 1. The fields
are private, so `iter()`, `len()` and `is_empty()` are the whole API either way.

`Topology` is not a property: it is the plain data type `initialize()` takes and unpacks
into the speaker and group maps, so nothing stores it whole. `GroupInfo` is a plain data type
carried inside it. `PlaybackSource` is likewise a plain enum: `PlaybackSource::from_uri` classifies a
URI by scheme (group follower, queue, TV, line-in, AirPlay/Connect, stream, track);
`CurrentTrack::source()` applies it to the track URI and `MediaSource::source()` to the
transport URI. Constructors clamp: `Volume::new` caps at 100 (:119), `Bass`/`Treble::new` clamp to
±10 (:173, :200), `GroupVolume::new` caps at 100 (:258).

---

## 3. Code Flow

### 3.1 Primary Flow: an event becomes a notification

```
SonosEventManager::new() (receiver) sonos-events/src/manager.rs
        |  EnrichedEvent (blocking)
        v
run_event_loop                     src/event_worker.rs:82
        |  catch_unwind per event -> panic logs at error! and skips one event
        |  ReplicationFilter: a DeviceProperties NOTIFY that only bumps
        |  SettingsReplicationState is dropped here
        v
handle_event                       src/event_worker.rs:118
        |
        +-- EventData::ZoneGroupTopology? --> 3.2
        |
        +-- ip_to_speaker lookup                    src/event_worker.rs:161
        |     miss -> debug + skip
        |
        +-- PerCoordinator + not coordinator?       src/event_worker.rs:192
        |     yes -> hold the latest per service, skip (member events carry
        |            empty defaults; see 3.2 for when a held event is applied)
        |
        +-- decode_event()                          src/decoder.rs:197
        |     -> Vec<PropertyChange>
        |
        +-- apply_property_change() per change      src/event_worker.rs:450
        |     PropertyChange::apply(stamp) -> WriteOutcome   src/decoder.rs:82
        |     outcome.changed() && watched -> fanout.send(ChangeEvent { change, .. })
        |
        +-- PerCoordinator? notify_group_members()   src/event_worker.rs:419
              for the changes that changed, emits ChangeEvents carrying the
              coordinator's value; the store
              still holds one copy, in the coordinator's bag
                              |
                              v  one cloned event per subscriber queue
        ChangeIterator::recv()                       src/iter.rs:207
                              |
        consumer re-reads get_property::<P>()        src/state.rs:907
                              -> get_resolved()      src/state.rs:448
```

**Step-by-step**:

1. **Blocking drain** (`src/event_worker.rs:82`): a plain `std::thread` iterates
   the receiver `SonosEventManager::new()` returns. No tokio runtime is created or required by this crate;
   the one that produces the events lives on `sonos-events`' worker thread.
2. **Panic containment** (`src/event_worker.rs:92`): the body for each event runs inside
   `std::panic::catch_unwind`. See 4.6 for why this exists and why it is sound.
3. **Identity resolution** (`src/event_worker.rs:161`): the event's `speaker_ip` is mapped
   through `ip_to_speaker`. An unknown IP is logged and skipped rather than guessed at.
4. **Coordinator gate** (`src/event_worker.rs:192`): for `PerCoordinator` services
   (`sonos-api/src/service.rs:133`), events from non-coordinators are not applied. The latest
   one per `(speaker, service)` is kept in `StateStore::held` in case the speaker is leaving
   its group (see 3.2, "A speaker that becomes or stops being a coordinator"). With no group
   data yet, the speaker is treated as its own coordinator — the safe default for a
   standalone speaker — and that fallback is logged at `debug` (`:204`), because it is also
   what an incomplete topology looks like and it silently promotes every member to
   coordinator.
5. **Decode** (`src/decoder.rs:255`): dispatches on `EventData` to
   `decode_rendering_control` (:275), `decode_av_transport` (:369), or
   `decode_group_rendering_control` (:444). `GroupManagement` decodes to an empty vec — it is
   action-only and surfaces its effects through topology events instead. `DeviceProperties`
   goes to `decode_device_properties`, which decodes the status light and button lock only
   from a poll: no NOTIFY carries them, so the refresh step (9) fetches them instead. It
   decodes `MicEnabled` only from a NOTIFY: every NOTIFY repeats it, and the store's dedup
   keeps a repeat from emitting; a speaker without a microphone leaves it out and a poll
   never carries it (no action returns it), so neither decodes to a value. Its other
   variables reach consumers only as diagnostics (4.7).
   `AlarmClock` decodes to an empty vec: its events never carry the alarm list, only
   `AlarmListVersion`, which step 9 reads to refetch `Alarms`. `HTControl` goes to
   `decode_ht_control`: every NOTIFY carries both `TOSLinkConnected` and `IRRepeaterState`,
   and the store's dedup keeps a repeat from emitting; a poll carries only the IR repeater.
   `ContentDirectory` decodes to an empty vec too: no list is evented, and step 9 reads
   `FavoritesUpdateID` to read `Favorites` again and `SavedQueuesUpdateID` to read
   `Playlists` again. `Favorites::from_didl` and `Playlists::from_didl` build the lists
   from sonos-api's `DidlObject`s, as `Queue::from_didl` builds the queue. `Queue` decodes
   to an empty vec as well: its events carry only the queue's version, which step 9 reads
   to read `Queue` again.
   `AudioIn` goes to `decode_audio_in`: a first NOTIFY carries the cable and both levels, a
   level change only the levels, and `LineInLevel` decodes only when both levels are present;
   a poll carries only the levels. `AudioInputName` and `Icon` are left to diagnostics.
   `ZoneGroupTopology`
   never reaches this step: the worker diverts it to 3.2 first. `EventData` is
   `#[non_exhaustive]`, so a wildcard arm decodes any other variant (a service added to
   sonos-events but not yet here) to an empty vec and logs it at `debug`. `TransportState` goes through
   `PlaybackState::from_transport_state`, the same mapping the SDK's `fetch()` uses: anything
   unrecognised becomes `Transitioning`, never `Stopped`.
6. **Apply** (`src/decoder.rs:184`): `PropertyChange::apply(.., stamp)` routes by scope —
   the 48 speaker-scoped variants to `store.set()`, the four system-scoped variants (`Alarms`,
   `Favorites`, `Playlists`, `SoftwareUpdate`) to `store.set()` too, which keeps one household
   copy, and the four group-scoped variants resolve
   `speaker_to_group` first and write to `store.set_group()`. A group-scoped change for a
   speaker with no group mapping returns `WriteOutcome::Unchanged` and is logged at `debug`
   (`log_unmapped_group_change`, `src/decoder.rs:284`) rather than dropped silently.
7. **Emit if watched** (`src/event_worker.rs:465`): only when `apply` reported
   `WriteOutcome::Changed` *and* `(speaker_id, key)` is in `watched`. Both conditions must hold.
8. **Fan out to members** (`src/event_worker.rs:419`): for `PerCoordinator` services,
   `resolve_group_members` (`:394`) returns the non-coordinator members (empty for a
   standalone speaker or a non-coordinator), and each watching member gets its own
   `ChangeEvent` carrying the coordinator's value, for exactly the changes whose `apply`
   reported `WriteOutcome::Changed`. Every NOTIFY repeats all its variables, so fanning out
   every decoded change told members again of values that had not moved. The *store* still
   holds one copy — the member's `get_property` resolves back to the coordinator's bag.
9. **Ask for stale values** (`refresh_targets`, `src/event_worker.rs`): some values never
   arrive in an event (`Position` has no `RelTime`). `REFRESH_TRIGGERS` gives each such
   property key a `Trigger`: `Change`, a decoded change that makes it stale; `Notify`, any
   event from a service, for a NOTIFY that names no changed variable (`StatusLight` and
   `ButtonLock` fire on every DeviceProperties event); or `Counter`, a change counter the event data carries
   (`SleepTimerGeneration`; for `Alarms`, the number after the last `:` of AlarmClock's
   `AlarmListVersion`, `<speaker that made the last edit>:<counter>`, which every edit of the
   household's alarms moves, whichever speaker made it; for `Favorites`, the number after the
   last `,` of ContentDirectory's `FavoritesUpdateID`, `<speaker that made the last
   edit>,<counter>`, likewise household-wide; for `Playlists`, the same from
   `SavedQueuesUpdateID`. A poll carries neither, so each falls back to the speaker's own
   `FV:2` or `SQ:` entry in `ContainerUpdateIDs`, which the poll fills from `Browse`
   (`household_list_version`); for `Queue`, the `UpdateID` of `QueueID` 0 in a Queue event,
   which every track added, removed or moved bumps, and which only the coordinator's events
   reach here because a member's PerCoordinator events are held at step 3; an event about
   `QueueID` 1 alone carries none). Every `Counter` row records the event's value in the store
   (`StateStore::record_counter`), watched or not, and fires only when the value moved and is
   not `0`. A coordinator sends the same generation twice within about 250 ms, and polling
   repeats it every poll, so comparing with the stored value is what keeps a repeat from
   costing a fetch; `0` means no timer, which the decoder already stored. Because the value is
   recorded before the fetch runs, `sonos-sdk` calls `StateManager::refresh_failed()` when a
   fetch fails or cannot start; that forgets the value, so the next event or poll carrying it
   fetches again instead of the property staying stale until the next set, change or cancel. For every row the event fires whose key is watched on the speaker
   (or, for a value members read from their coordinator, on a member of its group; the row's
   `reads_coordinator` is the store's own rule), the loop calls the `RefreshFn` hook (`StateManager::set_refresh`) with `(speaker, key)`. `sonos-sdk`
   installs the hook and runs the fetch on its own thread (sonos-sdk spec §4.7). A new row
   is the only change a property needs here.

### 3.2 Secondary Flow: topology replacement

`ZoneGroupTopology` is handled before the IP lookup (`src/event_worker.rs:146`) because it
describes every speaker at once rather than the one that sent it.

`decode_topology_event()` (`src/decoder.rs:355`) returns a `TopologyChanges`
(`src/decoder.rs:38`) carrying groups, per-speaker `GroupMembership`, each battery speaker's
`Battery` (parsed from the member's `MoreInfo`, present only when it has `BattPct`), each
member's `RoomName` (its `ZoneName`; satellites carry their main speaker's and are skipped),
each member's `SoftwareVersion` (satellites and members with no `SoftwareVersion` are skipped),
each member's `BondedSet` (from its `HTSatChanMapSet`, else its `ChannelMapSet`; standalone when
both are empty; satellites are skipped),
each group's `GroupName` keyed by its coordinator (`GroupName::from_zone_group`: the
coordinator's `ZoneName`, plus `+ N` for the other members not marked `Invisible`),
current IPs parsed out of each `location` URL (`extract_ip_from_location`, `:422`), each
main speaker's satellites (its `<Satellite>` elements marked `Invisible="1"`) with their roles
(`:391`), `invisible_members`: the `ZoneGroupMember`s marked `Invisible="1"`, the second
speaker of a stereo pair (those stay in their group's `member_ids`; sonos-sdk hides them), and
the household's `SoftwareUpdate` (`SoftwareUpdate::from_upnp` of `AvailableSoftwareUpdate`)
when the event carries that variable.

`handle_event` takes the `SoftwareUpdate` out first and stores it with `apply_software_update`,
before `apply_topology_changes`, because Sonos sends a NOTIFY carrying only that variable when
it alone changes, and such a NOTIFY has no groups. It is one household value, so it is not
filtered per view. `GetZoneGroupState` does not return it and the only action that does,
`CheckForUpdate`, asks Sonos to check for updates, so it is event-only: a poll leaves it alone.

Before applying, `handle_event` drops the per-member attributes (`Battery`, `RoomName`,
`SoftwareVersion`, `BondedSet`) that this view gives for any *other* speaker whose own
ZoneGroupTopology subscription is live and has delivered (`view_speaks_for`, via
`TopologyChanges::retain_member_values`). A `GroupName` is dropped the same way when the view
does not speak for the group's coordinator, because it is built from the coordinator's
`ZoneName`.

**Why `GroupName` is built rather than read**: Sonos sends the group name as the top-level
`ZoneGroupName` variable, but only in the coordinator's own view (members and satellites send
`''`), so reading it would need a subscription on every coordinator and a fetch through
`GetZoneGroupAttributes`, which sonos-api does not have. Every view carries `ZoneGroupState`,
from which the same string follows. Live on 2026-12-09 the built name equalled
`GetZoneGroupAttributes`' `CurrentZoneGroupName` on all three coordinators (`Bedroom + 3`,
`Basement`, `Office / Roam`), and the audit saw `Office / Roam + 1` while the Basement was
grouped with the Roam. Stereo-pair halves (`Invisible="1"` members) are not counted; no pair
exists in the test household, so that rule follows the Sonos app and a fixture.

**Why a member's own view wins**: every speaker's subscription delivers that speaker's own view
of the whole household, and the SDK holds one per speaker with a ZoneGroupTopology property
watched (`GroupMembership`, `Battery`, `RoomName`, `SoftwareVersion`, `BondedSet`), because the service is not per-coordinator. The views
disagree: for 26 minutes a Roam's own view gave its battery as 99% while every other speaker's
gave 100%. Applying every view to every speaker made the value depend on which NOTIFY came
last. The member's own view is the authority on its own attributes, so it wins when the SDK has
it; otherwise any view is used. Structure (groups, coordinators, memberships) is not filtered
and stays last-wins. A field added to `TopologyChanges` for a per-member attribute must be
filtered in `retain_member_values`.

`apply_topology_changes()` (`src/event_worker.rs:272`) then, under one write lock:
`clear_groups()`, re-add every group, `set` each `GroupMembership`, `Battery`, `RoomName`,
`SoftwareVersion` and `BondedSet`, and each group's `GroupName` (stored in the group's bag and
emitted on its coordinator, where a group watch holds its pair), while
recording which actually changed, apply IP changes, and replace `home_theaters`. It
releases the store lock before touching `ip_to_speaker` and before emitting, so the two
`RwLock`s are never held at once in that order.

**Why replace instead of diff**: a topology event is a full snapshot. Rebuilding is
straightforwardly correct; diffing would risk stale groups surviving a regrouping. The cost of
correctness is bounded — `GroupMembership`, `Battery`, `RoomName`, `SoftwareVersion`, `BondedSet` and `GroupName` emissions are still gated on real change
(`src/event_worker.rs:373`), so rebuilding does not spam the consumer.

**Why an empty snapshot is ignored** (`src/event_worker.rs:294`): "replace" is only correct
when the event actually carries a snapshot, and a `ZoneGroupTopology` NOTIFY does not have to.
Sonos sends topology events for other evented variables too — `AlarmRunSequence`,
`ThirdPartyMediaServersX`, and (observed on real hardware) a bare
`<VanishedDevices></VanishedDevices>` — and `ZoneGroupTopologyEvent::zone_groups()`
(`sonos-api/src/services/zone_group_topology/events.rs:260`) returns an empty `Vec` whenever
the `ZoneGroupState` variable is absent. Clearing on that would drop `groups`, `group_props`,
and `speaker_to_group` in response to an unrelated update, so `groups()` would report nothing
and coordinator resolution would fall back to "every speaker is its own coordinator" until the
next full snapshot arrived. `apply_topology_changes` therefore treats `changes.groups.is_empty()`
as a *partial* event: it logs at `debug` with the other field counts and returns without
touching the store. The cost is that a genuine "all groups dissolved" snapshot cannot be
expressed by an empty event — but Sonos never sends one, because a speaker that is playing
nothing is still its own single-member group.

**A speaker that becomes or stops being a coordinator**: the topology flips a speaker
between member and coordinator when it joins or leaves a group, or the group's coordinator
changes. `apply_topology_changes` compares each listed speaker's `resolve_coordinator` before
and after the rebuild, and for every speaker that flipped it calls
`StateStore::forget_coordinator_values` and forgets the counters of every `REFRESH_TRIGGERS`
row members read from their coordinator. The speaker's own copy of every coordinator-owned
value (the `PropertyBag` records, per key, whether its type `reads_coordinator`) is dropped, its write stamps
are kept so an older write cannot bring a value back, and no `ChangeEvent` is emitted for the
drop. Without this a speaker that left a group read its own copy again, which still held what
it had when it joined, because the gate dropped its own events in between.

Then `handle_event` applies, as if just received, the events the gate held for each speaker
that became a coordinator, if they were observed within `HELD_EVENT_WINDOW` (5 s) of the
topology event. Live (Basement leaving a group with the Roam, 2026-12-09), a speaker's own
AVTransport NOTIFY came about 0.2 s *before* the topology NOTIFY, both when it joined and when
it left. So its join NOTIFY was applied to its own copy while it was still a coordinator, and
its leave NOTIFY, the only one describing it as standalone again, reached the gate while it was
still a member. Before this, the Basement read `CurrentTrack.uri = "x-rincon:<Roam>"` after it
left; now it reads `""`. Older held events describe it as a member and are not applied.

Last, for each listed speaker whose coordinator changed it asks for a fetch of every
coordinator-owned property (`COORDINATOR_OWNED`: `PlaybackState`, `Position`, `CurrentTrack`,
`PlayMode`, `CrossfadeMode`, `TransportActions`, `TransportStatus`, `SleepTimer`,
`MediaSource`, `QueuePosition`, `Queue`) watched on that speaker
(`coordinator_change_refreshes`), from its new coordinator, asking for each
`(coordinator, key)` pair once. That covers every flipped speaker and every member of a group
whose coordinator flipped, and also a member that moved straight from one group to another,
which flipped neither way. The watch now reads another speaker's copy, which may be missing or
out of date, and an event may not come to fill it soon. The moved watch's new subscription (see below)
sends one when it opens, but only if that coordinator was not subscribed already, and not at
all if its SUBSCRIBE fails. A value the new coordinator already had was told by the move
(below), and the fetch writing it again changes nothing and tells nobody. The fetch's write emits the `ChangeEvent` the drop did not, so
`iter()` and `get_property()` agree again once it lands: `set_property_stamped` tells every
speaker that reads the bag it wrote, which for a coordinator-owned property is the coordinator
and every member of its group (4.1). Until it lands, or if it fails, a read returns `None`
while `iter()` last reported the old value; an unwatched value stays empty until the next event
or `fetch()`.

**Telling a watch what it reads now.** A speaker that joins a group sends its own `x-rincon:`
NOTIFY before the topology NOTIFY, so its watchers are told its follower state, and after the
topology event it reads the coordinator's values. `apply_topology_changes` notes, before the
rebuild, what each watched pair reads (`StateStore::resolved_coordinator_owned`: the
coordinator's stored value of a coordinator-owned property, as a `PropertyChange`; the
`PropertyBag` keeps a converter for each such type it has stored). After the rebuild and the
drops above, and before the held events apply, it emits a `ChangeEvent` for each watched pair
whose new coordinator has a value that differs from what the pair read before. A speaker that
left reads nothing at that point, since its copy was dropped, so it is told once, by its own
held event or the fetch. A coordinator with no value yet is told about when the value arrives,
from the fetch or from the moved subscription's first NOTIFY. Live (Basement joining and
leaving the Roam's group, 2026-12-09, only the Basement's `playback_state` and `current_track`
watched), the watcher saw the Basement's `x-rincon:` track, then the Roam's `Paused` and its
Spotify track; on leaving, `Stopped` and its own empty track.

**Moving coordinator-owned watches.** After every topology event, once `handle_event` has
returned and no lock is held, `run_event_loop` calls `CoordinatorWatches::retarget`
(`src/coordinator_watch.rs`). It resolves each live `CoordinatorWatch`'s target again
(`StateStore::coordinator_target`: the speaker's coordinator and that speaker's IP) and, for
each one that changed, leases the new target's `(ip, service)` subscription through
`SonosEventManager::acquire_watch` before it drops the old lease. Leasing first keeps a
subscription both share open, and the old one, if nothing else holds it, ends after the event
manager's 50 ms grace period. Live (Basement joining and leaving the Roam's group,
2026-12-09), the move subscribed the Roam's AVTransport on joining and the Basement's own on
leaving, and a sleep timer set on the Roam while they were grouped reached the Basement's
`sleep_timer` watch. Before this, a speaker watched while standalone stayed subscribed to
itself after it joined a group, whose events the gate drops, and nobody subscribed its new
coordinator, so nothing the group did after the join reached its watches. A speaker watched
as a member stayed subscribed to its old coordinator after it left.
`StateManager::initialize` retargets too, so a topology installed by hand moves watches the
same way.

A member that moves from one group to another is not a flip, so nothing is dropped for it; its
watch moves, and its reads resolve to the new coordinator's copy at once. A watched pair is told
that copy as above when the store has it. Its coordinator changed, so the fetch above also asks
the new coordinator for each watched coordinator-owned key, which fills the copy when the store
lacks it, even if the new subscription's SUBSCRIBE fails.

**Why `BootSeq` is not stored**: nothing in sonos-state or sonos-sdk reads it.
GroupManagement's `AddMember` takes one, but the SDK groups over AVTransport instead, and
sonos-events reads each member's BootSeq straight from the topology event to renew a
restarted speaker's subscriptions. BootSeq also rises on a network rejoin, so it is no
reboot signal for consumers either.

### 3.3 Secondary Flow: watch registration

`watch()` on an SDK handle (`sonos-sdk/src/property/handles.rs`) triggers lazy
`event_init`, then acquires a `WatchGuard` from the event manager
(`SonosEventManager::acquire_watch`, `sonos-events/src/manager.rs`). The guard's
`register_watch` flows back through `StateWatchRegistry` (`src/state.rs:716`).

A property of a `PerCoordinator` service goes through
`StateManager::acquire_coordinator_watch()` instead, which returns a `CoordinatorWatch`. It
holds a `WatchGuard` on the speaker's coordinator (the speaker itself when standalone), a
`direct` hold on the speaker's own `(speaker_id, key)` pair for its whole life, and its place in
`CoordinatorWatches`, through which the event worker moves the guard to the new coordinator
after a regroup (3.2). The pair is held directly, not through the guard, because the guard's
subscription may be another speaker's and is torn down on its own schedule. Dropping the watch
releases the hold and whichever lease it holds then.

The guard on the coordinator registers under a private per-service key (`target_key()`, such
as `coordinator_watch_av_transport`), not the property's key. No property has that key, so a
member's watch does not mark the coordinator's own `(coordinator_id, key)` pair watched, and
the coordinator emits a `ChangeEvent` only if something watches it. The key is mapped to the
service in `key_to_service`, so `is_live` and `record_delivery` still count the coordinator's
subscription as live while the lease is held. Before this, watching only a member made its
coordinator emit `PlaybackState`, `CurrentTrack` and other events that nobody asked for.

**Why the move lives here, not in the SDK.** The state layer is the one that sees a topology
change: the event worker applies it, and knows the new coordinators the moment it has. Moving
the leases there needs nothing new crossing the crate boundary and happens on the thread that
applied the change, before the next event. Moving them from the SDK's handles would need a
hook from the worker back into the SDK (like the refresh hook) and a registry of handles on the
SDK side, to do what the state layer can do with what it already holds. The SDK handle only
keeps the `CoordinatorWatch` and asks it where its subscription is now, for `mode()`.
`CoordinatorWatches` keeps a `Weak` reference to the event manager, because the worker thread
must not keep the manager alive (3.1), and `Weak` references to the watches, which their
handles own.

A watch moves only when a topology event arrives, so each `CoordinatorWatch` also leases the
`ZoneGroupTopology` subscription of its own speaker; watches of one speaker share it, and it is
released with the last of them. Any one speaker's view describes the whole household (per-member
attributes such as battery still follow `view_speaks_for`), but a single lease shared by every
watch would sit on whichever speaker was watched first, even after that speaker's watches
dropped, and once that speaker went away (powered off, a Roam asleep off its charger, a new IP)
no watch would follow a regroup again. Held per watched speaker, a watch follows regroups for as
long as its own speaker answers. `retarget` moves the topology lease too when a topology event
reports the speaker at a new IP. The lease registers under the private key `TOPOLOGY_KEY`, which no property has, so it marks no property
watched: a regroup emits a `GroupMembership` event only where `group_membership` is watched.
Before this a watch followed a regroup only if something else, such as a `group_membership`
watch, held a topology subscription; without one the store never learned of the regroup.

**Group watches.** A group-scoped property (`GroupVolume`, `GroupMute`,
`GroupVolumeChangeable`) goes through `StateManager::acquire_group_watch(group_id,
(coordinator_id, coordinator_ip), key, service)`, which returns the same `CoordinatorWatch`
anchored on a group id instead of a speaker. It leases the subscription and the topology
subscription of the group's coordinator (`StateStore::groups[group_id].coordinator_id`; the
given coordinator when the store does not know the group), and holds the coordinator's own
`(coordinator_id, key)` pair directly, because a group's `ChangeEvent`s are emitted on its
coordinator. `retarget` moves all three when a topology event names another coordinator for
the same group id, taking the new pair before releasing the old one. Sonos keeps a group's id
when its membership changes, and a speaker that leaves a group gets a new id that starts with
its own UUID (live, 2026-12-09: the Roam's group kept `RINCON_B8E937A84F0601400:2248989843`
while the Basement joined and left; the Basement's own group went from
`RINCON_5CAAFDAE58BD01400:728319785` to `...:728319786`). The Roam's group id starts with the
Bathroom's UUID, so a group id also outlives a change of coordinator. Delegation was not
exercised live: the Roam plays a Spotify Connect stream whose URI names the Roam, which a
delegation would not restore exactly. A watch whose group id is gone has nothing to follow,
since nothing writes that group's values any more; it does not follow its old coordinator into
another group. When `retarget` finds the store has groups but not this one, the watch lets go
of everything it holds (`Routed::release`): the old coordinator's `(id, key)` and both of its
leases, so `target` and `topology` are `Option<Lease>` and `CoordinatorWatch::target()` returns
`None` while the watch is inert. Otherwise that speaker's next group would emit `ChangeEvent`s
for a pair only the dead watch held (live, 2026-12-09: a watch of the Basement's standalone
group was told `GroupVolume(29)` from its new group after it joined the Roam and left), and
the old coordinator's GroupRenderingControl and topology subscriptions would stay open for a
watch that reads nothing from them until it dropped. Should the group id reappear, `retarget`
takes the leases and the pair again (`move_lease` acquires when it holds none); with no
topology lease of its own, the watch hears that only through another watch's topology
subscription. Sonos gives a re-formed group a new id, so in practice it stays inert. Before this, `GroupPropertyHandle::watch` leased the
coordinator its `Group` snapshot named, so after a delegation its subscription stayed on a
member whose events the gate drops, and the group's events, emitted on the new coordinator,
were not watched.

**Telling a moved group watch.** The topology event that moves coordination is also the one
that writes the group's new values, such as `GroupName` (named after the new coordinator), and
`apply_topology_changes` emits them on the new coordinator's pair before `retarget` makes that
pair watched, so they reached nobody while `get()` read them. So before `handle_event`,
`run_event_loop` takes `CoordinatorWatches::group_values`: each group watch's stored value for
its key (`StateStore::group_change`, read through the `PropertyBag`'s per-key converter). That is
what its watchers were last told, since a group's values are emitted on its watch's pair as they
change. `retarget` returns the pairs that group watches made watched by moving (`NewlyTold`;
a pair something else already watched was told by the topology event itself, and two watches of
one group report it once). `tell_moved_group_watches` then emits, on each, the group's value
now where it differs from that snapshot. A value the group keeps across the move (its volume,
when only the coordinator changed) is not told again; a value the group no longer has (its bag
is dropped when its members change) is told when the new coordinator's subscription sends it.
`StateManager::initialize` discards what `retarget` returns: adding a group keeps its values.

The returned `WatchHandle` holds the guard and *reads through* `get_property()` on each access
rather than capturing a value — see [sonos-sdk.md](sonos-sdk.md) §4.3. Reads therefore go through
`get_resolved()` and observe only what survived the write ordering in 4.1a; a handle cannot
report a value the store has already superseded.

The guard is the only way to subscribe. A consumer driving `StateManager` by hand (as
`examples/minimal_example.rs` does) calls `acquire_watch` itself and keeps the guard for as long
as it wants events. There is no `watch_property()` — see 1.3.

Writes from the SDK land via `set_property()` and `set_group_property()`, which update the
cache and run the same `maybe_emit_change()` gate. `set_property()` routes the write through
`resolve_write_target()` so it lands in the same bag `get_property()` reads from — see 4.3 —
and notifies every speaker that reads that bag: for a coordinator-owned property, the
coordinator and each member of its group, each only if watched. Group property emissions are keyed on the group's *coordinator* ID, matching how watches are
registered.

### 3.4 Error Flow

```
unparseable IP       --> StateError::InvalidIpAddress   (src/state.rs:1025)
unknown speaker IP   --> tracing::debug, event skipped  (src/event_worker.rs:391)
groupless group prop --> tracing::debug, change dropped (src/decoder.rs:284)
empty topology event --> tracing::debug, event ignored  (src/event_worker.rs:862)
unparseable RelTime  --> tracing::debug, no Position emitted (src/decoder.rs:711)
overflowing duration --> None from parse_duration_ms     (src/decoder.rs:1035)
panic in one event   --> tracing::error + counter, next event runs (src/event_worker.rs:159)
undecodable field    --> field omitted from Vec<PropertyChange>
closed fan-out       --> ChangeIterator returns None    (src/iter.rs:206)
```

**Error handling philosophy**: only `add_devices()` rejects input outright — an unparseable IP
means the caller has bad data and nothing useful can be cached. Everything on the event path
degrades instead of failing: a bad field is dropped, a bad event is skipped, a failed
subscription is logged and leaves the property readable from cache. A single malformed event
must not stop a long-running dashboard, and neither must a *panicking* one (see 4.6).

**Degrade loudly, not silently**: every one of those fallbacks logs. The distinction matters
because several of them are indistinguishable from a real value at the API surface — a dropped
group property looks like "no group volume yet", a defaulted position looks like 0:00, and a
dead worker looks like a household where nothing ever changes. The log line is the only way a
consumer can tell the difference, so no fallback on the event path is allowed to be quiet.

---

## 4. Features

### 4.1 Feature: value-carrying change notifications

#### What

`ChangeEvent` delivers the new value alongside the identity of what changed.

#### Why

The store holds only the *latest* value. A consumer that drains a backlog and re-reads per event
therefore cannot see intermediate values, and cannot tell three changes from one. Carrying the
value makes the event stream a faithful record; it also removes one store lock per event per
watcher.

#### How

```rust
// src/state.rs:1098
fn maybe_emit_change<P: SonosProperty>(&self, speaker_id: &SpeakerId, value: &P, stamp: WriteStamp) {
    if !is_pair_watched(&self.watched.read(), speaker_id, P::KEY) { return; }
    let Some(change) = value.to_change() else { /* warn: no variant */ return };
    self.fanout.send(ChangeEvent::new(speaker_id.clone(), change, stamp));
}
```

`SonosProperty::to_change()` maps a typed value to its `PropertyChange` variant. It defaults to
`None` so a newly added property cannot silently acquire a wrong payload — it must opt in. No
built-in property returns `None`; a new one that forgot to opt in takes the warning path rather
than dropping the notification silently.

Consumer side:

```rust
for event in manager.iter() {
    match &event.change {
        PropertyChange::Volume(v) => println!("{} -> {}%", event.speaker_id.as_str(), v.value()),
        other => println!("{} changed", other.key()),
    }
}
```

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Reuse `PropertyChange` as the payload | A new value-carrying enum, or `ChangeEvent<P>` | `PropertyChange` is already the typed, closed, decoder-produced representation of exactly these values. A parallel type would need the same variants and could drift from the decoder; a generic `ChangeEvent<P>` would make the channel generic and force one channel per property type |
| Derive `property_key()` / `service()` from the payload | Keep them as struct fields | Two sources of truth for "which property is this" can disagree; derivation makes that impossible |
| Keep the store as well | Events only | A full repaint legitimately wants current state, not one property's history. Both readings now exist |
| `std::sync::mpsc` | `tokio::sync::broadcast` | No runtime needed; blocking `recv()` is exactly what a sync render loop wants. `broadcast::Receiver::blocking_recv()` additionally *panics* inside a Tokio runtime and offers no `recv_timeout` — see 4.1b |
| One unbounded queue per subscriber, fanned out | One shared receiver behind a `Mutex` | A shared receiver makes concurrent `iter()` calls *compete*: each event would go to whichever consumer won the lock, so each would see a random subset, silently. See 4.1b |

### 4.1b Feature: per-subscriber event fan-out

#### What

Every `iter()` call returns an **independent** `ChangeIterator` with its own unbounded queue.
All subscribers receive all events. `EventFanout` (`src/iter.rs:82`, `pub(crate)`) owns the
registry of senders; `StateManager` holds one `Arc<EventFanout>` (`src/state.rs:649`).
`ChangeIterator::new()` (`src/iter.rs:195`) is the only caller of `EventFanout::subscribe()`
(`:104`), and `StateManager::iter()` (`src/state.rs:899`) is the only public door to it.

#### Why

`iter()` returning an independent iterator is the universal Rust idiom for "iterate the whole
thing". A single shared receiver handed to every caller would instead make two
`for event in system.iter()` loops *split* the stream — each event going to whichever consumer
won the lock — so the API would read as a broadcast and behave as a work queue. Nothing would
error and nothing would be logged; each consumer would simply see a random subset. A dashboard
that added a second event loop in a background thread would drop roughly half its updates with
no signal at all. Fanning out makes the idiomatic reading the correct one.

#### How

```rust
pub(crate) fn send(&self, event: ChangeEvent) -> usize {
    let mut inner = self.inner.lock();
    let mut delivered = 0;
    inner.subscribers.retain(|(_, tx)| match tx.send(event.clone()) {
        Ok(()) => { delivered += 1; true }
        Err(_) => false,   // receiver gone: reap the dead sender
    });
    delivered
}
```

Four properties make this safe:

- **Nothing is dropped.** Each subscriber owns an *unbounded* `std::sync::mpsc` queue, so a slow
  consumer neither loses events nor blocks a fast one. There is no lag state for a consumer to
  detect because there is no lag — which is why no lag-detection API is offered. The cost is
  unchanged from before: a subscriber that never drains grows its own queue (see 14.1).
- **Order is preserved per subscriber.** All sends happen under one lock in emit order, so every
  subscriber observes the same sequence the emitter produced, keeping 4.1a meaningful downstream.
- **Two independent cleanup paths.** `ChangeIterator::drop` deregisters by id immediately; `send`
  additionally reaps any subscriber whose receiver has gone. The registry cannot accumulate dead
  senders, and a departing consumer never stalls the survivors.
- **`ChangeIterator` holds a `Weak<EventFanout>`, not an `Arc`.** A strong reference would keep
  the fan-out — and so the iterator's own `Sender` — alive exactly as long as the iterator, so
  the channel could never close and `recv()` would block forever after the manager was dropped.
  `Weak` preserves the pre-fan-out behaviour: dropping the manager makes `recv()` return `None`.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Hand-rolled sync fan-out | `tokio::sync::broadcast` | This crate is sync-first and assumes no runtime. `blocking_recv()` **panics** ("Cannot block the current thread from within a runtime") when the caller's thread is already inside a runtime — the runtime-within-runtime failure tracked in `docs/STATUS.md` — and `broadcast::Receiver` has no `recv_timeout`, which `ChangeIterator` needs. Its fixed ring also drops events for slow consumers |
| Broadcast to all | Enforce a single consumer (`Result`/panic/compile-time move) | Cheaper and honest, but it forecloses the multi-consumer case instead of serving it. Two event loops is a reasonable thing for a dashboard to want |
| Unbounded per-subscriber queues | Bounded queues with a drop policy | Dropping events silently would recreate the very bug being fixed. Bounded-with-detection is possible later without changing the API shape, since nothing is dropped today |
| No replay for late subscribers | Buffer recent events for replay | The store already answers "what is the current state"; an event stream answers "what changed since I started listening". A replay buffer would need a retention policy and would blur the two |

### 4.1a Feature: monotonic write ordering

#### What

Every write carries a `WriteStamp` recording when its value was *observed*. A write observed
before the stored one is rejected as `Stale`.

#### Why

`fetch()` and UPnP events race. A `fetch()` issued at t0 whose response lands at t2 describes
the device as of t0, but without ordering it would overwrite an event that arrived at t1 with
newer truth. Ordering by arrival is simply wrong here; ordering by observation is correct.

#### How

Callers stamp at the right moment:

| Path | Stamp | Rationale |
|------|-------|-----------|
| Event worker (UPnP NOTIFY) | `WriteStamp::observed_at(Event, event.observed_at)` | The NOTIFY's arrival instant at the callback server, threaded down |
| Event worker (polling) | `WriteStamp::observed_at(Event, event.observed_at)` | The poll *request* instant, threaded down the same field |
| `set_property` (local action) | `WriteStamp::now(LocalAction)` | The device just acknowledged the action |
| `fetch()` | `WriteStamp::observed_at(Fetch, t_before_request)` | The read describes the device at request time |

Ties on an exact `Instant` break by `ChangeSource` authority (`Event` > `LocalAction` > `Fetch`),
so an event cannot be displaced by a `fetch()` that happens to share its timestamp.

A rejected `fetch()` still returns its value to its caller — it just does not overwrite a newer
cache entry. Staleness is tracked per property (`stamps: HashMap<TypeId, WriteStamp>` inside each
`PropertyBag`), so a slow volume fetch cannot stale out an unrelated mute write.

#### Where an event's observation instant comes from

`handle_event` takes one stamp per event from `EnrichedEvent::observed_at` — a monotonic
`Instant` — and passes it to every write and notification the event produces, so a whole
topology snapshot or a multi-property NOTIFY cannot order against itself.

`observed_at` is set upstream at the earliest point the process could have known the values.
For a **UPnP NOTIFY**:

1. `EventRouter::route_event` stamps `NotificationPayload::received_at` when the HTTP NOTIFY
   lands, before taking its own lock. An event buffered during the SUBSCRIBE/NOTIFY race keeps
   its *original* arrival instant when replayed, not the replay instant.
2. The registration task's `deliver_notify` (`sonos-events/src/registration/task.rs`) threads
   that instant into `EnrichedEvent::observed_at`, so the routing by SID, the XML parse, and the
   channel hops are not counted as part of the observation.
3. The worker stamps from it rather than from `Instant::now()`.

For a **poll**, the registration task in `sonos-events/src/registration/task.rs` captures the
instant immediately before the poll request (in the task its `Poll` action spawns) and threads
it into `EnrichedEvent::observed_at`. A poll response describes the device as of the request,
exactly like `fetch()`, so the SOAP round trip and the change comparison fall *after* the
observation. The capture is taken when the poll is sent, not when it was scheduled: backdating
past the wait between polls would make a legitimately newer poll look older than it is and get
dropped as stale — the inverse failure, and the more damaging one.

`EnrichedEvent` carries only the monotonic clock: `observed_at: Instant` is what ordering uses. The wall clock is unusable for ordering
because an NTP correction can step it backwards, which would invert the comparison. Deriving an
`Instant` from the existing `SystemTime` was rejected for the same reason: it needs a captured
(`SystemTime`, `Instant`) reference pair, and any backwards wall-clock jump between capture and
conversion yields a negative delta that must be clamped — a lossy fallback to guessing "now" in
exactly the case the ordering exists to survive. Capturing the monotonic instant directly at
ingest removes the conversion, and with it the failure mode. A logical/sequence clock was also
rejected: `fetch()` observations originate outside the event pipeline and there is no single
point that could allocate sequence numbers covering both.

Every write source now stamps at observation rather than at application, so both symptoms this
ordering exists to prevent ("volume snaps back", and `get()` permanently disagreeing with
`fetch()`) are addressed for UPnP-sourced, poll-sourced, `fetch()`, and local-action writes
alike.

### 4.2 Feature: watched-set gating

#### What

The cache always updates; the channel only fires for `(speaker_id, property_key)` pairs in the
`watched` set.

#### Why

A speaker emits `RenderingControl` events for volume, mute, bass, treble, loudness, balance and output-fixed
together. An application watching only volume should not be woken four extra times. Gating on
the watched set means the cache stays warm for `get()` while the notification channel stays
quiet.

#### How

Watches are keyed `(SpeakerId, &'static str)` — per speaker *and* per property, not per
service — and each key maps to a `WatchHolds`, not to a bare presence bit:

```rust
// src/state.rs:287
pub(crate) struct WatchHolds {
    subscription: usize,  // outstanding WatchGuards for this pair
    direct: usize,        // outstanding StateManager::register_watch holds
    generation: u64,      // new whenever the pair is watched again
}
// src/state.rs:313
pub(crate) type WatchCounts = HashMap<(SpeakerId, &'static str), WatchHolds>;
```

A pair is watched while the map contains it, and the entry is removed when both counts are
zero. A `direct` hold is taken by `register_watch()` and released by `unregister_watch()`. A
`subscription` hold is taken through `StateWatchRegistry::register_watch` when a `WatchGuard`
is acquired, and released through `StateWatchRegistry::unregister_watch` when that guard drops.
`is_pair_watched()` (`src/state.rs:391`) is the single read used by every emission gate;
`retain_direct_watch` (`:329`) and `release_direct_watch` (`:345`) are its counting
counterparts, with `saturating_sub` on release (the subscription pair does the same).

**Why a watch is a hold, not a flag.** Several independent watchers can hold the same pair at
once: two widgets on one property, an SDK `WatchHandle` alongside a direct `register_watch()`, or
a handle being reacquired while the previous one has not yet dropped. With a presence-only
`HashSet` the first release would remove the only entry, so a surviving watcher would go silent
while still holding its `WatchHandle` — `is_watched()` would answer `false` and `system.iter()`
would stop reporting the property.

**Why a guard releases its own pair.** The `(ip, service)` subscription outlives any one guard
whenever another holds it: a sibling property on the same service, a `CoordinatorWatch`'s
private `coordinator_watch_*` keys, or the 50 ms grace period. Holds used to be cleared only
when the subscription was torn down, so a dropped `Volume` handle kept emitting for as long as
a `Mute` watch on the same speaker lived. `WatchGuard::drop` now calls
`WatchRegistry::unregister_watch` for its own pair, so the pair falls silent at once and the
subscription's lifetime is `sonos-events`' business alone.

**Why two fields instead of one counter.** Both count holds one at a time, but only a
`subscription` hold means a guard keeps a subscription delivering for that speaker, which is
what `is_live` asks. A `direct` hold (cache-only or polling-fallback watches, a
`CoordinatorWatch`'s hold on its own speaker) watches the pair without one.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Per-property watch keys | Per-service keys | A service carries several properties; per-service would emit for all of them |
| Cache updates regardless of watch | Only cache watched properties | Keeps `get()` useful right after `watch()` and lets an unwatched property be read without a fetch |
| Refcounted holds | Presence-only `HashSet` | One watcher releasing must not silence others holding the same pair, and a set would make the first drop win. Overlapping holds arise from independent watchers; the SDK's own `WatchHandle` tests cover exactly this |
| Split `subscription` flag + `direct` count | A single `usize` covering both | Guard holds are cleared in bulk, individual holds one at a time. One counter must either leak or over-release |
| `saturating_sub` on release | `panic!` / `debug_assert!` on over-release | An unbalanced release is a caller bug, but wrapping to `usize::MAX` would silently resurrect the watch forever — strictly the worse failure. Over-release is a no-op |

### 4.3 Feature: coordinator resolution

#### What

For `PerCoordinator` speaker-scoped properties, reads *and* SDK writes redirect to the
coordinator, non-coordinator events are dropped, and watching members are notified when the
coordinator changes.

#### Why

Sonos gives the group's coordinator authority over playback. Members still emit AVTransport
events, but with empty or default values. Storing those would clobber real data. And a member
must still be able to report the group's `PlaybackState` when asked.

#### How

Four cooperating pieces, all keyed off the same predicate:

```rust
// src/state.rs:448 — reads redirect
pub(crate) fn get_resolved<P: SonosProperty>(&self, speaker_id: &SpeakerId) -> Option<P> {
    if P::SERVICE.scope() == ServiceScope::PerCoordinator && P::SCOPE == Scope::Speaker {
        let coordinator_id = self.resolve_coordinator(speaker_id);
        self.speaker_props.get(&coordinator_id)?.get::<P>()
    } else {
        self.speaker_props.get(speaker_id)?.get::<P>()
    }
}

// src/state.rs:462 — SDK writes redirect, by the same rule
pub(crate) fn resolve_write_target<P: SonosProperty>(&self, speaker_id: &SpeakerId) -> SpeakerId {
    if P::SERVICE.scope() == ServiceScope::PerCoordinator && P::SCOPE == Scope::Speaker {
        self.resolve_coordinator(speaker_id)
    } else {
        speaker_id.clone()
    }
}
```

- **Event writes**: the worker drops `PerCoordinator` events from non-coordinators
  (`src/event_worker.rs:192`).
- **SDK writes**: `set_property()` (`src/state.rs:936`) routes through `resolve_write_target()`.
- **Notifications**: `notify_group_members()` (`src/event_worker.rs:419`) emits a
  `ChangeEvent` per watching member for each change that changed the coordinator's value,
  and copies nothing.
- **Subscriptions**: `acquire_coordinator_watch()` (`src/state.rs`) subscribes the member's
  watch on the coordinator, and moves it when the coordinator changes (3.2).
  `acquire_group_watch()` does the same for a group-scoped property, following the group id's
  coordinator (3.3).
  `resolve_subscription_target()` gives the SDK's `fetch()` the coordinator's ID and IP.

`resolve_coordinator()` (`src/state.rs:431`) returns the speaker's own ID when no group data
exists, so a standalone speaker and a not-yet-known speaker both behave correctly.

**Why writes must resolve too.** If `set_property()` wrote the raw `speaker_id`, the write and
the read would disagree for exactly the properties this feature exists for. The SDK calls
`set_property()` right after a successful SOAP action so the cache reflects the change without
waiting for an event (`sonos-sdk`'s `play()`, `pause()`, `stop()`, and `set_volume()`); on a
*grouped member* that value would land in the member's own bag, while `get_property()` resolves
to the coordinator's — an optimistic update written somewhere nothing reads, leaving
`playback_state.get()` reporting the old state until a real event arrived. Resolving inside
`set_property` makes every caller correct without each of them having to know the rule.

Resolution happens *inside* the store write lock, not in a separate read beforehand: taking the
coordinator under one lock and writing under another leaves a window in which a topology event
regroups the speaker and the write lands in the wrong bag.

**Notification keying.** A resolved write emits for the requesting speaker *and*, when they
differ, for the coordinator. Keying only on the coordinator would leave a member that watches
the property unnotified by its own write; keying only on the requester would leave the
coordinator's watchers unnotified about a change to their own bag.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Resolve on read | Copy coordinator values into each member's bag | One source of truth; regrouping needs no cache fix-up |
| Resolve writes with the same predicate | Leave `set_property` raw and fix each caller | Callers cannot see the read path's rule; one already got it right and the rest silently did not. Symmetry belongs where both halves are defined |
| `resolve_write_target` as a `StateStore` method | Inline the branch in `set_property` | The read branch and the write branch must not be able to drift apart; one named mirror of the other makes divergence visible |
| Resolve inside the write lock | Resolve via a read lock, then write | A regrouping between the two would send the write to the wrong bag |
| Emit for both requester and coordinator | Emit for one of them | Watchers exist on both sides and neither may be dropped |
| Drop non-coordinator events | Store them per speaker | Their values are empty defaults and would overwrite good data |
| Notify members explicitly | Let members poll | Members watch their own `(id, key)` pair, so they need their own event |

### 4.4 Feature: lazy event plumbing

#### What

No subscription, no callback server, and no worker thread exist until the first `watch()`.

#### Why

A one-shot CLI that fetches volume and exits should not pay for a subscription, an HTTP
callback listener, and a thread. Making events opt-in on first use keeps the fetch-only path
cheap while `watch()` stays a single call for the user.

#### How

`StateManager::new()` leaves `event_manager` as an unset `OnceLock`. The SDK installs an
`EventInitFn` (`:54`, `set_event_init` at `:1302`); the first `watch()` calls it, which calls
`start_events()` (`:1240`). That creates the `SonosEventManager` inside
`OnceLock::get_or_init`, so it is built at most once however many first watches race. The
`StateWatchRegistry` is passed to `SonosEventManager::new`, so it is in place before
`event_manager()` returns anything and no watch can skip `register_watch`. The call that created
the manager spawns the worker with the receiver `new()` returned. Every later call is a no-op.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| `OnceLock` + injected closure | Build the event manager in `new()` | Fetch-only users pay nothing; avoids a circular crate dependency on SDK error types |
| `start_events()` builds the manager inside `get_or_init` | Caller builds it and hands it in (`set_event_manager`) | A caller-built manager needed a lock in the SDK to stop racing first watches from each building a runtime and binding a socket, and a manager could be handed to a second `StateManager` whose events were already taken |
| `EventInitFn` returns nothing | A boxed error, mapped to an SDK error | Starting events cannot fail, so an error type would only ever carry `Ok` |

### 4.5 Feature: blocking iteration variants

#### What

`ChangeIterator` (`src/iter.rs:173`) offers `recv()` (:207), `recv_timeout()` (:222),
`try_recv()` (:237), `try_iter()` (:257), and `timeout_iter()` (:268), plus `Iterator`
(:286) delegating to `recv()`. `TryIter` (:298) and `TimeoutIter` (:311) are the borrowed
views the last two return.

#### Why

Different sync consumers need different blocking behaviour: a dedicated event thread wants to
block forever; a TUI wants to drain what is available and get back to rendering; a
fixed-tick loop wants a bounded wait.

#### How

`TryIter` and `TimeoutIter` are thin borrows over *one* `ChangeIterator`'s own queue, so no
variant takes ownership and all can be used against one iterator. They are views, not new
subscribers: they consume the same events `recv()` would. Call `iter()` again for an independent
stream — see 4.1b.

### 4.6 Feature: per-event panic containment

#### What

`run_event_loop` (`src/event_worker.rs:70`) wraps the body for each event — and only the body,
never the loop — in `std::panic::catch_unwind`. A panic logs at `error!` with the event's IP and
service, increments a per-worker counter, and the loop moves to the next event.

#### Why

The worker is a bare `thread::spawn` whose `JoinHandle` is never joined (`_worker` on
`StateManager`, `src/state.rs:652`). Without this guard, a single panic anywhere in decoding — a
slice index, an arithmetic overflow in a debug build, an `unwrap` on a malformed field — would
terminate the thread and with it *every* subsequent state update for the whole process. There
would be no log, no `Err`, and no panic surfacing to the user; watches would simply go quiet
forever while a TUI kept rendering its last known values as though the household had frozen.
That failure mode is strictly worse than dropping one event, and it is the one a long-running
dashboard cannot detect.

#### How

Two facts make recovery sound rather than merely optimistic:

- **`parking_lot::RwLock` does not poison.** Unlike `std::sync::RwLock`, a guard dropped during
  unwind simply releases the lock; there is no poisoned flag and no `PoisonError` on the next
  acquisition. So the store, the watched set, and the IP map are all still usable after a panic.
  This is the non-poisoning property already listed as a P1 design goal in 1.2, now load-bearing.
- **Events are independent.** `PropertyChange::apply` (`src/decoder.rs:82`) takes the write lock per change, so an
  aborted event leaves the store partially updated but internally consistent, and the next event
  for that service overwrites it. Nothing spans two events.

`catch_unwind` requires `UnwindSafe`, which `&Arc<RwLock<..>>` is not (interior mutability), so
the closure is wrapped in `AssertUnwindSafe`. The assertion is justified by the two facts above
and stated in a comment at the call site rather than left implicit.

**Guarding against masked bugs**: `catch_unwind` can turn a crash into a slow leak of dropped
updates, so panics are never swallowed. Every panic logs at `error!` individually, and every
`PANIC_ESCALATION_INTERVAL` (10, `src/event_worker.rs:57`) panics logs an additional escalated `error!` naming the running
total. There is deliberately no health-check API — the log is the interface.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Wrap the per-event body | Wrap the whole loop | Wrapping the loop only relocates the problem: the first panic still ends event processing |
| Recover and continue | Let the thread die, surface it via `JoinHandle` | Nothing joins the handle, and a sync API has no place to report it; a dropped event is a far smaller loss than a dead worker |
| Count and log loudly | Silent recovery | Recovery must not hide the bug that caused the panic |
| No health-check API | `is_healthy()` / panic count accessor | Out of scope; would add public surface to an internal crate for a condition that should be fixed, not polled |

---

### 4.7 Feature: diagnostic stream of raw variables

#### What

While a speaker has the `RawVariable::KEY` (`"diagnostic"`) pair watched, every variable its
NOTIFYs carry, typed or not, is emitted as `PropertyChange::Diagnostic(RawVariable { service,
variable, channel, value })`, each time its value changes. `RawVariable`'s `Display` is
`AVTransport.CurrentPlayMode REPEAT_ALL`, or `RenderingControl.Volume[LF] 100` with a channel.
sonos-sdk turns it on with `Speaker::watch_diagnostics()`.

#### Why

The audit for event parity found dozens of evented variables the SDK does not type. A consumer
(`sonos watch --diagnostics` in sonos-cli) needs to see them without a unit per variable, and
an SDK developer needs to see what a speaker actually sent.

#### How

- **Where the body comes from.** sonos-events moves the NOTIFY body into
  `EnrichedEvent::notify_body`. `emit_diagnostics` (`src/event_worker.rs`) runs first for each
  event, inside the per-event `catch_unwind`, before the topology branch and the coordinator gate:
  a speaker's NOTIFY is reported as that speaker sent it.
- **One generic reader.** `raw_variables` (`src/diagnostic.rs`) reads each `<e:property>`
  child as text and, for `LastChange`, each variable element under each instance element
  (`InstanceID`, or `QueueID`) with its `val` and `channel` attributes. Names lose their namespace
  prefix (`r:SleepTimerGeneration` -> `SleepTimerGeneration`). It shares nothing with the
  per-service parsers, so a service added later is covered as soon as its events reach this crate.
  A malformed body yields what was read before the fault.
- **Off by default.** The watched-pairs rule (4.2) applies: the body is parsed only when the
  pair is watched on the speaker that sent it. Otherwise the event costs one map lookup.
- **Only on change.** The worker thread keeps the last value per `(speaker, service, variable,
  channel)` (`LastRaw`), only for speakers with diagnostics watched. Each watch entry carries a
  generation (`WatchHolds::generation`, new whenever the pair is watched again) and the cache
  is tagged with it, so a new watch reports values afresh even when the speaker sent nothing
  between the old watch ending and the new one starting. A speaker's entries are freed on its
  first event after the watch ends.
  `Diagnostic` is never stored: `PropertyChange::apply` reports it `Unchanged`.
- **Coverage.** Only NOTIFYs of subscriptions some property watch already holds: a diagnostics
  watch opens none, because subscribing a service the speaker does not serve (a satellite's
  RenderingControl, a member's GroupRenderingControl) would push the device into polling. Polls
  have no body and report nothing. Values are passed whole, `ZoneGroupState` XML and DIDL-Lite
  metadata included; shortening them is the consumer's call.
- **Settings-replication noise is dropped.** DeviceProperties' `SettingsReplicationState` is a
  household-wide list of counters, and a settings change on any speaker sends every
  DeviceProperties subscriber a full NOTIFY that differs only there. `ReplicationFilter`
  (`src/replication_filter.rs`) keeps each speaker's last DeviceProperties NOTIFY and, when the
  next one on the same registration differs only in that variable, `run_event_loop` drops it
  before diagnostics, decoding and refresh triggers. A NOTIFY in which nothing changed is kept:
  that is how a speaker announces a status-light or button-lock change, neither of which is
  evented. The first NOTIFY of a new registration is always kept. So diagnostics report the
  counters once per watch and then only alongside another change.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Carry the body, parse in sonos-state | Parse in sonos-events behind a flag | The watch set lives here; a flag would have to be mirrored into the event worker |
| A generic reader | Extend each service's event parser | No coupling to per-service parsers that other work edits, and new services come free |
| Report typed variables too | Only untyped ones | No list of typed names to keep in sync; the consumer filters if it wants |
| Pass values whole | Truncate in the SDK | Only the consumer knows its width |

## 5. Data Model

### 5.1 Core Data Structures

#### `SpeakerId` / `GroupId`

Re-exported from `sonos-api` (`src/model/id_types.rs:5`; defined at
`sonos-api/src/types.rs:34`). `SpeakerId::new` strips a leading `uuid:`
(`sonos-api/src/types.rs:40`) so the same speaker referenced from an SSDP `USN` and from a
topology event hashes to one key.

**Lifecycle**: created during discovery or topology decode; immutable; dropped with the
manager.

#### `SpeakerInfo` (`src/model/speaker.rs:9`, aliased at `src/model/mod.rs`)

```rust
pub struct Speaker {
    pub id: SpeakerId,
    pub name: String,
    pub room_name: String,
    pub ip_address: IpAddr,
    pub port: u16,
    pub model_name: String,
}
```

Static device metadata, distinct from the dynamic values in `PropertyBag`. `ip_address` is
mutable in place through `update_speaker_ip_address()`; nothing else changes after insertion. Bonded satellites are not on this
type: they live in the store's `home_theaters` map, read through `satellites()`.

#### `PropertyChange` (`src/decoder.rs:59`)

A `#[non_exhaustive]` 12-variant enum, one per decodable property, with `apply` (`:82`), `key`
(`:139`), `scope` (`:158`), and `service` (`:177`). It exists so a decoded batch can be moved
out of the decoder without generics and without holding the store lock during decode — the
worker decodes first, then takes the write lock per change.

It is also the **`ChangeEvent` payload**, reached through `SonosProperty::to_change()` for
values written outside the decoder (local actions, `fetch()` results). That dual role is
deliberate: one closed, typed representation of "a property took this value", whether it came
from a NOTIFY or from a SOAP write. Being `#[non_exhaustive]`, a downstream `match` on it must
carry a wildcard arm, so adding a property is not a breaking change.

### 5.2 State Transitions

```
                add_devices()                    first watch() -> event_init
                     |                                    |
+-----------+        v         +--------------+           v        +------------------+
| unknown   |----------------->| cached       |--------------------| live             |
| (no entry)|                  | fetch/get ok |                    | worker running   |
+-----------+                  | no events    |<-------------------| events flowing   |
                               +--------------+  guard dropped +   +------------------+
                                                 grace expires
```

**Invariants per state**:
- **unknown**: no `speakers` entry, no `ip_to_speaker` entry; `get_property` returns `None`
- **cached**: registered and readable; `event_manager` unset, no worker thread
- **live**: `event_manager` set, worker thread draining, watched properties emitting

The transition to `live` is one-way for a given `StateManager` — `OnceLock` never unsets. What
does return is subscription state, managed by `sonos-events` after its grace period.

### 5.3 Serialization

| Format | Use Case | Library | Notes |
|--------|----------|---------|-------|
| Serde derive | Property values, `SpeakerInfo`, `Topology`, `GroupInfo` | `serde` | For consumer persistence; not used internally |
| DIDL-Lite XML | Track metadata | sonos-api's `DidlObject::parse_list` | `parse_track_metadata` reads the first `<item>`. See 5.3a |
| Device/topology URLs | Speaker IP from a `location` value | `url` | `extract_ip_from_location` (`src/decoder.rs:422`); see 10.3 |
| `HH:MM:SS[.mmm]` | Positions and durations | Hand-rolled | `parse_duration_ms` (`src/decoder.rs:431`); rejects `NOT_IMPLEMENTED` and returns `None` on overflow. Hand-rolled because this is not a standard duration format any crate parses |

`Scope` and `SonosProperty` are deliberately not serializable — they are compile-time metadata.

#### 5.3a `parse_track_metadata`: a frozen 4-tuple and a two-stage parse

**The signature is a deliberately frozen cross-crate contract.**

```rust
// src/decoder.rs:505
pub fn parse_track_metadata(
    metadata: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>, Option<String>)
//     title           artist          album           album_art_uri
```

`sonos-sdk` destructures the tuple positionally (`sonos-sdk/src/property/handles.rs:808`), so
the arity, order and infallibility are all load-bearing. Two consequences:

- **Do not make it fallible.** A track whose metadata will not parse must read as "unknown
  track" — never `Err`, never a panic. Metadata arrives from streaming services and
  third-party firmware; a single odd title must not take down the caller's display.
  Returning `Result` would push a decision onto every call site that has only one sensible
  answer anyway.
- **Adding a field means changing every caller.** If a fifth value is ever needed, return a
  named struct rather than a 5-tuple.

**Why a strict parse then a lenient retry.** quick-xml's `unescape` rejects any entity it
does not recognize (`UnrecognizedSymbol`). Real DIDL routinely carries bare `&` in titles
and the occasional HTML entity like `&nbsp;`, so a strict-only parse would blank out
tracks that render fine today — a regression, not a fix. So:

1. **Strict** `DidlObject::parse_list` (sonos-api) first. Valid DIDL is the common case and this costs
   no allocation.
2. On failure, retry against a copy where `escape_stray_ampersands` has escaped every `&`
   that does not already begin a well-formed character reference. `&` becomes `&amp;`, and
   an unknown `&nbsp;` becomes the literal text `&nbsp;` — exactly what the old
   `.replace()` chain produced, so behaviour on real-world input is preserved.
3. Only if *that* also fails (malformed markup, not merely a bad entity) is the item
   dropped and all-`None` returned, with the reason at `debug`.

**Why unescaping belongs to the parser.** Unescaping by hand — a chain of `.replace()` calls —
is order-sensitive in a way that cannot be fixed: replacing `&amp;` first makes `&amp;apos;`
decode to `'` instead of the literal `&apos;`, so double-escaped input silently loses a level,
and replacing it last breaks the symmetric case. A hand-rolled pass also cannot see CDATA,
comments, or a matching tag name inside an attribute value. `escape_stray_ampersands`
(`src/decoder.rs:568`) deliberately does the *opposite* job — it repairs input so the parser can
do the unescaping.

**One DIDL-Lite model.** The fields come from sonos-api's `DidlObject`, the model `Browse`
results use too; this crate keeps no DIDL structs of its own. The first non-container object
is the track. `dc:creator` is authoritative for artist, with `r:albumArtist` as the fallback
Sonos supplies for library tracks carrying no creator.

#### 5.3b `extract_ip_from_location`: why `url::Url`

Topology members are addressed as `http://<ip>:1400/xml/device_description.xml`. The IP is
pulled out with `url::Url` rather than splitting on `"http://"`, `'/'` and `':'`, because
hand-splitting got two cases wrong:

- **IPv6 literals are bracketed** (`http://[fe80::1]:1400/...`), so splitting on `':'`
  truncated the host to `"[fe80"` and yielded `None`.
- **Userinfo, or a host with no port**, shifted whichever segment the naive split picked.

`Url::parse` also rejects a scheme-less string as a relative URL, so
`"192.168.1.1:1400/xml"` yields `None`. A host that is a *name* rather than a literal address
also returns `None`: this value is a cache key for `ip_to_speaker`, not something to resolve.

---

## 6. Integration Points

### 6.1 Dependencies (Upstream)

| Crate | Purpose | Why This Dependency |
|-------|---------|---------------------|
| `sonos-api` | `Service`, `ServiceScope`, `SpeakerId`, `GroupId`, the per-service state structs inside `EventData` | Canonical service definitions; `ServiceScope` (`sonos-api/src/service.rs:70`) drives coordinator resolution. State types are imported from `sonos_api` directly, not through `sonos-events` |
| `sonos-events` (pkg `sonos-sdk-events`) | `SonosEventManager`, `WatchRegistry`, `WatchGuard` (re-exported), `EnrichedEvent`, `EventData`, `EventSource`, `RegistrationId` | Owns subscriptions, their ref counting and grace period, the callback server and the polling fallback, and normalizes NOTIFYs and polls into one event shape |
| `sonos-discovery` | `Device` | Input type for `add_devices()` |
| `parking_lot` | `RwLock` | Non-poisoning: a panicking consumer must not poison shared state |
| `serde` | Derives on property types | Lets consumers persist values |
| `tracing` | Logging | Workspace-wide convention |

No async runtime dependency: the worker is a `std::thread` and each subscriber queue is a
`std::sync::mpsc` channel. `url` is also a direct dependency, used by the decoder (5.3), and
`quick-xml` (without serde) is used by `diagnostic.rs` to read raw event variables.

### 6.2 Dependents (Downstream)

| Crate | How It Uses Us | API Stability Notes |
|-------|---------------|---------------------|
| `sonos-sdk` | Sole consumer. Wraps `StateManager` in property handles; `system.iter()` (`sonos-sdk/src/system.rs:780`) returns our `ChangeIterator` | Internal crate — signatures may change with the SDK |

The crate is published to crates.io as `sonos-sdk-state` (lib name `sonos_state`), so that
`sonos-sdk` can depend on a released version; it is documented and versioned as an internal
layer of the SDK.

### 6.3 External Systems

No direct network I/O. All device communication is mediated by `sonos-events` (subscriptions,
NOTIFYs, polling) and `sonos-api` (SOAP), both reaching speakers over HTTP on port 1400. Discovery's
SSDP multicast on `239.255.255.250:1900` is likewise out of this crate's scope.

---

## 7. Error Handling

### 7.1 Error Types

```rust
// src/error.rs:8
pub enum StateError {
    InvalidIpAddress(String),
}
```

One variant, derived with `thiserror`: the only error this crate produces is a `Device` whose IP
does not parse, in `add_devices()`. Every other operation is infallible: `StateManager::new()`
returns `Self` and `start_events()` returns `()`. Variants that nothing constructed were
removed rather than kept for a future that had not arrived. It is **not**
`#[non_exhaustive]`, so adding a variant is a breaking change for a downstream exhaustive
`match`. `Result<T>` (`src/error.rs:4`) is the crate-wide alias.

### 7.2 Error Philosophy

| Principle | Implementation | Rationale |
|-----------|---------------|-----------|
| Reject bad input, degrade on bad events | `add_devices` returns `InvalidIpAddress`; the worker logs and skips | Caller data errors are fixable; a malformed event must not stop a dashboard |
| Partial decode over total failure | Decoders push only the fields they parsed | One bad field should not discard the rest of the event |

### 7.3 Error Recovery

| Error | Recoverable | Recovery Strategy |
|-------|-------------|-------------------|
| `InvalidIpAddress` | No | Fix the `Device` before calling `add_devices()` |
| unknown-IP event | Automatic | Call `add_devices()` for the speaker, or wait for a topology event to refresh its IP |

`StateError` has one variant, `InvalidIpAddress`. A failed subscription is not an error here:
the event layer falls back to polling.

---

## 8. Testing Strategy

### 8.1 Testing Philosophy

120 inline `#[test]` functions plus 3 proptest properties, no `tests/` directory and no network
access. Everything the crate does is a pure function over in-memory state plus one fan-out, so
behaviour is testable by constructing a store, applying changes, and asserting on both the store
and a subscriber's queue. There are no `#[tokio::test]`s, because there is no runtime.

```
                    +-------------------+
                    | Live verification |  examples/minimal_example.rs (manual)
                    +--------+----------+
           +-----------------+------------------+
           |    Worker + store integration      |  event_worker.rs (20)
           +-----------------+------------------+
    +------+------+------+------+------+------+------+
    |               Unit tests                        |  state 42, decoder 28 (+3 proptest),
    +-------------------------------------------------+  property 15, iter 10, model 2,
                                                          speaker 2, error 1
```

### 8.2 Unit Tests

**Location**: inline `#[cfg(test)] mod tests` in each source file.

**What is covered**:
- [x] Constructor clamping — `test_volume_clamping` (`src/property.rs:613`), `test_bass_clamping` (:620)
- [x] Property metadata constants — `test_property_constants` (`src/property.rs:687`)
- [x] Per-service decoding — `test_decode_rendering_control` (`src/decoder.rs:787`), `test_decode_av_transport` (:822), `test_decode_group_rendering_control` (:853)
- [x] Topology decode incl. IPs and satellites — `test_decode_topology_extracts_ips_and_satellites` (`src/decoder.rs:735`)
- [x] `PropertyChange` key/service/scope mapping — `src/decoder.rs:619` onward
- [x] Property-based DIDL/entity handling — `mod property_tests` (`src/decoder.rs:1229`), 3 proptest properties
- [x] Queued events preserve every intermediate value —
      `test_queued_events_preserve_every_intermediate_value` (`src/state.rs`) queues
      `Playing -> Transitioning -> Playing` before draining and asserts all three are observed,
      while the store holds only the last
- [x] Monotonic write guard — `test_stale_fetch_does_not_clobber_newer_event_value` proves a
      `fetch()` observed before a stored event is rejected *and* that the newer value survives;
      `test_newer_write_is_accepted_after_an_earlier_one` proves the guard is not simply
      "reject everything after the first write"
- [x] Event payload correctness at the SDK boundary —
      `test_sdk_change_event_carries_value_and_source` (`sonos-sdk/src/property/handles.rs`)
- [x] Group fan-out payload — `test_per_coordinator_notifies_members_without_data_copy` asserts
      the member's event carries the coordinator's value
- [x] Fan-out semantics — `test_channel_closed` (`src/iter.rs:451`), `test_try_iter` (:411)
- [x] Coordinator resolution — `test_get_resolved_per_coordinator_reads_from_coordinator` (`src/state.rs:2297`), `test_get_resolved_per_speaker_reads_own_props` (:2345)
- [x] Watch gating — `test_change_event_emission` (`src/state.rs:1494`), `test_set_group_property_no_event_when_unwatched` (:1572)
- [x] Registry unregistration — `test_state_watch_registry_register_and_unregister`
- [x] Watch refcounting — `test_watch_refcount_survives_partial_release` proves *n* watchers
      of one property survive *n-1* releases and that an over-release does not resurrect the
      watch; `test_service_unregister_keeps_directly_held_watches` proves a subscription
      teardown leaves individually-held watches — including sibling properties of the same
      service — intact
- [x] Write/read symmetry — `test_set_property_on_group_member_is_readable_from_both` writes a
      `PerCoordinator` speaker-scoped property through a *group member* and asserts it is
      readable from both the member and the coordinator, then asserts a `PerSpeaker` write is
      *not* redirected
- [x] IP updates — `test_update_speaker_ip` (`src/state.rs:2393`)
- [x] Duration overflow — `test_parse_duration_ms_overflow_returns_none` (`src/decoder.rs:635`)
      proves `parse_duration_ms` returns `None` instead of panicking on components that
      overflow `u64`
- [x] Garbage position — `test_decode_av_transport_skips_position_when_rel_time_garbage`
      (`src/decoder.rs:643`) proves no `Position` change is emitted when `RelTime` will not
      parse, so 0:00 never masquerades as a real reading

### 8.3 Component Tests

`src/event_worker.rs:480` exercises the worker's helpers directly against a real
`StateStore`, a real `watched` set, and a real `EventFanout` — no mocking, since all three are
cheap to construct.

Notable cases: `test_apply_property_change_with_watch` (`:542`) asserts an event fires only
when watched; `test_apply_topology_changes_no_event_when_membership_unchanged` (`:1360`) pins
the change-detection gate; `test_per_coordinator_notifies_members_without_data_copy` (`:1422`)
asserts the member is notified *and* that nothing was written to its bag;
`test_per_speaker_service_not_notified` (`:1567`) asserts the inverse for `PerSpeaker`
services.

`test_partial_topology_event_does_not_clear_groups` (`:1012`) is the regression test for 3.2's
empty-snapshot guard: it seeds a group plus a group-scoped property, applies a
`TopologyChanges` with no groups, and asserts the group, its `group_props`, and its
`speaker_to_group` entry all survive with no notification emitted.

`test_worker_survives_decoder_panic` (`:1285`) drives `run_event_loop` directly with two
events — one that panics, one valid — and asserts the valid event's `ChangeEvent` still
arrives and its value reached the store. The panic is injected through a `#[cfg(test)]`
sentinel IP (`PANIC_TRIGGER_IP`, `src/event_worker.rs:490`) checked at the top of
`handle_event` (`:133`), deliberately in place of
a permanent fault-injection API on an internal crate. A panic backtrace on stderr during this
test is expected output, not a failure.

### 8.4 Integration Tests

`sonos-state/examples/minimal_example.rs`, run by hand against real hardware. Requires a
Sonos speaker on the LAN and a firewall that permits UPnP callbacks (or accepts the polling
fallback).

### 8.5 Test Fixtures & Mocks

| Dependency | Strategy | Location |
|------------|----------|----------|
| `StateStore` | Real instance | `StateStore::new()` inline |
| `SpeakerInfo` | Local factory functions | `create_test_speaker_info()` in the relevant test module |
| `ChangeEvent` delivery | Real `EventFanout` + `ChangeIterator` | Assert on `try_recv()` and on `event.change` |
| `EnrichedEvent` | Direct struct construction | `src/decoder.rs` tests |
| `SonosEventManager` | Not mocked | Worker helpers are tested directly instead of through the manager's receiver |

---

## 9. Performance

### 9.1 Performance Goals

| Metric | Target | Rationale |
|--------|--------|-----------|
| Event -> notification latency | sub-millisecond | It is a decode, a hash write, and a channel send |
| `get_property` cost | one read lock + one clone | Called on every notification and every render |
| Memory per watched property | one `HashSet` entry + one boxed value | Should scale to a whole household |

### 9.2 Critical Paths

1. **`get_property` / `get_resolved`** (`src/state.rs:907`, `:448`) — read lock, up to two
   hash lookups (coordinator resolution adds one), then a clone. Called per notification per
   frame, so the clone cost is the property's own clone cost; keeping property types small
   matters.
2. **Worker apply loop** (`src/event_worker.rs:234`) — takes the store write lock *per
   change* rather than once per event. Simpler and it shortens the window the render loop can
   be blocked, at the cost of re-locking a few times per event.
3. **`notify_group_members`** (`src/event_worker.rs:419`) — O(members x changes) with the
   `watched` read lock held. Bounded by real group sizes.
4. **Topology apply** (`src/event_worker.rs:308`) — the single largest write-lock hold: it
   rebuilds all groups under one lock. Frequency is low (regrouping is user-driven), so the
   duration is acceptable.

### 9.3 Resource Management

| Resource | Acquisition | Release | Pooling |
|----------|-------------|---------|---------|
| Worker thread | First `start_events()` | When the event manager's receiver ends | One per `StateManager` |
| `PropertyBag` entry | First `set` for that speaker | With the speaker | One per `(entity, property type)` |
| `watched` hold | `register_watch` (`direct`) / `WatchGuard` acquisition (`subscription`), both counted | `unregister_watch` releases one `direct` hold; a `WatchGuard`'s drop releases its `subscription` hold at once, whatever the subscription's grace period. Entry removed at zero holds | Shared across `StateManager` clones |
| UPnP subscription | Delegated | Delegated | `sonos-events` |

`StateManager` has no `Drop` impl. Shutdown is by closure: dropping the last clone drops the
`EventFanout` and every subscriber's `Sender`, so live `ChangeIterator`s see `recv()` return
`None`, and the worker thread ends when the event manager's receiver ends.

---

## 10. Security Considerations

### 10.1 Threat Model

| Threat | Likelihood | Impact | Mitigation |
|--------|------------|--------|------------|
| Forged UPnP event on the LAN | Low | Medium (wrong displayed state) | Events from IPs absent from `ip_to_speaker` are dropped (`src/event_worker.rs:170`) |
| Event flooding | Low | Low | Each subscriber's unbounded `mpsc` queue grows but never blocks the worker; unwatched properties never enqueue at all |
| Malformed XML in track metadata | Medium | Low | `parse_track_metadata` is infallible: a real XML parser (`quick-xml`) with a lenient retry, and all-`None` if both attempts fail. No panic, no error propagated to the display path (5.3a) |

### 10.2 Sensitive Data

| Data Type | Sensitivity | Protection |
|-----------|-------------|------------|
| Speaker IPs and UUIDs | Low (LAN-local) | Logged mostly at `debug`/`trace`; at `info` only when a speaker's IP changes, and at `error` with a contained panic |
| Track metadata | Low | No special handling |

### 10.3 Input Validation

| Input Source | Validation | Location |
|--------------|------------|----------|
| `Device.ip_address` | Must parse as `IpAddr` | `src/state.rs:773` |
| Event source IP | Must be a known speaker | `src/event_worker.rs:161` |
| Volume strings | `parse::<u8>()`, then `.min(100)` | `src/decoder.rs:221` |
| Group volume | `.min(100)` | `src/decoder.rs:329` |
| Durations | Exactly three `:`-separated parts, and checked arithmetic so an overflowing component yields `None` | `src/decoder.rs:431` (`parse_duration_ms`) |
| Topology `location` | Parsed with `url::Url`; the host must be a literal IPv4 or IPv6 address | `src/decoder.rs:422` (`extract_ip_from_location`) |
| Track metadata | Real XML parse, infallible by contract | `src/decoder.rs:505` (`parse_track_metadata`); see 5.3a |

---

## 11. Observability

### 11.1 Logging

| Level | What's Logged | Example |
|-------|--------------|---------|
| `warn` | A watchable property with no `PropertyChange` variant, an unreadable alarm list or software-update payload | "not emitting a change event for {key}: no PropertyChange variant" (`src/state.rs:1386`); unreadable alarm list (`src/property.rs:2853`) |
| `info` | Worker start/stop, speaker IP changes | "state event worker started (lazy init)" (`src/state.rs:1590`); "state event worker stopped" (`src/event_worker.rs:77`); `error` is reserved for contained panics (`:159`) |
| `debug` | Decode counts, per-change application, emissions, and the routine drops: events from an unknown speaker IP, topology events with no zone groups, group-scoped changes before the speaker has a group | "decoded {} property changes from event" (`src/event_worker.rs:454`); unknown speaker IP (`:391`); empty topology event (`:862`); unmappable group-scoped change (`src/decoder.rs:284`) |
| `trace` | Iterator yields | `ChangeIterator::recv` (`src/iter.rs:206`) |

The `debug` level is the intended level for diagnosing "why did my watch not fire?" — it
traces IP resolution, the coordinator gate, decode output, and the watched-set check, which is
the full set of places an event can be legitimately dropped.

### 11.2 Tracing

No explicit `#[instrument]` spans; observability is event-based logging on the flow above.

---

## 12. Configuration

### 12.1 Configuration Options

None at runtime. `StateManager::new()` takes no options. The event manager is created after
construction by `start_events()`, normally through the SDK's `EventInitFn` on the first
`watch()`, and subscription teardown timing lives in `sonos-events`' `GRACE_PERIOD`.

| Cargo feature | Default | Effect |
|---------------|---------|--------|
| `test-support` | off | Adds `StateManager::record_test_delivery(ip, service, polled)`, which records a polled or NOTIFY update for `(ip, service)` through the same `record_delivery` the event worker uses, without applying values. Offline tests use it to drive `is_polling` and `is_notified` (and so the SDK's `WatchHandle::mode()` and play-mode check), since no speaker can make the stream fall back to polling. `sonos-sdk`'s `test-support` enables it |

### 12.2 Environment Variables

None. Configuration is programmatic.

---

## 13. Migration & Compatibility

### 13.1 API Stability

`sonos-state` is a workspace-internal crate. It is published so that `sonos-sdk` resolves on
crates.io, but its API carries no stability guarantee and may change in any release. Consumers
should depend on `sonos-sdk`.

| API | Stability | Notes |
|-----|-----------|-------|
| `StateManager`, `ChangeEvent`, `ChangeIterator` | Internal | Shaped by SDK needs |
| `Property` / `SonosProperty` and the built-in types | Internal, re-exported by `sonos-sdk` | Adding a property is additive |
| `CurrentTrack`, `Position` | Internal, re-exported by `sonos-sdk` | `#[non_exhaustive]` since 0.15, so a new field is not breaking. Other crates cannot use a struct literal (not even `..CurrentTrack::new()`): chain setters (`CurrentTrack::new().with_title(..).with_artist(..)`; one `with_*` per field, each text one `impl Into<String>`, `with_duration_ms(u64)`) or assign fields, and use `Position::new(position_ms, duration_ms)` |
| `RawVariable` | Internal, re-exported by `sonos-sdk` | `#[non_exhaustive]` from the start (0.15). Build with `RawVariable::new(service, variable, value)`, plus `.with_channel(..)` for a channel |
| `Scope` | Internal | `#[non_exhaustive]` since 0.15; `System` (household-wide, for `Alarms`, `Favorites`, `Playlists` and `SoftwareUpdate`) was added that way. A downstream `match` needs a wildcard arm |
| `Balance` | Internal, re-exported by `sonos-sdk` | Two public `u8` fields, `left` and `right`; `Balance::new` clamps each to 100 |
| `Battery`, `ChargingState` | Internal, re-exported by `sonos-sdk` | `#[non_exhaustive]` from the start (0.15). Build with `Battery::new(level, charging, temperature_c)` or `Battery::from_more_info`; a `match` on `ChargingState` needs a wildcard arm |
| `TopologyChanges` | Internal | `#[non_exhaustive]` since 0.15: each newly exposed topology attribute adds a field. Only `decode_topology_event` builds one outside this crate |
| `decoder::*` | Internal | Grows with each new service |

### 13.2 Breaking Changes

The workspace versions together; breaking changes ride the `sonos-sdk` version.

### 13.3 Version

Published as `sonos-sdk-state`, versioned from the workspace (`version.workspace = true`), so
it moves in lockstep with `sonos-sdk` and every other crate in the SDK.

---

## 14. Known Limitations

### 14.1 Current Limitations

| Limitation | Impact | Workaround | Planned Fix |
|------------|--------|------------|-------------|
| Properties start as `None` | First `get()` before any event returns nothing | Use the SDK's `fetch()` or `watch_or_fetch()` | — |
| `GroupManagement` decodes to empty | No properties from that service | — | Tracked in `docs/STATUS.md` |
| Unbounded notification queues, one per subscriber | A never-draining consumer grows memory, and each extra `iter()` adds its own queue plus a `ChangeEvent` clone (~168 bytes, plus heap strings for `CurrentTrack`; a list property's items are shared, not cloned) per event. Nothing is dropped, which is the intended tradeoff | Drain, or use `try_iter()` per frame; drop iterators you no longer read | Bounded queues with a *detectable* drop policy — a silent drop is exactly what 4.1b rules out |
| A `ChangeIterator` receives only events emitted after it was created | Taking an iterator after a write misses that write; there is no replay | Subscribe before the writes you want to observe; read current state from `get_property()` | None planned — see 4.1b trade-offs |
| An empty `ZoneGroupTopology` snapshot cannot express "no groups" | A hypothetical genuine all-groups-dissolved event would be ignored (`src/event_worker.rs:294`) | None needed — Sonos always reports at least one single-member group per speaker | Diff against the previous snapshot instead of replacing |
| Contained panics drop the event that caused them | A recurring panic silently loses updates for one service while the rest keep working | Watch the `error!` log; the escalated line names the running total | Fix the panicking decode path; there is deliberately no health-check API |

### 14.2 Technical Debt

| Debt Item | Location | Severity | Remediation Plan |
|-----------|----------|----------|------------------|
| Write lock retaken per change inside one event | `src/event_worker.rs:460` | Low | Batch under one lock if profiling shows it matters |
| Panic containment is a net, not a fix | `src/event_worker.rs:92` | Low | Any `error!` from it marks a real bug to be fixed at its source |

---

## 15. Future Considerations

### 15.1 Planned Enhancements

| Enhancement | Priority | Rationale | Dependencies |
|-------------|----------|-----------|--------------|
| Bounded per-subscriber queues | P1 | Bound memory when a consumer stalls | Choose a *detectable* drop policy |
| Coalesce notifications per property | P2 | A burst on one property need only wake the consumer once | Timer or dedup on the watched key |
| Decoders for new services | P2 | Follows API/stream layers per `docs/STATUS.md` | `sonos-api`, `sonos-events` |

### 15.2 Open Questions

- [ ] **Should `ChangeEvent` be coalesced in the queue rather than by the consumer?**
  Events carry values, so collapsing two events on one `(speaker_id, property_key)` *discards an
  observed value* — exactly what 4.1 exists to prevent. Any coalescing would have to be opt-in
  per consumer, not a queue-level default.
- [ ] **Should `get_resolved` be exposed directly?** Today coordinator resolution is implicit
  in `get_property`. An explicit "give me my own value, unresolved" accessor might be useful
  for diagnostics.

---

## Appendix

### A. Glossary

| Term | Definition |
|------|------------|
| Property | A typed value with a `KEY`, a `Scope`, and an owning `Service` (e.g. `Volume`) |
| Scope | Where a property is stored: `Speaker`, `Group` or `System` (household-wide) (`src/property.rs:54`) |
| ServiceScope | How a service subscribes: `PerSpeaker`, `PerNetwork`, `PerCoordinator` (`sonos-api/src/service.rs:70`) |
| PropertyBag | `HashMap<TypeId, Box<dyn Any>>` holding one entity's property values |
| Watched set | `HashMap<(SpeakerId, &'static str), WatchHolds>` gating notification emission; an entry exists while any watcher holds the pair (4.2) |
| EventFanout | The per-subscriber registry that clones each `ChangeEvent` into one unbounded queue per `ChangeIterator` (4.1b) |
| ChangeEvent | Notification that a watched property changed, carrying the new value as a `PropertyChange` |
| WriteStamp | `{observed_at, source}` recording when a value was observed, used to reject out-of-order writes |
| ChangeSource | Provenance of a value: `Event` (device NOTIFY), `LocalAction` (post-action write), `Fetch` (SOAP read) |
| Coordinator | The speaker owning playback state for its group |
| Satellite | A `<Satellite>` in topology, bonded to a main speaker (surround, sub) |
| Invisible member | A `ZoneGroupMember` marked `Invisible="1"`: the second speaker of a stereo pair |
| Event worker | The `std::thread` draining the receiver from `SonosEventManager::new()` |
| Partial topology event | A `ZoneGroupTopology` NOTIFY that carries no `ZoneGroupState`, so it decodes to zero groups and is ignored rather than applied (3.2) |

### B. References

- [UPnP Device Architecture 1.0](http://upnp.org/specs/arch/UPnP-arch-DeviceArchitecture-v1.0.pdf)
- [Sonos Control API Documentation](https://developer.sonos.com/reference/control-api/)
- [docs/STATUS.md](../STATUS.md) — service completion matrix
- [docs/specs/sonos-events.md](sonos-events.md) — subscription lifecycle, event delivery and
  polling fallback
