//! Sync-first State Management for Sonos devices
//!
//! Provides a synchronous API for managing Sonos device state with
//! background event processing.
//!
//! # Example
//!
//! ```rust,ignore
//! use sonos_state::{StateManager, Volume};
//! use sonos_discovery;
//!
//! // Create state manager (sync)
//! let manager = StateManager::new();
//! let devices = sonos_discovery::get();
//! manager.add_devices(devices)?;
//!
//! // Get speakers
//! for info in manager.speaker_infos() {
//!     println!("{}: {}", info.name, info.ip_address);
//! }
//!
//! // Blocking iteration over changes
//! for event in manager.iter() {
//!     println!("Change: {:?}", event);
//! }
//! ```

use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Instant;

use parking_lot::RwLock;

use sonos_api::{Service, ServiceScope};
use sonos_discovery::Device;
use sonos_events::{EnrichedEvent, EventManagerError, SonosEventManager, WatchRegistry};
use tracing::info;

use crate::coordinator_watch::{CoordinatorWatch, CoordinatorWatches};
use crate::decoder::PropertyChange;
use crate::error::{Result, StateError};
use crate::event_worker::spawn_state_event_worker;
use crate::iter::{ChangeIterator, EventFanout};
use crate::model::{GroupId, SatelliteMember, SpeakerId, SpeakerInfo};
use crate::property::{GroupInfo, Property, Scope, SonosProperty, Topology};

/// Closure type for lazy event manager initialization.
///
/// Stored on `StateManager` as the single source of truth. Called by
/// `PropertyHandle::watch()` to trigger event manager creation on first use.
/// It cannot fail: starting events cannot fail (see [`StateManager::start_events`]).
pub type EventInitFn = Arc<dyn Fn() + Send + Sync>;

/// Asks for one property of one speaker to be fetched from the device again,
/// named by its property key (`P::KEY`).
///
/// Installed by `sonos-sdk`, which owns the SOAP client; this crate only knows
/// *when* a cached value has gone stale. Must not block: it is called from the
/// event worker thread and from `watch()`.
pub type RefreshFn = Arc<dyn Fn(&SpeakerId, &'static str) + Send + Sync>;

/// Whether a group member's `P` is its coordinator's value: true for a
/// speaker-scoped property of a per-coordinator service (`Position`,
/// `PlaybackState`), whose one stored copy sits on the coordinator.
pub(crate) fn reads_coordinator<P: SonosProperty>() -> bool {
    P::SERVICE.scope() == ServiceScope::PerCoordinator && P::SCOPE == Scope::Speaker
}

/// How the most recent update of a live `(ip, service)` subscription arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// A UPnP NOTIFY
    Notify,
    /// The polling fallback
    Poll,
}

/// Each live `(ip, service)` subscription that has delivered an update, and
/// how its latest one arrived. A pair is absent before its first update and
/// after its teardown; an update arriving after the teardown is not recorded.
/// [`StateManager::is_polling`] reads the mode; the event
/// worker reads presence to tell whether a speaker's own ZoneGroupTopology
/// view is arriving.
pub(crate) type Deliveries = HashMap<(IpAddr, Service), Delivery>;

// ============================================================================
// Write provenance - ChangeSource / WriteStamp / WriteOutcome
// ============================================================================

/// Where a property value came from.
///
/// Recorded on every write and carried on every [`ChangeEvent`], for two
/// reasons: it breaks ties between writes that share an `Instant` (the variant
/// order below is the tie-break order, most authoritative first), and it lets a
/// consumer tell a device-pushed value apart from one this process just wrote
/// optimistically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeSource {
    /// Decoded from a UPnP NOTIFY, or from a poll standing in for one.
    ///
    /// The most authoritative source: the device volunteered this value, so it
    /// was true at the moment it was sent.
    Event,
    /// Written locally immediately after a control action succeeded.
    ///
    /// The device acknowledged the action, so the value is true as of the
    /// acknowledgement — but it is our inference, not the device's report.
    LocalAction,
    /// Returned by an explicit `fetch()` SOAP read.
    ///
    /// The least authoritative, because a `fetch()` observes the device at
    /// *request* time but lands at *response* time — see [`WriteStamp`].
    Fetch,
}

impl ChangeSource {
    /// Tie-break rank for writes bearing the same `observed_at`.
    ///
    /// Only consulted on an exact `Instant` collision, which in practice means
    /// two writes derived from one observation. Higher wins.
    fn rank(self) -> u8 {
        match self {
            ChangeSource::Event => 2,
            ChangeSource::LocalAction => 1,
            ChangeSource::Fetch => 0,
        }
    }
}

/// When a value was *observed*, and by what.
///
/// The critical word is **observed**, not *written*. A `fetch()` reads the
/// device at request time but only calls `set_property` when the SOAP response
/// comes back, which can be hundreds of milliseconds later. If the stamp were
/// taken at write time, a slow `fetch()` would always look newer than an event
/// that arrived while it was in flight, and would overwrite a fresher value
/// with a stale one — the speaker would visibly snap back to its old volume.
///
/// So the caller stamps the moment the observation was made
/// ([`WriteStamp::observed_at`]) and the store rejects any write that is older
/// than the one already recorded. Event and local-action writes have no such
/// gap and use [`WriteStamp::now`].
#[derive(Debug, Clone, Copy)]
pub struct WriteStamp {
    /// When the underlying observation was made — *not* when it was written.
    pub observed_at: Instant,
    /// What produced the observation.
    pub source: ChangeSource,
}

impl WriteStamp {
    /// Stamp an observation made right now.
    ///
    /// Correct for [`ChangeSource::Event`] and [`ChangeSource::LocalAction`],
    /// where observation and write happen in the same breath.
    pub fn now(source: ChangeSource) -> Self {
        Self {
            observed_at: Instant::now(),
            source,
        }
    }

    /// Stamp an observation made at a known earlier instant.
    ///
    /// Use this for `fetch()`: pass the `Instant` captured *before* the SOAP
    /// request, so a response that lands after a newer event loses to it.
    pub fn observed_at(source: ChangeSource, observed_at: Instant) -> Self {
        Self {
            observed_at,
            source,
        }
    }

    /// Whether this observation is at least as recent as `prev`.
    ///
    /// Strictly newer wins outright. On an exact `Instant` collision the more
    /// authoritative [`ChangeSource`] wins, so an event cannot be displaced by
    /// a `fetch()` that happens to share its timestamp.
    fn supersedes(&self, prev: &WriteStamp) -> bool {
        self.observed_at > prev.observed_at
            || (self.observed_at == prev.observed_at && self.source.rank() >= prev.source.rank())
    }
}

/// Result of attempting to write a property.
///
/// Three outcomes rather than the previous `bool`, because "the value is
/// different" and "this write was allowed to happen at all" are separate
/// questions once writes are ordered. Only `Changed` emits a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    /// Accepted, and the stored value is different than before.
    Changed,
    /// Accepted, but the value was already what was written.
    Unchanged,
    /// Rejected: a strictly newer observation is already stored.
    Stale,
}

impl WriteOutcome {
    /// Whether this write changed the stored value (and so should notify).
    pub fn changed(self) -> bool {
        matches!(self, WriteOutcome::Changed)
    }
}

// ============================================================================
// ChangeEvent - for iter()
// ============================================================================

/// A change event emitted when a watched property changes.
///
/// Carries the new value as a typed [`PropertyChange`], so a consumer draining
/// a backlog observes *every* value the property passed through rather than
/// whatever the store happens to hold by the time it looks. That distinction
/// matters: a `Playing -> Transitioning -> Playing` sequence is three queued
/// events but only one final store value, and re-reading the store would make
/// the middle state — and the fact that anything moved at all — invisible.
///
/// `property_key()` and `service()` are derived from the payload rather than
/// stored beside it, so the two cannot drift apart.
#[derive(Debug, Clone)]
pub struct ChangeEvent {
    /// Speaker or entity that changed
    pub speaker_id: SpeakerId,
    /// The new value, typed
    pub change: PropertyChange,
    /// What produced this value
    pub source: ChangeSource,
    /// When the change was observed
    pub timestamp: Instant,
}

impl ChangeEvent {
    pub fn new(speaker_id: SpeakerId, change: PropertyChange, stamp: WriteStamp) -> Self {
        Self {
            speaker_id,
            change,
            source: stamp.source,
            timestamp: stamp.observed_at,
        }
    }

    /// The key of the property that changed.
    pub fn property_key(&self) -> &'static str {
        self.change.key()
    }

    /// The UPnP service the changed property belongs to.
    pub fn service(&self) -> Service {
        self.change.service()
    }
}

// ============================================================================
// Watch bookkeeping
// ============================================================================

/// The holds on one watched `(speaker_id, property_key)` pair.
///
/// A watch is a *hold*, not a flag: several independent watchers can claim the
/// same pair, and it stays watched until the last of them lets go. Both kinds
/// of hold are counted per watcher and released by that watcher alone:
///
/// - **`direct`** holds come from [`StateManager::register_watch`]: the SDK's
///   polling-fallback and cache-only paths, a `CoordinatorWatch`'s hold on its
///   own speaker, and tests. Each is released by
///   [`StateManager::unregister_watch`], normally from a `CacheOnlyGuard::drop`.
/// - **`subscription`** holds come from `WatchGuard`s, through
///   [`WatchRegistry::register_watch`], and each is released by
///   [`WatchRegistry::unregister_watch`] as its guard drops.
///
/// Releasing by guard rather than by subscription teardown is what makes a
/// dropped watch fall silent: the `(ip, service)` subscription outlives a guard
/// whenever another property, a `CoordinatorWatch`'s private key, or the grace
/// period keeps it open, and its pairs used to keep emitting until it ended.
///
/// They are counted apart because only a `subscription` hold means a live
/// subscription is delivering for the speaker (see `StateWatchRegistry::is_live`).
/// The pair stops being watched, and the entry leaves the map, when both
/// counts are zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WatchHolds {
    /// Number of outstanding `WatchGuard` holds.
    subscription: usize,
    /// Number of outstanding `register_watch` holds.
    direct: usize,
    /// Unique per watch: a pair released and watched again gets a new one, so
    /// a consumer can tell a fresh watch from one that never ended.
    generation: u64,
}

impl WatchHolds {
    fn new() -> Self {
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);
        Self {
            subscription: 0,
            direct: 0,
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
        }
    }

    fn is_held(&self) -> bool {
        self.subscription > 0 || self.direct > 0
    }
}

/// Watch holds per `(speaker_id, property_key)` pair.
pub(crate) type WatchCounts = HashMap<(SpeakerId, &'static str), WatchHolds>;

/// Add one `WatchGuard` hold on `(speaker_id, key)`.
fn retain_subscription_watch(
    watched: &RwLock<WatchCounts>,
    speaker_id: &SpeakerId,
    key: &'static str,
) {
    watched
        .write()
        .entry((speaker_id.clone(), key))
        .or_insert_with(WatchHolds::new)
        .subscription += 1;
}

/// Add one `direct` hold on `(speaker_id, key)`.
pub(crate) fn retain_direct_watch(
    watched: &RwLock<WatchCounts>,
    speaker_id: &SpeakerId,
    key: &'static str,
) {
    watched
        .write()
        .entry((speaker_id.clone(), key))
        .or_insert_with(WatchHolds::new)
        .direct += 1;
}

/// Release one `direct` hold, dropping the entry once no holds remain.
///
/// Releasing a pair that is not held is a no-op: an over-release must not wrap
/// around and resurrect the watch.
pub(crate) fn release_direct_watch(
    watched: &RwLock<WatchCounts>,
    speaker_id: &SpeakerId,
    key: &'static str,
) {
    let mut guard = watched.write();
    let entry_key = (speaker_id.clone(), key);
    if let Some(holds) = guard.get_mut(&entry_key) {
        holds.direct = holds.direct.saturating_sub(1);
        if !holds.is_held() {
            guard.remove(&entry_key);
        }
    }
}

/// Release one `WatchGuard` hold, dropping the entry once no holds remain.
/// Like [`release_direct_watch`], an over-release is a no-op.
fn release_subscription_watch(
    watched: &RwLock<WatchCounts>,
    speaker_id: &SpeakerId,
    key: &'static str,
) {
    let mut guard = watched.write();
    let entry_key = (speaker_id.clone(), key);
    if let Some(holds) = guard.get_mut(&entry_key) {
        holds.subscription = holds.subscription.saturating_sub(1);
        if !holds.is_held() {
            guard.remove(&entry_key);
        }
    }
}

/// The property keys watched so far that belong to `service`.
fn keys_of_service(
    key_to_service: &RwLock<HashMap<&'static str, Service>>,
    service: Service,
) -> Vec<&'static str> {
    key_to_service
        .read()
        .iter()
        .filter(|(_, &svc)| svc == service)
        .map(|(&key, _)| key)
        .collect()
}

/// Whether `(speaker_id, key)` currently has any hold on it.
pub(crate) fn is_pair_watched(
    watched: &WatchCounts,
    speaker_id: &SpeakerId,
    key: &'static str,
) -> bool {
    watched.contains_key(&(speaker_id.clone(), key))
}

/// The generation of the current watch on `(speaker_id, key)`, or `None` if
/// the pair is not watched. It changes whenever the pair is released and
/// watched again, even if nothing happened in between.
pub(crate) fn watch_generation(
    watched: &WatchCounts,
    speaker_id: &SpeakerId,
    key: &'static str,
) -> Option<u64> {
    watched
        .get(&(speaker_id.clone(), key))
        .map(|holds| holds.generation)
}

// ============================================================================
// Internal StateStore
// ============================================================================

/// Internal state storage
pub(crate) struct StateStore {
    /// Speaker metadata
    pub(crate) speakers: HashMap<SpeakerId, SpeakerInfo>,
    /// IP to speaker ID mapping
    pub(crate) ip_to_speaker: HashMap<IpAddr, SpeakerId>,
    /// Property values: (speaker_id, property_key) -> type-erased value
    pub(crate) speaker_props: HashMap<SpeakerId, PropertyBag>,
    /// Group metadata
    pub(crate) groups: HashMap<GroupId, GroupInfo>,
    /// Group properties
    pub(crate) group_props: HashMap<GroupId, PropertyBag>,
    /// Household-wide properties ([`Scope::System`]): one copy, whichever
    /// speaker reported it
    system_props: PropertyBag,
    /// Speaker to group mapping for quick lookups
    pub(crate) speaker_to_group: HashMap<SpeakerId, GroupId>,
    /// Main speaker -> its bonded satellites (Invisible="1" in topology), in
    /// display order
    pub(crate) home_theaters: HashMap<SpeakerId, Vec<SatelliteMember>>,
    /// Group members marked Invisible="1" in topology: the second speaker of
    /// a stereo pair
    pub(crate) invisible_members: HashSet<SpeakerId>,
    /// The last value of each change counter a speaker's events carry, by the
    /// key of the property it stands for (see `Trigger::Counter`)
    counters: HashMap<(SpeakerId, &'static str), u32>,
    /// The latest `PerCoordinator` event of each service that a group member
    /// sent and the coordinator gate dropped. A speaker leaving a group sends
    /// its new state just *before* the topology says it left, so that event is
    /// held here and applied when the speaker becomes a coordinator.
    pub(crate) held: HashMap<(SpeakerId, Service), EnrichedEvent>,
}

impl StateStore {
    pub(crate) fn new() -> Self {
        Self {
            speakers: HashMap::new(),
            ip_to_speaker: HashMap::new(),
            speaker_props: HashMap::new(),
            groups: HashMap::new(),
            group_props: HashMap::new(),
            system_props: PropertyBag::new(),
            speaker_to_group: HashMap::new(),
            home_theaters: HashMap::new(),
            invisible_members: HashSet::new(),
            counters: HashMap::new(),
            held: HashMap::new(),
        }
    }

    /// Record `value` as the counter for `key` on `speaker_id`. Returns whether
    /// it moved: a first value counts as moved, a repeat does not.
    pub(crate) fn record_counter(
        &mut self,
        speaker_id: &SpeakerId,
        key: &'static str,
        value: u32,
    ) -> bool {
        self.counters.insert((speaker_id.clone(), key), value) != Some(value)
    }

    /// Forget the counter for `key` on `speaker_id`, so the next value recorded
    /// counts as moved, whatever it is.
    pub(crate) fn forget_counter(&mut self, speaker_id: &SpeakerId, key: &'static str) {
        self.counters.remove(&(speaker_id.clone(), key));
    }

    /// Drop `speaker_id`'s copy of every value a coordinator owns, and take
    /// the events held for it. Called when the speaker becomes or stops being
    /// a coordinator: values from its time as the other kind no longer
    /// describe it. Their write stamps stay, so a write observed before this
    /// point cannot bring an old value back.
    pub(crate) fn forget_coordinator_values(
        &mut self,
        speaker_id: &SpeakerId,
    ) -> Vec<EnrichedEvent> {
        if let Some(bag) = self.speaker_props.get_mut(speaker_id) {
            bag.forget_coordinator_values();
        }
        self.held
            .extract_if(|(id, _), _| id == speaker_id)
            .map(|(_, event)| event)
            .collect()
    }

    pub(crate) fn add_speaker(&mut self, speaker: SpeakerInfo) {
        let id = speaker.id.clone();
        let ip = speaker.ip_address;
        self.ip_to_speaker.insert(ip, id.clone());
        self.speakers.insert(id.clone(), speaker);
        self.speaker_props
            .entry(id)
            .or_insert_with(PropertyBag::new);
    }

    fn speaker(&self, id: &SpeakerId) -> Option<&SpeakerInfo> {
        self.speakers.get(id)
    }

    fn speakers(&self) -> Vec<SpeakerInfo> {
        self.speakers.values().cloned().collect()
    }

    /// `speaker_id`'s IP as the store knows it, else `fallback_ip`.
    pub(crate) fn speaker_ip(&self, speaker_id: &SpeakerId, fallback_ip: IpAddr) -> IpAddr {
        self.speaker(speaker_id)
            .map_or(fallback_ip, |s| s.ip_address)
    }

    /// The speaker whose `PerCoordinator` subscriptions serve `speaker_id`
    /// (its coordinator, itself when standalone) and that speaker's IP, or
    /// `fallback_ip` when the store does not know it.
    pub(crate) fn coordinator_target(
        &self,
        speaker_id: &SpeakerId,
        fallback_ip: IpAddr,
    ) -> (SpeakerId, IpAddr) {
        let coordinator_id = self.resolve_coordinator(speaker_id);
        let ip = self
            .speaker(&coordinator_id)
            .map_or(fallback_ip, |s| s.ip_address);
        (coordinator_id, ip)
    }

    pub(crate) fn add_group(&mut self, group: GroupInfo) {
        let id = group.id.clone();
        // Update speaker_to_group mapping for all members
        for member_id in &group.member_ids {
            self.speaker_to_group.insert(member_id.clone(), id.clone());
        }
        self.groups.insert(id.clone(), group);
        self.group_props.entry(id).or_insert_with(PropertyBag::new);
    }

    /// Remove and return the property bags of groups that reappear in `next`
    /// with the same ID and the same members, so a topology refresh can carry
    /// them over instead of losing them to [`Self::clear_groups`].
    pub(crate) fn take_unchanged_group_props(
        &mut self,
        next: &[GroupInfo],
    ) -> Vec<(GroupId, PropertyBag)> {
        next.iter()
            .filter(|group| {
                self.groups.get(&group.id).is_some_and(|old| {
                    let old_members: HashSet<_> = old.member_ids.iter().collect();
                    let new_members: HashSet<_> = group.member_ids.iter().collect();
                    old_members == new_members
                })
            })
            .filter_map(|group| {
                self.group_props
                    .remove(&group.id)
                    .map(|bag| (group.id.clone(), bag))
            })
            .collect()
    }

    /// Clear all groups and speaker_to_group mappings
    ///
    /// Used when processing topology updates to replace all group data
    pub(crate) fn clear_groups(&mut self) {
        self.groups.clear();
        self.group_props.clear();
        self.speaker_to_group.clear();
    }

    /// Resolve the coordinator speaker for the given speaker.
    ///
    /// Looks up `speaker_to_group → groups → coordinator_id`.
    /// Returns the speaker's own ID if no group info exists (safe default).
    pub(crate) fn resolve_coordinator(&self, speaker_id: &SpeakerId) -> SpeakerId {
        self.speaker_to_group
            .get(speaker_id)
            .and_then(|gid| self.groups.get(gid))
            .map(|group| group.coordinator_id.clone())
            .unwrap_or_else(|| speaker_id.clone())
    }

    /// Get a property value with coordinator resolution for PerCoordinator services.
    ///
    /// If the property's service is PerCoordinator AND the property scope is Speaker,
    /// reads from the coordinator's speaker_props. Otherwise reads from the
    /// speaker's own props.
    ///
    /// Group-scoped properties (e.g. GroupVolume) come from a PerCoordinator service
    /// but are stored in `group_props`, not `speaker_props`, so they are not resolved
    /// through the coordinator's speaker_props.
    ///
    /// A system-scoped property reads the household copy, whatever the speaker.
    pub(crate) fn get_resolved<P: SonosProperty>(&self, speaker_id: &SpeakerId) -> Option<P> {
        if P::SCOPE == Scope::System {
            self.system_props.get::<P>()
        } else if reads_coordinator::<P>() {
            let coordinator_id = self.resolve_coordinator(speaker_id);
            self.speaker_props.get(&coordinator_id)?.get::<P>()
        } else {
            self.speaker_props.get(speaker_id)?.get::<P>()
        }
    }

    /// What `speaker_id` reads for the coordinator-owned property `key`: its
    /// coordinator's value, as a change. `None` when there is no value, or
    /// `key` is not a coordinator-owned property this store has seen.
    pub(crate) fn resolved_coordinator_owned(
        &self,
        speaker_id: &SpeakerId,
        key: &str,
    ) -> Option<PropertyChange> {
        self.speaker_props
            .get(&self.resolve_coordinator(speaker_id))?
            .coordinator_owned_change(key)
    }

    /// Every speaker that reads `coordinator`'s coordinator-owned values: the
    /// members of the group it coordinates, or just itself.
    pub(crate) fn served_by(&self, coordinator: &SpeakerId) -> Vec<SpeakerId> {
        self.speaker_to_group
            .get(coordinator)
            .and_then(|gid| self.groups.get(gid))
            .filter(|group| group.coordinator_id == *coordinator)
            .map_or_else(
                || vec![coordinator.clone()],
                |group| group.member_ids.clone(),
            )
    }

    /// Resolve which speaker's bag a `set` of `P` for `speaker_id` should target.
    ///
    /// The exact mirror of [`Self::get_resolved`]'s branch, so a write always
    /// lands where the matching read looks. Factored out rather than inlined at
    /// the two sites because the two must not be able to drift apart.
    pub(crate) fn resolve_write_target<P: SonosProperty>(
        &self,
        speaker_id: &SpeakerId,
    ) -> SpeakerId {
        if reads_coordinator::<P>() {
            self.resolve_coordinator(speaker_id)
        } else {
            speaker_id.clone()
        }
    }

    #[cfg(test)]
    pub(crate) fn get<P: Property>(&self, speaker_id: &SpeakerId) -> Option<P> {
        self.speaker_props.get(speaker_id)?.get::<P>()
    }

    pub(crate) fn set<P: SonosProperty>(
        &mut self,
        speaker_id: &SpeakerId,
        value: P,
        stamp: WriteStamp,
    ) -> WriteOutcome {
        if P::SCOPE == Scope::System {
            return self.system_props.set(value, stamp);
        }
        let bag = self
            .speaker_props
            .entry(speaker_id.clone())
            .or_insert_with(PropertyBag::new);
        bag.set(value, stamp)
    }

    /// `group_id`'s stored value of the group-scoped property `key`, as a
    /// change. `None` when there is no value.
    pub(crate) fn group_change(&self, group_id: &GroupId, key: &str) -> Option<PropertyChange> {
        self.group_props.get(group_id)?.change(key)
    }

    pub(crate) fn get_group<P: Property>(&self, group_id: &GroupId) -> Option<P> {
        self.group_props.get(group_id)?.get::<P>()
    }

    pub(crate) fn set_group<P: SonosProperty>(
        &mut self,
        group_id: &GroupId,
        value: P,
        stamp: WriteStamp,
    ) -> WriteOutcome {
        let bag = self
            .group_props
            .entry(group_id.clone())
            .or_insert_with(PropertyBag::new);
        bag.set(value, stamp)
    }

    /// Update a speaker's IP address in the store. Returns the old IP if changed.
    pub(crate) fn update_speaker_ip_address(
        &mut self,
        speaker_id: &SpeakerId,
        new_ip: IpAddr,
    ) -> Option<IpAddr> {
        if let Some(info) = self.speakers.get_mut(speaker_id) {
            let old_ip = info.ip_address;
            if old_ip != new_ip {
                info.ip_address = new_ip;
                return Some(old_ip);
            }
        }
        None
    }

    fn group_count(&self) -> usize {
        self.groups.len()
    }
}

// ============================================================================
// PropertyBag - type-erased property storage
// ============================================================================

pub(crate) struct PropertyBag {
    /// Map<TypeId, Box<dyn Any>> where Any is the property value
    values: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
    /// Provenance of the value currently stored under each `TypeId`.
    ///
    /// Kept in a sibling map rather than boxed alongside the value so the
    /// existing type-erased `values` layout, and its `downcast_ref` reads, stay
    /// exactly as they were.
    stamps: HashMap<TypeId, WriteStamp>,
    /// Every property ever stored here, by key.
    keyed: HashMap<&'static str, Keyed>,
}

/// How a [`PropertyBag`] reads one property back by key.
struct Keyed {
    /// Where its value is in `values`.
    type_id: TypeId,
    /// How to turn its stored value into a `PropertyChange`.
    to_change: ToChange,
    /// Whether a coordinator owns it for its group ([`reads_coordinator`]).
    coordinator_owned: bool,
}

/// Turns a stored value, type-erased, back into the `PropertyChange` it is.
type ToChange = fn(&(dyn Any + Send + Sync)) -> Option<PropertyChange>;

fn to_change<P: SonosProperty>(value: &(dyn Any + Send + Sync)) -> Option<PropertyChange> {
    value.downcast_ref::<P>().and_then(SonosProperty::to_change)
}

impl PropertyBag {
    pub(crate) fn new() -> Self {
        Self {
            values: HashMap::new(),
            stamps: HashMap::new(),
            keyed: HashMap::new(),
        }
    }

    fn forget_coordinator_values(&mut self) {
        for keyed in self.keyed.values().filter(|keyed| keyed.coordinator_owned) {
            self.values.remove(&keyed.type_id);
        }
    }

    /// The stored value of the property `key`, if any.
    fn change(&self, key: &str) -> Option<PropertyChange> {
        let keyed = self.keyed.get(key)?;
        (keyed.to_change)(self.values.get(&keyed.type_id)?.as_ref())
    }

    /// The stored value of the coordinator-owned property `key`, if any.
    fn coordinator_owned_change(&self, key: &str) -> Option<PropertyChange> {
        let keyed = self.keyed.get(key)?;
        keyed.coordinator_owned.then(|| self.change(key))?
    }

    fn get<P: Property>(&self) -> Option<P> {
        let type_id = TypeId::of::<P>();
        self.values
            .get(&type_id)
            .and_then(|boxed| boxed.downcast_ref::<P>())
            .cloned()
    }

    /// Write `value` if `stamp` is not older than what is already stored.
    ///
    /// The staleness check comes *first*: a stale write is rejected outright,
    /// before the equality comparison, so it can neither change the value nor
    /// advance the stamp. Without that ordering a late `fetch()` response would
    /// overwrite a newer event-derived value.
    fn set<P: SonosProperty>(&mut self, value: P, stamp: WriteStamp) -> WriteOutcome {
        let type_id = TypeId::of::<P>();
        self.keyed.entry(P::KEY).or_insert_with(|| Keyed {
            type_id,
            to_change: to_change::<P>,
            coordinator_owned: reads_coordinator::<P>(),
        });

        if let Some(prev) = self.stamps.get(&type_id) {
            if !stamp.supersedes(prev) {
                tracing::debug!(
                    "rejecting stale {:?} write for {}: observed {:?} before the stored {:?} write",
                    stamp.source,
                    P::KEY,
                    stamp.observed_at,
                    prev.source,
                );
                return WriteOutcome::Stale;
            }
        }

        let current = self
            .values
            .get(&type_id)
            .and_then(|boxed| boxed.downcast_ref::<P>());
        let changed = current != Some(&value);

        // Record the stamp even when the value is unchanged: the observation
        // *did* happen and is now the most recent one, so a later write must be
        // ordered against it rather than against some older observation.
        self.stamps.insert(type_id, stamp);

        if changed {
            self.values.insert(type_id, Box::new(value));
            WriteOutcome::Changed
        } else {
            WriteOutcome::Unchanged
        }
    }
}

// ============================================================================
// StateManager - main entry point
// ============================================================================

/// Core state manager with sync-first API
///
/// All public methods are synchronous. Background event processing
/// happens in a dedicated thread.
pub struct StateManager {
    /// Property values storage
    store: Arc<RwLock<StateStore>>,

    /// Watched properties for iter() filtering, reference-counted.
    ///
    /// Counted rather than a plain set because several independent watchers can
    /// hold the same `(speaker_id, property_key)` at once — two widgets watching
    /// one property, an SDK `WatchHandle` alongside a direct `register_watch`, or
    /// a handle reacquired before the previous one has dropped.
    /// With a `HashSet` the *first* release removed the entry and silenced every
    /// remaining watcher; the count means an entry disappears only when the last
    /// watcher lets go.
    watched: Arc<RwLock<WatchCounts>>,

    /// IP to speaker ID mapping (for event worker)
    ip_to_speaker: Arc<RwLock<HashMap<IpAddr, SpeakerId>>>,

    /// Event manager (set-once via OnceLock — enables live events)
    event_manager: OnceLock<Arc<SonosEventManager>>,

    /// Fan-out for change events: every `iter()` is an independent subscriber
    /// receiving every event.
    ///
    /// Replaces the previous single `mpsc::Sender`/shared-`Receiver` pair, under
    /// which two `iter()` loops silently split the stream between them. See
    /// [`EventFanout`].
    fanout: Arc<EventFanout>,

    /// Background event processor handle (lazily spawned)
    _worker: Mutex<Option<JoinHandle<()>>>,

    /// Maps property key → Service, so a subscription teardown can find its
    /// keys and the event worker can tell whether a subscription is live.
    /// Shared with StateWatchRegistry and the event worker via Arc.
    key_to_service: Arc<RwLock<HashMap<&'static str, Service>>>,

    /// Refresh hook (set-once), shared with the event worker.
    refresh: Arc<OnceLock<RefreshFn>>,

    /// Subscriptions that have delivered an update, and whether the latest came
    /// by polling. Written by the event worker from each event's source, cleared
    /// by `StateWatchRegistry` on teardown.
    deliveries: Arc<RwLock<Deliveries>>,

    /// Lazy event manager initialization closure (set-once).
    /// Called by watch() to trigger event manager creation on first use.
    event_init: OnceLock<EventInitFn>,

    /// Watches of coordinator-owned properties, moved by the event worker when
    /// the topology changes a watched speaker's coordinator.
    coordinator_watches: Arc<CoordinatorWatches>,
}

// ============================================================================
// StateWatchRegistry - WatchRegistry impl for SonosEventManager
// ============================================================================

/// Lightweight WatchRegistry implementation wired into the event manager.
///
/// Separated from StateManager because `mpsc::Sender` is `!Sync`,
/// preventing StateManager itself from satisfying `WatchRegistry: Sync`.
/// This struct holds only the Arc-wrapped fields needed for watch management.
/// The event worker shares it, to read the watches and record deliveries only
/// for live subscriptions.
///
/// # Contract this must keep
///
/// `subscription_ended` is called from the event manager's
/// teardown thread **while its subscription pool's lock is held**, or, for
/// the final teardown, from whichever thread drops the last `WatchGuard` or
/// the manager itself. `unregister_watch` runs on whichever thread drops a
/// `WatchGuard`.
/// Every method must therefore stay short and lock-local — `watched`,
/// `ip_to_speaker`, `key_to_service` and `deliveries` only — with no I/O, no waiting on
/// another thread, and no call back into `SonosEventManager`, which would
/// deadlock on that same lock. A panic here is caught and logged; nothing can
/// be done about a hang.
///
/// Note also that `acquire_watch` now calls `register_watch` *after* it has
/// resolved any pending teardown, not before, so a re-acquire racing an expiry
/// is guaranteed to register after the end rather than before it. Nothing
/// here depends on the old order, but an implementor that assumed "register
/// always precedes the matching end" would be wrong.
#[derive(Default)]
pub(crate) struct StateWatchRegistry {
    pub(crate) watched: Arc<RwLock<WatchCounts>>,
    pub(crate) ip_to_speaker: Arc<RwLock<HashMap<IpAddr, SpeakerId>>>,
    pub(crate) key_to_service: Arc<RwLock<HashMap<&'static str, Service>>>,
    pub(crate) deliveries: Arc<RwLock<Deliveries>>,
}

impl WatchRegistry for StateWatchRegistry {
    fn register_watch(&self, speaker_id: &SpeakerId, key: &'static str, service: Service) {
        retain_subscription_watch(&self.watched, speaker_id, key);
        self.key_to_service.write().insert(key, service);
    }

    fn unregister_watch(&self, speaker_id: &SpeakerId, key: &'static str) {
        release_subscription_watch(&self.watched, speaker_id, key);
    }

    fn subscription_ended(&self, ip: IpAddr, service: Service) {
        // The subscription is gone, so whatever delivered its last update no
        // longer describes it. A later subscription to the same pair starts
        // out as events until its own updates say otherwise.
        //
        // Its guards have all released their holds by now: `record_delivery`
        // checks the holds while holding this lock, so an update still in
        // flight is either refused or recorded before this removal.
        self.deliveries.write().remove(&(ip, service));
    }
}

impl StateWatchRegistry {
    /// Whether the speaker at `ip` has a live `service` subscription: a
    /// `WatchGuard` holds one of that service's properties on it.
    ///
    /// Each guard releases its hold as it drops, so an update still in flight
    /// once the last of them has gone finds it dead here.
    pub(crate) fn is_live(&self, ip: IpAddr, service: Service) -> bool {
        // One lock at a time, as the teardown takes them.
        let Some(speaker_id) = self.ip_to_speaker.read().get(&ip).cloned() else {
            return false;
        };
        let keys = keys_of_service(&self.key_to_service, service);
        let watched = self.watched.read();
        keys.into_iter().any(|key| {
            watched
                .get(&(speaker_id.clone(), key))
                .is_some_and(|holds| holds.subscription > 0)
        })
    }
}

impl StateManager {
    /// Create a new StateManager with default settings (sync)
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let manager = StateManager::new();
    /// ```
    pub fn new() -> Self {
        let manager = StateManager {
            store: Arc::new(RwLock::new(StateStore::new())),
            watched: Arc::new(RwLock::new(WatchCounts::new())),
            ip_to_speaker: Arc::new(RwLock::new(HashMap::new())),
            event_manager: OnceLock::new(),
            fanout: Arc::new(EventFanout::new()),
            _worker: Mutex::new(None),
            key_to_service: Arc::new(RwLock::new(HashMap::new())),
            refresh: Arc::new(OnceLock::new()),
            deliveries: Arc::new(RwLock::new(Deliveries::new())),
            event_init: OnceLock::new(),
            coordinator_watches: Arc::new(CoordinatorWatches::default()),
        };
        tracing::debug!("StateManager created");
        manager
    }

    /// Add discovered devices (sync)
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let devices = sonos_discovery::get();
    /// manager.add_devices(devices)?;
    /// ```
    pub fn add_devices(&self, devices: Vec<Device>) -> Result<()> {
        let mut store = self.store.write();
        let mut ip_map = self.ip_to_speaker.write();

        for device in devices {
            let speaker_id = SpeakerId::new(&device.id);
            let ip: IpAddr = device
                .ip_address
                .parse()
                .map_err(|_| StateError::InvalidIpAddress(device.ip_address.clone()))?;

            let friendly_name = if device.room_name.is_empty() || device.room_name == "Unknown" {
                device.name.clone()
            } else {
                device.room_name.clone()
            };

            let info = SpeakerInfo {
                id: speaker_id.clone(),
                name: friendly_name,
                room_name: device.room_name.clone(),
                ip_address: ip,
                port: device.port,
                model_name: device.model_name.clone(),
                boot_seq: 0,
            };

            // Update ip_to_speaker mapping
            ip_map.insert(ip, speaker_id.clone());
            tracing::debug!(
                "added speaker {} at IP {} to ip_to_speaker map",
                speaker_id.as_str(),
                ip
            );

            store.add_speaker(info);
        }

        Ok(())
    }

    /// Get all speaker info
    pub fn speaker_infos(&self) -> Vec<SpeakerInfo> {
        self.store.read().speakers()
    }

    /// Get a specific speaker info by ID
    pub fn speaker_info(&self, speaker_id: &SpeakerId) -> Option<SpeakerInfo> {
        self.store.read().speaker(speaker_id).cloned()
    }

    /// Get speaker IP by ID
    pub fn get_speaker_ip(&self, speaker_id: &SpeakerId) -> Option<IpAddr> {
        self.store.read().speaker(speaker_id).map(|s| s.ip_address)
    }

    /// Get boot_seq for a speaker (used by GroupManagement AddMember)
    pub fn get_boot_seq(&self, speaker_id: &SpeakerId) -> Option<u32> {
        self.store.read().speaker(speaker_id).map(|s| s.boot_seq)
    }

    /// Update a speaker's IP address in both the store and the reverse map.
    pub fn update_speaker_ip(&self, speaker_id: &SpeakerId, new_ip: IpAddr) {
        let old_ip = {
            let mut store = self.store.write();
            store.update_speaker_ip_address(speaker_id, new_ip)
        };
        if let Some(old_ip) = old_ip {
            let mut map = self.ip_to_speaker.write();
            map.remove(&old_ip);
            map.insert(new_ip, speaker_id.clone());
        }
    }

    /// Get all satellite speaker IDs from topology data: every satellite of
    /// every home theater.
    pub fn get_satellite_ids(&self) -> Vec<SpeakerId> {
        self.store
            .read()
            .home_theaters
            .values()
            .flatten()
            .map(|s| s.id.clone())
            .collect()
    }

    /// Get the group members topology marks `Invisible="1"`: the second
    /// speaker of each stereo pair, which the Sonos app shows only as part of
    /// the first.
    pub fn get_invisible_member_ids(&self) -> Vec<SpeakerId> {
        self.store
            .read()
            .invisible_members
            .iter()
            .cloned()
            .collect()
    }

    /// Store the invisible group members from topology data, replacing any
    /// previously stored.
    pub fn set_invisible_members(&self, ids: Vec<SpeakerId>) {
        self.store.write().invisible_members = ids.into_iter().collect();
    }

    /// The satellites bonded to `speaker_id`, in display order (left surround,
    /// right surround, sub). Empty for a speaker with none, and for a
    /// satellite itself.
    pub fn satellites(&self, speaker_id: &SpeakerId) -> Vec<SatelliteMember> {
        self.store
            .read()
            .home_theaters
            .get(speaker_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Store each main speaker's satellites from topology data, replacing any
    /// previously stored.
    ///
    /// Each list is sorted into display order here, so `satellites()` keeps
    /// that promise whatever order the caller supplied.
    pub fn set_home_theaters(&self, mut home_theaters: Vec<(SpeakerId, Vec<SatelliteMember>)>) {
        for (_, sats) in &mut home_theaters {
            sats.sort_by(|a, b| a.role.cmp(&b.role));
        }
        self.store.write().home_theaters = home_theaters.into_iter().collect();
    }

    /// Create a blocking iterator over change events
    ///
    /// Only emits events for properties that have been watched.
    ///
    /// Each call returns an **independent** iterator: every iterator receives
    /// every event, so two event loops both see the whole stream instead of
    /// splitting it between them. An iterator only receives events emitted after
    /// it was created, so take it before the writes you want to observe.
    ///
    /// Each iterator owns an unbounded queue, so a slow consumer never loses an
    /// event and never blocks a fast one — and never drains means never bounded.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // First, watch some properties
    /// speaker.volume.watch()?;
    ///
    /// // Then iterate over changes — the new value rides along on the event
    /// for event in manager.iter() {
    ///     match &event.change {
    ///         PropertyChange::Volume(v) => println!("volume -> {}%", v.value()),
    ///         other => println!("{} changed", other.key()),
    ///     }
    /// }
    /// ```
    pub fn iter(&self) -> ChangeIterator {
        ChangeIterator::new(&self.fanout)
    }

    /// Get current property value (sync, no subscription)
    ///
    /// For PerCoordinator speaker-scoped properties, this transparently reads
    /// from the coordinator's store, so group members see the coordinator's value.
    pub fn get_property<P: SonosProperty>(&self, speaker_id: &SpeakerId) -> Option<P> {
        self.store.read().get_resolved::<P>(speaker_id)
    }

    /// Get current group property value (sync, no subscription)
    pub fn get_group_property<P: Property>(&self, group_id: &GroupId) -> Option<P> {
        self.store.read().get_group::<P>(group_id)
    }

    /// Set a property value
    ///
    /// Updates the property value in the store and emits a change event
    /// if the property is being watched.
    ///
    /// The write is routed the same way [`Self::get_property`] reads: for a
    /// `PerCoordinator` speaker-scoped property, the value lands in the
    /// *coordinator's* bag, because `get_resolved` reads it from there. Writing
    /// the raw `speaker_id` instead put the value in a bag nothing ever reads —
    /// so `speaker.play()` on a grouped member updated a cache entry that
    /// `playback_state.get()` could not see, and the UI kept showing the old
    /// state until an event arrived.
    ///
    /// The notification goes to every speaker that reads the changed bag: the
    /// requesting speaker, and for a coordinator-owned property the
    /// coordinator and every member of its group. A `fetch()` from the
    /// coordinator after a speaker joins its group is often the first value
    /// the new member reads, and the next event repeats it, so it is the only
    /// change its watchers are told of.
    ///
    /// Stamped [`ChangeSource::LocalAction`] as of now. Use
    /// [`Self::set_property_stamped`] for a `fetch()` result, whose observation
    /// predates the write by a full network round trip.
    pub fn set_property<P: SonosProperty>(&self, speaker_id: &SpeakerId, value: P) {
        self.set_property_stamped(
            speaker_id,
            value,
            WriteStamp::now(ChangeSource::LocalAction),
        );
    }

    /// Set a property value with explicit write provenance.
    ///
    /// Rejected without effect if `stamp` is older than the observation already
    /// stored — see [`WriteStamp`]. Returns the outcome so a caller can tell a
    /// rejected write from an accepted one.
    pub fn set_property_stamped<P: SonosProperty>(
        &self,
        speaker_id: &SpeakerId,
        value: P,
        stamp: WriteStamp,
    ) -> WriteOutcome {
        // Resolve and write under one lock: taking the coordinator from a
        // separate read would leave a window in which a topology event regroups
        // the speaker and the write lands in the wrong bag.
        let (readers, outcome) = {
            let mut store = self.store.write();
            let target_id = store.resolve_write_target::<P>(speaker_id);
            let outcome = store.set::<P>(&target_id, value.clone(), stamp);
            let mut readers = if reads_coordinator::<P>() {
                store.served_by(&target_id)
            } else {
                vec![target_id]
            };
            if !readers.contains(speaker_id) {
                readers.push(speaker_id.clone());
            }
            (readers, outcome)
        };

        if outcome.changed() {
            for reader in &readers {
                self.maybe_emit_change(reader, &value, stamp);
            }
        }

        outcome
    }

    /// Set a group property value
    ///
    /// Updates the group property value in the store and emits a change event
    /// if the property is being watched (keyed on the coordinator's speaker ID).
    /// Used by the SDK layer to store group-scoped values fetched via API calls.
    ///
    /// Stamped [`ChangeSource::LocalAction`]; see
    /// [`Self::set_group_property_stamped`] for `fetch()` results.
    pub fn set_group_property<P: SonosProperty>(&self, group_id: &GroupId, value: P) {
        self.set_group_property_stamped(
            group_id,
            value,
            WriteStamp::now(ChangeSource::LocalAction),
        );
    }

    /// Set a group property value with explicit write provenance.
    ///
    /// Rejected without effect if `stamp` is older than the observation already
    /// stored — see [`WriteStamp`].
    pub fn set_group_property_stamped<P: SonosProperty>(
        &self,
        group_id: &GroupId,
        value: P,
        stamp: WriteStamp,
    ) -> WriteOutcome {
        let (outcome, coordinator_id) = {
            let mut store = self.store.write();
            let outcome = store.set_group::<P>(group_id, value.clone(), stamp);
            if !outcome.changed() {
                return outcome;
            }
            let coordinator_id = store.groups.get(group_id).map(|g| g.coordinator_id.clone());
            (outcome, coordinator_id)
        };

        if let Some(coordinator_id) = coordinator_id {
            self.maybe_emit_change(&coordinator_id, &value, stamp);
        }

        outcome
    }

    /// Register a property as watched (called by PropertyHandle::watch)
    ///
    /// Adds one reference. Balanced by [`Self::unregister_watch`]; the property
    /// keeps emitting until every registration has been unregistered.
    pub fn register_watch(&self, speaker_id: &SpeakerId, property_key: &'static str) {
        retain_direct_watch(&self.watched, speaker_id, property_key);
    }

    /// Unregister a property watch
    ///
    /// Releases one reference taken by [`Self::register_watch`]. The property
    /// stops being watched only when the last reference is released, so one
    /// watcher going away cannot silence its siblings. Unregistering something
    /// that was never registered is a no-op.
    pub fn unregister_watch(&self, speaker_id: &SpeakerId, property_key: &'static str) {
        release_direct_watch(&self.watched, speaker_id, property_key);
    }

    /// Whether the `(ip, service)` subscription is currently being delivered by
    /// the polling fallback rather than UPnP events.
    ///
    /// Read from the source of the most recent update for that pair: `true`
    /// once a polled update has arrived, `false` again as soon as a NOTIFY
    /// does (the stream stops polling when events resume). It is `false` before
    /// any update has arrived and after the subscription is torn down, so a
    /// fallback becomes visible with its first polled update, not before.
    pub fn is_polling(&self, ip: IpAddr, service: Service) -> bool {
        self.deliveries.read().get(&(ip, service)) == Some(&Delivery::Poll)
    }

    /// Whether the `(ip, service)` subscription is live and its most recent
    /// update arrived as a UPnP NOTIFY.
    ///
    /// `false` before the subscription's first update, while it polls, and
    /// after it is torn down. A Sonos speaker's first NOTIFY carries every
    /// evented variable, so while this is `true` the values that service
    /// delivers came from the current subscription, not an earlier one or a
    /// poll that does not carry them.
    pub fn is_notified(&self, ip: IpAddr, service: Service) -> bool {
        self.deliveries.read().get(&(ip, service)) == Some(&Delivery::Notify)
    }

    /// Record an update for `(ip, service)` from polling (`polled`) or from a
    /// NOTIFY, exactly as the event worker records one, without applying any
    /// values. For tests: offline, no speaker can make the stream fall back to
    /// polling.
    #[cfg(feature = "test-support")]
    pub fn record_test_delivery(&self, ip: IpAddr, service: Service, polled: bool) {
        use sonos_events::{EnrichedEvent, EventData, EventSource, RegistrationId};
        let event_source = if polled {
            EventSource::PollingDetection {
                poll_interval: std::time::Duration::from_secs(5),
            }
        } else {
            EventSource::UPnPNotification {
                subscription_id: "uuid:test".to_string(),
            }
        };
        // `record_delivery` reads only the source and the pair; the data is a placeholder.
        let event = EnrichedEvent::observed_at(
            RegistrationId::new(0),
            ip,
            service,
            event_source,
            EventData::GroupManagement(Default::default()),
            Instant::now(),
        );
        crate::event_worker::record_delivery(&self.subscriptions(), &event);
    }

    /// Check if a property is being watched
    pub fn is_watched(&self, speaker_id: &SpeakerId, property_key: &'static str) -> bool {
        is_pair_watched(&self.watched.read(), speaker_id, property_key)
    }

    /// Emit a change event if the property is being watched
    fn maybe_emit_change<P: SonosProperty>(
        &self,
        speaker_id: &SpeakerId,
        value: &P,
        stamp: WriteStamp,
    ) {
        let is_watched = is_pair_watched(&self.watched.read(), speaker_id, P::KEY);
        if !is_watched {
            return;
        }

        // A property with no `PropertyChange` variant cannot be carried in an
        // event. Every built-in property has one, so this is unreachable today —
        // but it is a silent dropped notification if a new watchable property
        // forgets to implement `to_change`, so it warns rather than returning
        // quietly.
        let Some(change) = value.to_change() else {
            tracing::warn!(
                "not emitting a change event for {}: no PropertyChange variant \
                 (SonosProperty::to_change returned None)",
                P::KEY
            );
            return;
        };

        self.fanout
            .send(ChangeEvent::new(speaker_id.clone(), change, stamp));
    }

    /// Initialize from topology data
    pub fn initialize(&self, topology: Topology) {
        {
            let mut store = self.store.write();
            for speaker in &topology.speakers {
                store.add_speaker(speaker.clone());
            }
            for group in topology.groups {
                store.add_group(group);
            }
        }
        // Adding a group keeps the values it had, so a group watch that
        // moves here has nothing new to be told.
        let _newly_told = self.coordinator_watches.retarget(&self.store);
    }

    /// Get number of groups
    pub fn group_count(&self) -> usize {
        self.store.read().group_count()
    }

    /// Get all current groups
    ///
    /// Returns all groups in the system. Every speaker is always in a group,
    /// so a single speaker forms a group of one.
    pub fn groups(&self) -> Vec<GroupInfo> {
        self.store.read().groups.values().cloned().collect()
    }

    /// Get a specific group by ID
    pub fn get_group(&self, group_id: &GroupId) -> Option<GroupInfo> {
        self.store.read().groups.get(group_id).cloned()
    }

    /// Get the group a speaker belongs to
    ///
    /// Uses the speaker_to_group mapping for quick lookup.
    pub fn get_group_for_speaker(&self, speaker_id: &SpeakerId) -> Option<GroupInfo> {
        let store = self.store.read();
        let group_id = store.speaker_to_group.get(speaker_id)?;
        store.groups.get(group_id).cloned()
    }

    /// Resolve the subscription target for a PerCoordinator service.
    ///
    /// For PerCoordinator services, returns the coordinator's `(SpeakerId, IpAddr)`
    /// so the SDK can route UPnP subscriptions to the coordinator speaker.
    /// Falls back to the speaker itself if no group data exists.
    ///
    /// For non-PerCoordinator services, returns the speaker's own identity.
    pub fn resolve_subscription_target(
        &self,
        speaker_id: &SpeakerId,
        speaker_ip: IpAddr,
        service: Service,
    ) -> (SpeakerId, IpAddr) {
        if service.scope() == ServiceScope::PerCoordinator {
            let store = self.store.read();
            let coordinator_id = store.resolve_coordinator(speaker_id);
            if coordinator_id == *speaker_id {
                (speaker_id.clone(), speaker_ip)
            } else {
                let coord_ip = store
                    .speaker(&coordinator_id)
                    .map(|s| s.ip_address)
                    .unwrap_or(speaker_ip);
                (coordinator_id, coord_ip)
            }
        } else {
            (speaker_id.clone(), speaker_ip)
        }
    }

    /// Watch the coordinator-owned property `key` of `speaker_id`, whose
    /// `PerCoordinator` `service` is subscribed on the speaker's coordinator.
    ///
    /// Leases that subscription on the coordinator now (the speaker itself when
    /// it is standalone, subscribed at `speaker_ip` if the store does not know
    /// its coordinator's IP) and holds `(speaker_id, key)` in the watched set.
    /// When a topology change gives the speaker another coordinator, the watch
    /// leases the new coordinator's subscription and then releases the old one,
    /// so a subscription other watches share stays open. Dropping the watch
    /// releases whichever lease it holds then.
    ///
    /// # Errors
    ///
    /// [`EventManagerError::WorkerDisconnected`] when events have not been
    /// started with [`Self::start_events`], or the event worker is gone.
    pub fn acquire_coordinator_watch(
        &self,
        speaker_id: &SpeakerId,
        speaker_ip: IpAddr,
        key: &'static str,
        service: Service,
    ) -> std::result::Result<CoordinatorWatch, EventManagerError> {
        self.coordinator_watches.acquire(
            &self.store,
            &self.watched,
            speaker_id,
            speaker_ip,
            key,
            service,
        )
    }

    /// Watch the group-scoped property `key` of `group_id`, whose
    /// `PerCoordinator` `service` is subscribed on the group's coordinator.
    ///
    /// Leases that subscription on the group's coordinator now (`coordinator`
    /// when the store does not know the group) and holds the coordinator's
    /// `(id, key)` in the watched set, since a group's `ChangeEvent`s are
    /// emitted on its coordinator. When a topology change names another
    /// coordinator for the same group id, the watch moves both to it. A watch
    /// whose group id is gone lets go of the old coordinator's pair and both
    /// its leases, so that speaker's next group emits nothing to it and its
    /// subscriptions can close; [`CoordinatorWatch::target`] is `None` until a
    /// topology event names the group id again and the watch takes them back.
    /// Dropping the watch releases whatever it holds then.
    ///
    /// # Errors
    ///
    /// [`EventManagerError::WorkerDisconnected`] when events have not been
    /// started with [`Self::start_events`], or the event worker is gone.
    pub fn acquire_group_watch(
        &self,
        group_id: &GroupId,
        coordinator: (&SpeakerId, IpAddr),
        key: &'static str,
        service: Service,
    ) -> std::result::Result<CoordinatorWatch, EventManagerError> {
        self.coordinator_watches.acquire_group(
            &self.store,
            &self.watched,
            group_id,
            coordinator,
            key,
            service,
        )
    }

    /// Get access to the event manager (if configured)
    ///
    /// This allows PropertyHandle::watch() to open UPnP subscriptions
    /// through the event manager's `acquire_watch()`.
    pub fn event_manager(&self) -> Option<&Arc<SonosEventManager>> {
        self.event_manager.get()
    }

    /// The watch bookkeeping shared by the event manager's registry and the
    /// event worker.
    fn subscriptions(&self) -> StateWatchRegistry {
        StateWatchRegistry {
            watched: Arc::clone(&self.watched),
            ip_to_speaker: Arc::clone(&self.ip_to_speaker),
            key_to_service: Arc::clone(&self.key_to_service),
            deliveries: Arc::clone(&self.deliveries),
        }
    }

    /// Start UPnP events for this StateManager: create its event manager (a
    /// worker thread with its own runtime and callback server) and the thread
    /// that applies events to the store.
    ///
    /// Only the first call does anything; later calls are no-ops.
    pub fn start_events(&self) {
        let mut created = None;
        self.event_manager.get_or_init(|| {
            // The registry goes in at construction, so no watch can be
            // acquired before it is wired: `event_manager()` returns nothing
            // until this closure has returned.
            let registry = Arc::new(self.subscriptions());
            let (em, events) = SonosEventManager::new(Arc::clone(&registry) as _);
            created = Some((events, registry));
            let em = Arc::new(em);
            self.coordinator_watches.set_manager(&em);
            em
        });
        let Some((events, subscriptions)) = created else {
            tracing::debug!("events already started, ignoring");
            return;
        };

        // Pass the receiver, not the manager: the thread must not keep the
        // manager alive, or dropping this StateManager would never tear it down.
        let worker = spawn_state_event_worker(
            events,
            Arc::clone(&self.store),
            Arc::clone(&self.fanout),
            Arc::clone(&self.refresh),
            subscriptions,
            Arc::clone(&self.coordinator_watches),
        );
        info!("state event worker started (lazy init)");

        if let Ok(mut w) = self._worker.lock() {
            *w = Some(worker);
        }
    }

    /// Install the hook that fetches a speaker's property again.
    ///
    /// Called once by `sonos-sdk` at construction; later calls are no-ops.
    pub fn set_refresh(&self, f: RefreshFn) {
        let _ = self.refresh.set(f);
    }

    /// Ask for the property `key` of `speaker_id` to be fetched again, if a
    /// refresh hook is installed. Returns immediately; the fetch happens
    /// elsewhere.
    pub fn request_refresh(&self, speaker_id: &SpeakerId, key: &'static str) {
        if let Some(refresh) = self.refresh.get() {
            refresh(speaker_id, key);
        }
    }

    /// Report that a refresh of `key` on `speaker_id` did not land (the fetch
    /// failed or could not start). A property refreshed when a counter moves
    /// would otherwise stay stale until the counter moves again, because the
    /// next events repeat the value already recorded; forgetting it makes the
    /// next event or poll that carries the counter fetch again.
    pub fn refresh_failed(&self, speaker_id: &SpeakerId, key: &'static str) {
        self.store.write().forget_counter(speaker_id, key);
    }

    /// Set the lazy event manager initialization closure.
    ///
    /// Called once by `SonosSystem::from_devices_inner()` after construction.
    /// Subsequent calls are no-ops (OnceLock semantics).
    pub fn set_event_init(&self, f: EventInitFn) {
        let _ = self.event_init.set(f);
    }

    /// Get the event init closure (if set).
    ///
    /// Used by `PropertyHandle::watch()` and `GroupPropertyHandle::watch()`
    /// to trigger lazy event manager creation on first use.
    pub fn event_init(&self) -> Option<&EventInitFn> {
        self.event_init.get()
    }
}

impl Default for StateManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iter::ChangeIterator;
    use crate::property::{GroupVolume, PlaybackState, Volume};
    use sonos_api::Service;

    /// An event-sourced stamp for "now", for tests that only need a valid one.
    fn test_stamp() -> WriteStamp {
        WriteStamp::now(ChangeSource::Event)
    }

    #[test]
    fn test_failed_refresh_makes_the_next_repeat_count_as_moved() {
        let manager = StateManager::new();
        let speaker = SpeakerId::new("RINCON_A");
        let key = crate::property::SleepTimer::KEY;
        let record = |value| manager.store.write().record_counter(&speaker, key, value);
        assert!(record(3), "the first value seen");
        assert!(!record(3), "a repeat");

        manager.refresh_failed(&speaker, key);

        assert!(
            record(3),
            "after a failed refresh, the repeat fetches again"
        );
    }

    #[test]
    fn test_state_manager_creation() {
        let manager = StateManager::new();
        assert!(manager.speaker_infos().is_empty());
    }

    #[test]
    fn test_add_devices() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_123".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        manager.add_devices(devices).unwrap();
        assert_eq!(manager.speaker_infos().len(), 1);
    }

    #[test]
    fn test_property_storage() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_123".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        let speaker_id = SpeakerId::new("RINCON_123");

        // Initially None
        assert!(manager.get_property::<Volume>(&speaker_id).is_none());

        // Set value
        manager.set_property(&speaker_id, Volume::new(50));
        assert_eq!(
            manager.get_property::<Volume>(&speaker_id),
            Some(Volume::new(50))
        );
    }

    #[test]
    fn test_watch_registration() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_123".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        let speaker_id = SpeakerId::new("RINCON_123");

        // Not watched initially
        assert!(!manager.is_watched(&speaker_id, "volume"));

        // Register watch
        manager.register_watch(&speaker_id, "volume");
        assert!(manager.is_watched(&speaker_id, "volume"));

        // Unregister watch
        manager.unregister_watch(&speaker_id, "volume");
        assert!(!manager.is_watched(&speaker_id, "volume"));
    }

    #[test]
    fn test_change_event_emission() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_123".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        let speaker_id = SpeakerId::new("RINCON_123");

        // Register watch
        manager.register_watch(&speaker_id, "volume");

        // Subscribe before writing: an iterator receives events emitted after
        // it exists, not a replay of everything since the manager was built.
        let iter = manager.iter();

        // Set property (should emit event)
        manager.set_property(&speaker_id, Volume::new(75));
        let event = iter.recv_timeout(std::time::Duration::from_millis(100));
        assert!(event.is_some());

        let event = event.unwrap();
        assert_eq!(event.speaker_id.as_str(), "RINCON_123");
        assert_eq!(event.property_key(), "volume");
    }

    /// A queue can hold hundreds of tracks. Every iterator's event and the
    /// store share one copy of them rather than each holding its own.
    #[test]
    fn list_change_shares_one_copy_across_iterators_and_store() {
        use crate::property::{Queue, QueueItem};

        let manager = StateManager::new();
        manager
            .add_devices(vec![Device {
                id: "RINCON_123".to_string(),
                name: "Basement".to_string(),
                room_name: "Basement".to_string(),
                ip_address: "192.168.1.100".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            }])
            .unwrap();
        let speaker_id = SpeakerId::new("RINCON_123");
        manager.register_watch(&speaker_id, Queue::KEY);
        let iters: Vec<_> = (0..3).map(|_| manager.iter()).collect();

        let items = (1..=229).map(QueueItem::new).collect();
        manager.set_property(&speaker_id, Queue::new(items, 48));

        let first_track = |queue: &Queue| std::ptr::from_ref(queue.iter().next().unwrap());
        let stored = first_track(&manager.get_property::<Queue>(&speaker_id).unwrap());
        for iter in &iters {
            let event = iter.try_recv().expect("each iterator gets the change");
            let PropertyChange::Queue(queue) = &event.change else {
                panic!("expected a queue change, got {:?}", event.change);
            };
            assert_eq!(first_track(queue), stored);
        }
    }

    #[test]
    fn test_set_group_property_emits_change_event() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_123".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        let speaker_id = SpeakerId::new("RINCON_123");
        let group_id = GroupId::new("RINCON_123:1");

        // Add group so coordinator lookup works
        {
            let mut store = manager.store.write();
            store.add_group(GroupInfo::new(
                group_id.clone(),
                speaker_id.clone(),
                vec![speaker_id.clone()],
            ));
        }

        // Register watch on coordinator for group_volume
        manager.register_watch(&speaker_id, "group_volume");

        let iter = manager.iter();

        // Set group property (should emit event via coordinator)
        manager.set_group_property(&group_id, GroupVolume::new(80));

        // Verify event was emitted
        let event = iter.recv_timeout(std::time::Duration::from_millis(100));
        assert!(event.is_some());

        let event = event.unwrap();
        assert_eq!(event.speaker_id.as_str(), "RINCON_123");
        assert_eq!(event.property_key(), "group_volume");
        assert_eq!(event.service(), Service::GroupRenderingControl);
    }

    #[test]
    fn test_set_group_property_no_event_when_unwatched() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_123".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        let speaker_id = SpeakerId::new("RINCON_123");
        let group_id = GroupId::new("RINCON_123:1");

        {
            let mut store = manager.store.write();
            store.add_group(GroupInfo::new(
                group_id.clone(),
                speaker_id.clone(),
                vec![speaker_id.clone()],
            ));
        }

        let iter = manager.iter();

        // Don't register any watch
        manager.set_group_property(&group_id, GroupVolume::new(50));
        let event = iter.recv_timeout(std::time::Duration::from_millis(100));
        assert!(event.is_none());
    }

    // ========================================================================
    // StateStore Group Operations Tests
    // ========================================================================

    #[test]
    fn test_add_group_updates_speaker_to_group() {
        let mut store = StateStore::new();

        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");
        let group_id = GroupId::new("RINCON_111:1");

        let group = GroupInfo::new(
            group_id.clone(),
            speaker1.clone(),
            vec![speaker1.clone(), speaker2.clone()],
        );

        store.add_group(group);

        // Verify speaker_to_group mapping is updated for all members
        assert_eq!(store.speaker_to_group.get(&speaker1), Some(&group_id));
        assert_eq!(store.speaker_to_group.get(&speaker2), Some(&group_id));
    }

    #[test]
    fn test_add_group_single_speaker() {
        let mut store = StateStore::new();

        let speaker = SpeakerId::new("RINCON_333");
        let group_id = GroupId::new("RINCON_333:1");

        let group = GroupInfo::new(group_id.clone(), speaker.clone(), vec![speaker.clone()]);

        store.add_group(group.clone());

        // Verify speaker_to_group mapping
        assert_eq!(store.speaker_to_group.get(&speaker), Some(&group_id));

        // Verify group is stored
        assert_eq!(store.groups.get(&group_id), Some(&group));
    }

    #[test]
    fn test_clear_groups_removes_all_group_data() {
        let mut store = StateStore::new();

        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");
        let group_id = GroupId::new("RINCON_111:1");

        let group = GroupInfo::new(
            group_id.clone(),
            speaker1.clone(),
            vec![speaker1.clone(), speaker2.clone()],
        );

        store.add_group(group);

        // Verify data exists
        assert!(!store.groups.is_empty());
        assert!(!store.speaker_to_group.is_empty());

        // Clear groups
        store.clear_groups();

        // Verify all group data is cleared
        assert!(store.groups.is_empty());
        assert!(store.group_props.is_empty());
        assert!(store.speaker_to_group.is_empty());
    }

    #[test]
    fn test_clear_groups_then_add_new_groups() {
        let mut store = StateStore::new();

        // Add initial group
        let speaker1 = SpeakerId::new("RINCON_111");
        let group1_id = GroupId::new("RINCON_111:1");
        let group1 = GroupInfo::new(group1_id.clone(), speaker1.clone(), vec![speaker1.clone()]);
        store.add_group(group1);

        // Clear and add new group
        store.clear_groups();

        let speaker2 = SpeakerId::new("RINCON_222");
        let group2_id = GroupId::new("RINCON_222:1");
        let group2 = GroupInfo::new(group2_id.clone(), speaker2.clone(), vec![speaker2.clone()]);
        store.add_group(group2.clone());

        // Verify old group is gone, new group exists
        assert!(!store.groups.contains_key(&group1_id));
        assert_eq!(store.groups.get(&group2_id), Some(&group2));

        // Verify speaker_to_group is updated correctly
        assert!(!store.speaker_to_group.contains_key(&speaker1));
        assert_eq!(store.speaker_to_group.get(&speaker2), Some(&group2_id));
    }

    // ========================================================================
    // StateManager Group Methods Tests
    // ========================================================================

    #[test]
    fn test_state_manager_groups_returns_all_groups() {
        let manager = StateManager::new();

        // Add devices
        let devices = vec![
            Device {
                id: "RINCON_111".to_string(),
                name: "Living Room".to_string(),
                room_name: "Living Room".to_string(),
                ip_address: "192.168.1.100".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
            Device {
                id: "RINCON_222".to_string(),
                name: "Kitchen".to_string(),
                room_name: "Kitchen".to_string(),
                ip_address: "192.168.1.101".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
        ];
        manager.add_devices(devices).unwrap();

        // Create groups via initialize
        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");
        let group1 = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            speaker1.clone(),
            vec![speaker1.clone()],
        );
        let group2 = GroupInfo::new(
            GroupId::new("RINCON_222:1"),
            speaker2.clone(),
            vec![speaker2.clone()],
        );

        let topology = Topology::new(
            manager.speaker_infos(),
            vec![group1.clone(), group2.clone()],
        );
        manager.initialize(topology);

        // Verify groups() returns all groups
        let groups = manager.groups();
        assert_eq!(groups.len(), 2);

        // Verify both groups are present (order may vary)
        let group_ids: Vec<_> = groups.iter().map(|g| g.id.clone()).collect();
        assert!(group_ids.contains(&GroupId::new("RINCON_111:1")));
        assert!(group_ids.contains(&GroupId::new("RINCON_222:1")));
    }

    #[test]
    fn test_state_manager_groups_returns_empty_when_no_groups() {
        let manager = StateManager::new();

        // No groups added
        let groups = manager.groups();
        assert!(groups.is_empty());
    }

    #[test]
    fn test_state_manager_get_group_returns_correct_group() {
        let manager = StateManager::new();

        // Add device
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        // Create group via initialize
        let speaker = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");
        let group = GroupInfo::new(group_id.clone(), speaker.clone(), vec![speaker.clone()]);

        let topology = Topology::new(manager.speaker_infos(), vec![group.clone()]);
        manager.initialize(topology);

        // Verify get_group returns the correct group
        let found = manager.get_group(&group_id);
        assert!(found.is_some());
        assert_eq!(found.unwrap(), group);
    }

    #[test]
    fn test_state_manager_get_group_returns_none_for_unknown() {
        let manager = StateManager::new();

        // No groups added
        let unknown_id = GroupId::new("RINCON_UNKNOWN:1");
        let found = manager.get_group(&unknown_id);
        assert!(found.is_none());
    }

    #[test]
    fn test_state_manager_get_group_for_speaker_returns_correct_group() {
        let manager = StateManager::new();

        // Add devices
        let devices = vec![
            Device {
                id: "RINCON_111".to_string(),
                name: "Living Room".to_string(),
                room_name: "Living Room".to_string(),
                ip_address: "192.168.1.100".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
            Device {
                id: "RINCON_222".to_string(),
                name: "Kitchen".to_string(),
                room_name: "Kitchen".to_string(),
                ip_address: "192.168.1.101".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
        ];
        manager.add_devices(devices).unwrap();

        // Create a group with both speakers
        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");
        let group_id = GroupId::new("RINCON_111:1");
        let group = GroupInfo::new(
            group_id.clone(),
            speaker1.clone(),
            vec![speaker1.clone(), speaker2.clone()],
        );

        let topology = Topology::new(manager.speaker_infos(), vec![group.clone()]);
        manager.initialize(topology);

        // Verify get_group_for_speaker returns the correct group for both speakers
        let found1 = manager.get_group_for_speaker(&speaker1);
        assert!(found1.is_some());
        assert_eq!(found1.unwrap(), group);

        let found2 = manager.get_group_for_speaker(&speaker2);
        assert!(found2.is_some());
        assert_eq!(found2.unwrap(), group);
    }

    #[test]
    fn test_state_manager_get_group_for_speaker_returns_none_for_unknown() {
        let manager = StateManager::new();

        // No groups added
        let unknown_speaker = SpeakerId::new("RINCON_UNKNOWN");
        let found = manager.get_group_for_speaker(&unknown_speaker);
        assert!(found.is_none());
    }

    #[test]
    fn test_state_manager_group_methods_consistency() {
        let manager = StateManager::new();

        // Add device
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        // Create group via initialize
        let speaker = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");
        let group = GroupInfo::new(group_id.clone(), speaker.clone(), vec![speaker.clone()]);

        let topology = Topology::new(manager.speaker_infos(), vec![group.clone()]);
        manager.initialize(topology);

        // Verify all three methods return consistent data
        let groups = manager.groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0], group);

        let by_id = manager.get_group(&group_id);
        assert_eq!(by_id, Some(group.clone()));

        let by_speaker = manager.get_group_for_speaker(&speaker);
        assert_eq!(by_speaker, Some(group.clone()));

        // All should return the same group
        assert_eq!(groups[0], by_id.unwrap());
        assert_eq!(groups[0], by_speaker.unwrap());
    }

    // ========================================================================
    // boot_seq Tests
    // ========================================================================

    #[test]
    fn test_get_boot_seq_returns_none_for_unknown_speaker() {
        let manager = StateManager::new();
        let unknown = SpeakerId::new("RINCON_UNKNOWN");
        assert!(manager.get_boot_seq(&unknown).is_none());
    }

    #[test]
    fn test_boot_seq_defaults_to_zero_for_new_speaker() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_123".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        let speaker_id = SpeakerId::new("RINCON_123");

        // Before any topology event, boot_seq should be 0
        assert_eq!(manager.get_boot_seq(&speaker_id), Some(0));
    }

    // ========================================================================
    // StateWatchRegistry Tests
    // ========================================================================

    /// A registry over one speaker at `192.168.1.100`, with its watched set.
    fn one_speaker_registry() -> (StateWatchRegistry, SpeakerId, IpAddr) {
        let ip: IpAddr = "192.168.1.100".parse().unwrap();
        let speaker_id = SpeakerId::new("RINCON_123");
        let registry = StateWatchRegistry {
            ip_to_speaker: Arc::new(RwLock::new(HashMap::from([(ip, speaker_id.clone())]))),
            ..Default::default()
        };
        (registry, speaker_id, ip)
    }

    /// Dropping a guard releases its own pair at once, whatever else holds the
    /// subscription open: the sibling on the same service keeps emitting.
    #[test]
    fn test_unregister_watch_releases_only_that_pair() {
        let (registry, speaker_id, ip) = one_speaker_registry();
        registry.register_watch(&speaker_id, "volume", Service::RenderingControl);
        registry.register_watch(&speaker_id, "mute", Service::RenderingControl);

        registry.unregister_watch(&speaker_id, "volume");

        let w = registry.watched.read();
        assert!(!is_pair_watched(&w, &speaker_id, "volume"));
        assert!(is_pair_watched(&w, &speaker_id, "mute"));
        drop(w);
        assert!(registry.is_live(ip, Service::RenderingControl));
    }

    /// Two guards on one pair: the first drop must not silence the second, and
    /// an over-release must not wrap around and resurrect the watch.
    #[test]
    fn test_unregister_watch_counts_guards_per_pair() {
        let (registry, speaker_id, ip) = one_speaker_registry();
        registry.register_watch(&speaker_id, "volume", Service::RenderingControl);
        registry.register_watch(&speaker_id, "volume", Service::RenderingControl);

        registry.unregister_watch(&speaker_id, "volume");
        assert!(is_pair_watched(
            &registry.watched.read(),
            &speaker_id,
            "volume"
        ));

        registry.unregister_watch(&speaker_id, "volume");
        registry.unregister_watch(&speaker_id, "volume");
        assert!(!is_pair_watched(
            &registry.watched.read(),
            &speaker_id,
            "volume"
        ));
        assert!(!registry.is_live(ip, Service::RenderingControl));
    }

    /// A guard's release leaves the pair's `direct` holds alone. The pair is
    /// still watched, but no guard means no live subscription.
    #[test]
    fn test_unregister_watch_keeps_directly_held_watches() {
        let (registry, speaker_id, ip) = one_speaker_registry();
        registry.register_watch(&speaker_id, "volume", Service::RenderingControl);
        retain_direct_watch(&registry.watched, &speaker_id, "volume");

        registry.unregister_watch(&speaker_id, "volume");

        assert!(is_pair_watched(
            &registry.watched.read(),
            &speaker_id,
            "volume"
        ));
        assert!(!registry.is_live(ip, Service::RenderingControl));
    }

    // ========================================================================
    // Watch reference counting
    // ========================================================================

    /// Two watchers on the *same* property: the first release must not silence
    /// the second, and the second must actually clear it.
    ///
    /// This is the arithmetic behind the sibling-survival guarantee. With a
    /// plain `HashSet` the first `unregister_watch` removed the only entry, so
    /// watcher two went quiet while still holding its handle.
    #[test]
    fn test_watch_refcount_survives_partial_release() {
        let manager = StateManager::new();
        let speaker_id = SpeakerId::new("RINCON_123");

        manager.register_watch(&speaker_id, "volume");
        manager.register_watch(&speaker_id, "volume");
        assert!(manager.is_watched(&speaker_id, "volume"));

        // One watcher goes away; the other still holds a reference.
        manager.unregister_watch(&speaker_id, "volume");
        assert!(
            manager.is_watched(&speaker_id, "volume"),
            "one of two watchers released — the property must stay watched"
        );

        // Last watcher goes away.
        manager.unregister_watch(&speaker_id, "volume");
        assert!(!manager.is_watched(&speaker_id, "volume"));

        // Over-release must not wrap around and resurrect the watch.
        manager.unregister_watch(&speaker_id, "volume");
        assert!(!manager.is_watched(&speaker_id, "volume"));
    }

    /// A torn-down subscription forgets its deliveries, so the next
    /// subscription to the same pair does not report a fallback it never had,
    /// and the speaker's own topology view no longer counts as arriving.
    #[test]
    fn test_subscription_ended_forgets_deliveries_for_that_subscription_only() {
        let ip: IpAddr = "192.168.1.100".parse().unwrap();
        let deliveries = Arc::new(RwLock::new(Deliveries::from([
            ((ip, Service::RenderingControl), Delivery::Poll),
            ((ip, Service::AVTransport), Delivery::Poll),
        ])));
        let registry = StateWatchRegistry {
            watched: Default::default(),
            ip_to_speaker: Default::default(),
            key_to_service: Default::default(),
            deliveries: Arc::clone(&deliveries),
        };

        registry.subscription_ended(ip, Service::RenderingControl);

        let deliveries = deliveries.read();
        assert!(!deliveries.contains_key(&(ip, Service::RenderingControl)));
        assert!(deliveries.contains_key(&(ip, Service::AVTransport)));
    }

    // ========================================================================
    // set_property / get_property symmetry
    // ========================================================================

    /// A manager with two speakers grouped: `(manager, coordinator, member)`.
    fn grouped_manager() -> (StateManager, SpeakerId, SpeakerId) {
        let manager = StateManager::new();

        let devices = vec![
            Device {
                id: "RINCON_COORD".to_string(),
                name: "Living Room".to_string(),
                room_name: "Living Room".to_string(),
                ip_address: "192.168.1.100".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
            Device {
                id: "RINCON_MEMBER".to_string(),
                name: "Kitchen".to_string(),
                room_name: "Kitchen".to_string(),
                ip_address: "192.168.1.101".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
        ];
        manager.add_devices(devices).unwrap();

        let coordinator = SpeakerId::new("RINCON_COORD");
        let member = SpeakerId::new("RINCON_MEMBER");
        let group_id = GroupId::new("RINCON_COORD:1");
        let topology = Topology::new(
            manager.speaker_infos(),
            vec![GroupInfo::new(
                group_id,
                coordinator.clone(),
                vec![coordinator.clone(), member.clone()],
            )],
        );
        manager.initialize(topology);
        (manager, coordinator, member)
    }

    /// `set_property` must write where `get_property` reads.
    ///
    /// For a `PerCoordinator` speaker-scoped property, `get_resolved` reads the
    /// *coordinator's* bag. Writing the raw `speaker_id` therefore stored the
    /// value where nothing would ever look: `speaker.play()` on a grouped member
    /// updated a bag no reader consults, so the optimistic cache update was
    /// invisible from both the member and the coordinator.
    #[test]
    fn test_set_property_on_group_member_is_readable_from_both() {
        let (manager, coordinator, member) = grouped_manager();

        // Write through the *member* — what speaker.play() does on a grouped
        // speaker. PlaybackState is AVTransport (PerCoordinator) + Speaker scope.
        manager.set_property(&member, PlaybackState::Playing);

        assert_eq!(
            manager.get_property::<PlaybackState>(&member),
            Some(PlaybackState::Playing),
            "the member must be able to read back what it just wrote"
        );
        assert_eq!(
            manager.get_property::<PlaybackState>(&coordinator),
            Some(PlaybackState::Playing),
            "the write belongs in the coordinator's bag, which is where reads resolve"
        );

        // A PerSpeaker property written on the member stays on the member.
        manager.set_property(&member, Volume::new(33));
        assert_eq!(
            manager.get_property::<Volume>(&member),
            Some(Volume::new(33))
        );
        assert_eq!(
            manager.get_property::<Volume>(&coordinator),
            None,
            "PerSpeaker writes must not be redirected to the coordinator"
        );
    }

    /// The refetch after a speaker joins a group writes the coordinator's
    /// value, which is often the first the new member reads; the next NOTIFY
    /// repeats it. So a member watching the value must be told by the write.
    #[test]
    fn test_set_property_on_coordinator_tells_watching_members() {
        let (manager, coordinator, member) = grouped_manager();
        manager.register_watch(&member, PlaybackState::KEY);
        let iter = manager.iter();

        manager.set_property(&coordinator, PlaybackState::Paused);

        let told: Vec<SpeakerId> = iter.try_iter().map(|event| event.speaker_id).collect();
        assert_eq!(told, vec![member]);
    }

    // ========================================================================
    // resolve_coordinator Tests
    // ========================================================================

    #[test]
    fn test_resolve_coordinator_for_standalone_speaker() {
        let mut store = StateStore::new();

        let speaker = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");

        store.add_speaker(SpeakerInfo {
            id: speaker.clone(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".parse().unwrap(),
            port: 1400,
            model_name: "Test".to_string(),
            boot_seq: 0,
        });
        store.add_group(GroupInfo::new(
            group_id,
            speaker.clone(),
            vec![speaker.clone()],
        ));

        // Standalone speaker is its own coordinator
        assert_eq!(store.resolve_coordinator(&speaker), speaker);
    }

    #[test]
    fn test_resolve_coordinator_for_group_member() {
        let mut store = StateStore::new();

        let coordinator = SpeakerId::new("RINCON_COORD");
        let member = SpeakerId::new("RINCON_MEMBER");
        let group_id = GroupId::new("RINCON_COORD:1");

        store.add_group(GroupInfo::new(
            group_id,
            coordinator.clone(),
            vec![coordinator.clone(), member.clone()],
        ));

        // Member resolves to the coordinator
        assert_eq!(store.resolve_coordinator(&member), coordinator);
        // Coordinator resolves to itself
        assert_eq!(store.resolve_coordinator(&coordinator), coordinator);
    }

    #[test]
    fn test_resolve_coordinator_no_group_data() {
        let store = StateStore::new();

        let speaker = SpeakerId::new("RINCON_UNKNOWN");

        // No group data — falls back to speaker's own ID
        assert_eq!(store.resolve_coordinator(&speaker), speaker);
    }

    // ========================================================================
    // get_resolved Tests
    // ========================================================================

    #[test]
    fn test_get_resolved_per_coordinator_reads_from_coordinator() {
        let mut store = StateStore::new();

        let coordinator = SpeakerId::new("RINCON_COORD");
        let member = SpeakerId::new("RINCON_MEMBER");
        let group_id = GroupId::new("RINCON_COORD:1");

        store.add_speaker(SpeakerInfo {
            id: coordinator.clone(),
            name: "Coord".to_string(),
            room_name: "Coord".to_string(),
            ip_address: "192.168.1.100".parse().unwrap(),
            port: 1400,
            model_name: "Test".to_string(),
            boot_seq: 0,
        });
        store.add_speaker(SpeakerInfo {
            id: member.clone(),
            name: "Member".to_string(),
            room_name: "Member".to_string(),
            ip_address: "192.168.1.101".parse().unwrap(),
            port: 1400,
            model_name: "Test".to_string(),
            boot_seq: 0,
        });
        store.add_group(GroupInfo::new(
            group_id,
            coordinator.clone(),
            vec![coordinator.clone(), member.clone()],
        ));

        // Set PlaybackState only on coordinator
        store.set(&coordinator, PlaybackState::Playing, test_stamp());

        // get_resolved on member should return coordinator's value (PerCoordinator + Speaker scope)
        let resolved: Option<PlaybackState> = store.get_resolved(&member);
        assert_eq!(resolved, Some(PlaybackState::Playing));

        // Direct get on member should return None (no data copied)
        let direct: Option<PlaybackState> = store.get(&member);
        assert_eq!(direct, None);
    }

    #[test]
    fn test_get_resolved_per_speaker_reads_own_props() {
        let mut store = StateStore::new();

        let coordinator = SpeakerId::new("RINCON_COORD");
        let member = SpeakerId::new("RINCON_MEMBER");
        let group_id = GroupId::new("RINCON_COORD:1");

        store.add_speaker(SpeakerInfo {
            id: coordinator.clone(),
            name: "Coord".to_string(),
            room_name: "Coord".to_string(),
            ip_address: "192.168.1.100".parse().unwrap(),
            port: 1400,
            model_name: "Test".to_string(),
            boot_seq: 0,
        });
        store.add_speaker(SpeakerInfo {
            id: member.clone(),
            name: "Member".to_string(),
            room_name: "Member".to_string(),
            ip_address: "192.168.1.101".parse().unwrap(),
            port: 1400,
            model_name: "Test".to_string(),
            boot_seq: 0,
        });
        store.add_group(GroupInfo::new(
            group_id,
            coordinator.clone(),
            vec![coordinator.clone(), member.clone()],
        ));

        // Set Volume on coordinator only (PerSpeaker service)
        store.set(&coordinator, Volume::new(80), test_stamp());

        // get_resolved on member should NOT resolve to coordinator for PerSpeaker
        let resolved: Option<Volume> = store.get_resolved(&member);
        assert_eq!(resolved, None);

        // get_resolved on coordinator returns its own value
        let coord_resolved: Option<Volume> = store.get_resolved(&coordinator);
        assert_eq!(coord_resolved, Some(Volume::new(80)));
    }

    #[test]
    fn test_system_property_reads_the_same_through_every_speaker() {
        use crate::property::{Alarm, Alarms};

        let manager = StateManager::new();
        let kitchen = SpeakerId::new("RINCON_KITCHEN");
        let office = SpeakerId::new("RINCON_OFFICE");
        let alarms = Alarms::new(vec![Alarm::new(4, kitchen.clone())]);

        manager.set_property(&kitchen, alarms.clone());

        assert_eq!(
            manager.get_property::<Alarms>(&office),
            Some(alarms.clone())
        );
        assert_eq!(manager.get_property::<Alarms>(&kitchen), Some(alarms));
    }

    #[test]
    fn test_update_speaker_ip() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Office".to_string(),
            room_name: "Office".to_string(),
            ip_address: "192.168.4.198".to_string(),
            port: 1400,
            model_name: "Roam 2".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        let speaker_id = SpeakerId::new("RINCON_111");
        let old_ip: IpAddr = "192.168.4.198".parse().unwrap();
        let new_ip: IpAddr = "192.168.4.200".parse().unwrap();

        // Verify initial state
        assert_eq!(manager.get_speaker_ip(&speaker_id), Some(old_ip));

        // Update IP
        manager.update_speaker_ip(&speaker_id, new_ip);

        // Verify forward map updated
        assert_eq!(manager.get_speaker_ip(&speaker_id), Some(new_ip));

        // Verify reverse map updated (old IP removed, new IP present)
        let ip_map = manager.ip_to_speaker.read();
        assert!(!ip_map.contains_key(&old_ip));
        assert_eq!(ip_map.get(&new_ip), Some(&speaker_id));
    }

    #[test]
    fn test_update_speaker_ip_no_change() {
        let manager = StateManager::new();

        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Office".to_string(),
            room_name: "Office".to_string(),
            ip_address: "192.168.4.198".to_string(),
            port: 1400,
            model_name: "Roam 2".to_string(),
        }];
        manager.add_devices(devices).unwrap();

        let speaker_id = SpeakerId::new("RINCON_111");
        let same_ip: IpAddr = "192.168.4.198".parse().unwrap();

        // Update with same IP — should be a no-op
        manager.update_speaker_ip(&speaker_id, same_ip);
        assert_eq!(manager.get_speaker_ip(&speaker_id), Some(same_ip));
    }

    #[test]
    fn test_home_theaters() {
        use crate::model::SatelliteRole;

        let manager = StateManager::new();
        assert!(manager.get_satellite_ids().is_empty());
        let main = SpeakerId::new("RINCON_MAIN");
        let left = SatelliteMember::new(SpeakerId::new("RINCON_L"), SatelliteRole::LeftSurround);
        let sub = SatelliteMember::new(SpeakerId::new("RINCON_SUB"), SatelliteRole::Sub);

        // Supplied out of order: stored in display order.
        manager.set_home_theaters(vec![(main.clone(), vec![sub.clone(), left.clone()])]);

        assert_eq!(manager.satellites(&main), vec![left.clone(), sub.clone()]);
        assert!(manager.satellites(&left.id).is_empty());
        let mut ids = manager.get_satellite_ids();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        assert_eq!(ids, vec![left.id.clone(), sub.id.clone()]);

        // A later topology without the sub replaces the old set.
        manager.set_home_theaters(vec![(main.clone(), vec![left.clone()])]);
        assert_eq!(manager.satellites(&main), vec![left]);
        assert_eq!(manager.get_satellite_ids().len(), 1);
    }

    #[test]
    fn test_invisible_members_are_replaced_by_each_topology() {
        let manager = StateManager::new();
        assert!(manager.get_invisible_member_ids().is_empty());
        let right = SpeakerId::new("RINCON_R");

        manager.set_invisible_members(vec![right.clone()]);
        assert_eq!(manager.get_invisible_member_ids(), vec![right]);

        manager.set_invisible_members(vec![]);
        assert!(manager.get_invisible_member_ids().is_empty());
    }

    // ========================================================================
    // Change events carry values / monotonic write ordering
    // ========================================================================

    /// The headline win: a queued burst is fully observable.
    ///
    /// `Playing -> Transitioning -> Playing` is three events but only one final
    /// store value. A consumer that drained the queue and re-read the store saw
    /// `Playing` three times — the `Transitioning` state, and the fact that
    /// anything moved at all, were unrecoverable. Carrying the value on the
    /// event makes the whole sequence visible.
    ///
    /// Deliberately does *not* assert on the store: the store holding the final
    /// `Playing` is correct and unchanged. The point is that the channel now
    /// preserves what the store cannot.
    #[test]
    fn test_queued_events_preserve_every_intermediate_value() {
        let manager = StateManager::new();
        manager
            .add_devices(vec![Device {
                id: "RINCON_QUEUE".to_string(),
                name: "Queue Test".to_string(),
                room_name: "Test".to_string(),
                ip_address: "192.0.2.10".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            }])
            .unwrap();

        let speaker_id = SpeakerId::new("RINCON_QUEUE");
        manager.register_watch(&speaker_id, PlaybackState::KEY);

        let iter = manager.iter();

        // Queue all three transitions *before* reading any of them, which is
        // exactly the render-loop-behind-by-a-frame case.
        manager.set_property(&speaker_id, PlaybackState::Playing);
        manager.set_property(&speaker_id, PlaybackState::Transitioning);
        manager.set_property(&speaker_id, PlaybackState::Playing);
        let observed: Vec<PlaybackState> = iter
            .try_iter()
            .filter_map(|e| match e.change {
                PropertyChange::PlaybackState(s) => Some(s),
                _ => None,
            })
            .collect();

        assert_eq!(
            observed,
            vec![
                PlaybackState::Playing,
                PlaybackState::Transitioning,
                PlaybackState::Playing,
            ],
            "every queued value must be observable from the event stream"
        );

        // And the store still holds only the final value — which is why the
        // event payload is the only way to see the middle one.
        assert_eq!(
            manager.get_property::<PlaybackState>(&speaker_id),
            Some(PlaybackState::Playing)
        );
    }

    /// A manager with one speaker watched for `Volume`, ready to emit.
    fn manager_watching_volume() -> (StateManager, SpeakerId) {
        let manager = StateManager::new();
        manager
            .add_devices(vec![Device {
                id: "RINCON_FANOUT".to_string(),
                name: "Living Room".to_string(),
                room_name: "Living Room".to_string(),
                // RFC 5737 TEST-NET-1: documentation-only, never routed.
                ip_address: "192.0.2.10".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            }])
            .unwrap();
        let speaker_id = SpeakerId::new("RINCON_FANOUT");
        manager.register_watch(&speaker_id, Volume::KEY);
        (manager, speaker_id)
    }

    fn volumes_from(iter: &ChangeIterator) -> Vec<u8> {
        iter.try_iter()
            .filter_map(|e| match e.change {
                PropertyChange::Volume(v) => Some(v.value()),
                _ => None,
            })
            .collect()
    }

    /// **The defect this fan-out exists to fix.** Two independent `iter()` loops
    /// must each see the *whole* stream.
    ///
    /// Previously both iterators locked one shared receiver, so every event went
    /// to whichever consumer won the lock and each saw only a random subset —
    /// silently, with no error and no log. A dashboard that added a second event
    /// loop simply started missing half its updates.
    #[test]
    fn test_two_iterators_each_receive_every_event() {
        let (manager, speaker_id) = manager_watching_volume();

        let dashboard = manager.iter();
        let logger = manager.iter();

        for v in [10u8, 20, 30, 40] {
            manager.set_property(&speaker_id, Volume::new(v));
        }

        // Neither consumer is missing anything, and neither stole from the other.
        assert_eq!(
            volumes_from(&dashboard),
            vec![10, 20, 30, 40],
            "the first iterator must see every event"
        );
        assert_eq!(
            volumes_from(&logger),
            vec![10, 20, 30, 40],
            "the second iterator must see every event too, not a subset"
        );
    }

    /// No-regression baseline: one consumer still receives every event, in the
    /// order it was emitted. Fanning out must not reorder or drop anything, which
    /// is what keeps the observation-time ordering of 4.1a meaningful downstream.
    #[test]
    fn test_single_iterator_receives_every_event_in_order() {
        let (manager, speaker_id) = manager_watching_volume();

        let iter = manager.iter();
        let sent: Vec<u8> = (1..=25).collect();
        for &v in &sent {
            manager.set_property(&speaker_id, Volume::new(v));
        }

        assert_eq!(volumes_from(&iter), sent);
    }

    /// Dropping one consumer must neither stall the survivor nor leak its slot.
    ///
    /// The departed iterator's queue is released, and the remaining one keeps
    /// receiving — the sender side does not wedge on a dead subscriber or keep
    /// feeding it forever.
    #[test]
    fn test_dropped_consumer_does_not_stall_survivor() {
        let (manager, speaker_id) = manager_watching_volume();

        let survivor = manager.iter();
        let departing = manager.iter();

        manager.set_property(&speaker_id, Volume::new(5));
        drop(departing);

        // The survivor still gets everything, before and after the departure.
        manager.set_property(&speaker_id, Volume::new(6));
        manager.set_property(&speaker_id, Volume::new(7));

        assert_eq!(
            volumes_from(&survivor),
            vec![5, 6, 7],
            "the remaining consumer must keep receiving after a sibling drops"
        );

        // And a fresh subscriber still works, so the registry is not corrupted.
        let latecomer = manager.iter();
        manager.set_property(&speaker_id, Volume::new(8));
        assert_eq!(volumes_from(&latecomer), vec![8]);
    }

    /// A slow `fetch()` must not overwrite a newer event-derived value.
    ///
    /// Simulates the real race by timestamp rather than by threads: the fetch
    /// observation is stamped *before* the event's, as it would be if the SOAP
    /// request were issued first and its response arrived second.
    #[test]
    fn test_stale_fetch_does_not_clobber_newer_event_value() {
        let manager = StateManager::new();
        manager
            .add_devices(vec![Device {
                id: "RINCON_RACE".to_string(),
                name: "Race Test".to_string(),
                room_name: "Test".to_string(),
                ip_address: "192.0.2.11".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            }])
            .unwrap();

        let speaker_id = SpeakerId::new("RINCON_RACE");

        // t0: a fetch is issued (observation made), but its response is still
        // in flight.
        let fetch_observed_at = Instant::now();

        // t1: an event arrives and lands first with the newer, correct value.
        let event_outcome = manager.set_property_stamped(
            &speaker_id,
            Volume::new(40),
            WriteStamp::now(ChangeSource::Event),
        );
        assert_eq!(event_outcome, WriteOutcome::Changed);

        // t2: the fetch response finally lands, carrying the *older* reading.
        let fetch_outcome = manager.set_property_stamped(
            &speaker_id,
            Volume::new(10),
            WriteStamp::observed_at(ChangeSource::Fetch, fetch_observed_at),
        );

        assert_eq!(
            fetch_outcome,
            WriteOutcome::Stale,
            "a fetch observed before the stored event must be rejected"
        );
        assert_eq!(
            manager.get_property::<Volume>(&speaker_id),
            Some(Volume::new(40)),
            "the newer event value must survive the late fetch response"
        );
    }

    /// The guard must not reject legitimately newer writes — otherwise the
    /// store would freeze after its first write and the test above would pass
    /// for the wrong reason.
    #[test]
    fn test_newer_write_is_accepted_after_an_earlier_one() {
        let manager = StateManager::new();
        manager
            .add_devices(vec![Device {
                id: "RINCON_FWD".to_string(),
                name: "Forward Test".to_string(),
                room_name: "Test".to_string(),
                ip_address: "192.0.2.12".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            }])
            .unwrap();

        let speaker_id = SpeakerId::new("RINCON_FWD");
        let early = Instant::now();

        assert_eq!(
            manager.set_property_stamped(
                &speaker_id,
                Volume::new(10),
                WriteStamp::observed_at(ChangeSource::Fetch, early),
            ),
            WriteOutcome::Changed
        );

        // A later fetch, correctly ordered, wins.
        assert_eq!(
            manager.set_property_stamped(
                &speaker_id,
                Volume::new(20),
                WriteStamp::now(ChangeSource::Fetch),
            ),
            WriteOutcome::Changed
        );
        assert_eq!(
            manager.get_property::<Volume>(&speaker_id),
            Some(Volume::new(20))
        );
    }

    /// Dropping the `StateManager` must drop the event manager it owns. The
    /// state worker thread used to hold its own `Arc` to the manager while
    /// blocking on the manager's event iterator, which only ends once the manager
    /// is gone: neither could be dropped, so the event worker, the timer thread
    /// and the callback port leaked and no final unsubscribe was ever sent.
    #[test]
    fn test_dropping_state_manager_drops_event_manager() {
        let manager = StateManager::new();
        manager.start_events();
        let weak = Arc::downgrade(manager.event_manager().expect("events started"));
        assert!(weak.upgrade().is_some());

        drop(manager);
        assert_eq!(
            weak.strong_count(),
            0,
            "the state worker thread is still holding the event manager"
        );
    }
}
