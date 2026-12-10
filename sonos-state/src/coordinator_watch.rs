//! Watches of coordinator-owned properties that follow the speaker's coordinator.
//!
//! A `PerCoordinator` service (AVTransport, ...) is subscribed on the group's
//! coordinator, because a member's own events describe nothing and the gate in
//! the event worker drops them. Which speaker that is changes whenever the
//! speaker joins, leaves or changes group, so a subscription opened once at
//! `watch()` time goes stale: a speaker watched while standalone that joins a
//! group stays subscribed to itself and nobody subscribes to its new
//! coordinator, and one watched as a member that leaves stays subscribed to its
//! old coordinator. Its coordinator-owned values then read `None`, or an old
//! value, for as long as the watch lives.
//!
//! A [`CoordinatorWatch`] holds its lease on whichever speaker coordinates the
//! watched speaker now. After every topology change the state layer moves each
//! one whose coordinator changed, taking the lease on the new target before it
//! releases the old one, so a subscription both share stays open.
//!
//! Only a topology event says that a coordinator changed, so each watch also
//! leases the `ZoneGroupTopology` subscription of its own speaker. Any
//! speaker's view describes the whole household, but a lease shared on one
//! speaker would stop every watch from following once that speaker went away
//! (powered off, a Roam asleep off its charger, a new IP). With one per
//! watched speaker, a watch follows regroups for as long as its own speaker
//! answers, and watches of one speaker share the lease. It moves with the
//! speaker's IP when a topology event reports a new one. It is held under
//! [`TOPOLOGY_KEY`], which no property has, so it makes no `ChangeEvent`
//! watched: a `GroupMembership` event is still emitted only for a speaker
//! whose `group_membership` is watched.
//!
//! The lease on the coordinator is held under [`target_key`], also a key no
//! property has. Under the property's own key it would mark the
//! coordinator's pair watched, and the coordinator would emit `ChangeEvent`s
//! that only its member asked for. The private key still belongs to the
//! service, so the subscription counts as live while the lease is held.
//!
//! A group-scoped property (`GroupVolume`, ...) is followed the same way, by
//! group id rather than by speaker. A [`CoordinatorWatch`] from
//! [`CoordinatorWatches::acquire_group`] leases the subscription of the
//! group's coordinator, and moves when a topology event names another
//! coordinator for the same group id: Sonos keeps a group's id when
//! coordination is delegated, or when the coordinator leaves a group that
//! carries on. A group's values are emitted on its coordinator, so this watch
//! holds the coordinator's `(id, key)` in the watched set and moves it with
//! the lease. The topology event that moves it emits the group's new values
//! before the pair is watched, so [`CoordinatorWatches::retarget`] returns
//! the pairs it made watched, for the event worker to tell what changed.
//! Its topology lease is on the coordinator too. A watch whose
//! group id is gone has nothing to follow, since nothing writes that group's
//! values any more. It lets go of everything it holds: its coordinator's
//! `(id, key)`, which that speaker's new group would otherwise emit
//! `ChangeEvent`s for that nobody watches, and both leases, which would
//! otherwise keep the old coordinator's subscriptions open. The watch is
//! inert until it is dropped, or until a topology event names the group id
//! again and it takes them back.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::{Mutex, RwLock};
use sonos_api::Service;
use sonos_events::{EventManagerError, SonosEventManager, WatchGuard};

use crate::decoder::PropertyChange;
use crate::model::{GroupId, SpeakerId};
use crate::state::{
    is_pair_watched, release_direct_watch, retain_direct_watch, StateStore, WatchCounts,
};

/// The watched-set key the topology leases register under. No property
/// has it, so the pair it marks emits nothing.
pub(crate) const TOPOLOGY_KEY: &str = "coordinator_watch_topology";

/// What a topology lease is held under, and on which service.
const TOPOLOGY: (&str, Service) = (TOPOLOGY_KEY, Service::ZoneGroupTopology);

/// The watched-set key a lease on a coordinator's `service` subscription
/// registers under. No property has it, so the coordinator's own pairs stay
/// unwatched unless something watches them. One per service, because the
/// registry maps each key to a single service.
fn target_key(service: Service) -> &'static str {
    match service {
        Service::AVTransport => "coordinator_watch_av_transport",
        Service::GroupRenderingControl => "coordinator_watch_group_rendering_control",
        Service::GroupManagement => "coordinator_watch_group_management",
        Service::RenderingControl => "coordinator_watch_rendering_control",
        Service::DeviceProperties => "coordinator_watch_device_properties",
        Service::ZoneGroupTopology => TOPOLOGY_KEY,
        _ => "coordinator_watch_other",
    }
}

/// Every live [`CoordinatorWatch`] of one `StateManager`, so a topology change
/// can move them.
#[derive(Default)]
pub(crate) struct CoordinatorWatches {
    /// Weak: the state worker thread retargets, and must not keep the event
    /// manager alive (see `spawn_state_event_worker`).
    manager: OnceLock<Weak<SonosEventManager>>,
    /// Weak: a watch is owned by its handle, and leaves when the handle drops.
    /// Also the lock that orders an acquire against a retarget: both resolve
    /// the target while holding it, so a watch acquired during a topology
    /// change is either resolved after the change or seen by its retarget.
    watches: Mutex<Vec<Weak<Routed>>>,
}

impl CoordinatorWatches {
    /// Called once events start: watches can be acquired from then on.
    pub(crate) fn set_manager(&self, manager: &Arc<SonosEventManager>) {
        let _ = self.manager.set(Arc::downgrade(manager));
    }

    fn manager(&self) -> Result<Arc<SonosEventManager>, EventManagerError> {
        self.manager
            .get()
            .and_then(Weak::upgrade)
            .ok_or(EventManagerError::WorkerDisconnected)
    }

    /// Lease the `service` subscription of `speaker_id`'s coordinator now, and
    /// hold `(speaker_id, key)` in the watched set for the watch's lifetime.
    /// The coordinator's own `(id, key)` is not marked watched.
    pub(crate) fn acquire(
        &self,
        store: &RwLock<StateStore>,
        watched: &Arc<RwLock<WatchCounts>>,
        speaker_id: &SpeakerId,
        speaker_ip: IpAddr,
        key: &'static str,
        service: Service,
    ) -> Result<CoordinatorWatch, EventManagerError> {
        self.acquire_anchored(
            store,
            watched,
            Anchor::Speaker(speaker_id.clone()),
            (speaker_id, speaker_ip),
            key,
            service,
        )
    }

    /// Lease the `service` subscription of `group_id`'s coordinator now, and
    /// hold that coordinator's `(id, key)` in the watched set, which is where
    /// the group's values are emitted. Both follow the group's coordinator.
    /// `coordinator` is used when the store does not know the group.
    pub(crate) fn acquire_group(
        &self,
        store: &RwLock<StateStore>,
        watched: &Arc<RwLock<WatchCounts>>,
        group_id: &GroupId,
        coordinator: (&SpeakerId, IpAddr),
        key: &'static str,
        service: Service,
    ) -> Result<CoordinatorWatch, EventManagerError> {
        self.acquire_anchored(
            store,
            watched,
            Anchor::Group(group_id.clone()),
            coordinator,
            key,
            service,
        )
    }

    fn acquire_anchored(
        &self,
        store: &RwLock<StateStore>,
        watched: &Arc<RwLock<WatchCounts>>,
        anchor: Anchor,
        (fallback_id, fallback_ip): (&SpeakerId, IpAddr),
        key: &'static str,
        service: Service,
    ) -> Result<CoordinatorWatch, EventManagerError> {
        let manager = self.manager()?;
        let mut watches = self.watches.lock();
        let at = anchor
            .resolve(&store.read(), fallback_ip)
            .unwrap_or_else(|| Placement::on(fallback_id.clone(), fallback_ip));
        let (topology_id, topology_ip) = at.topology;
        let topology = Lease::acquire(&manager, topology_id, topology_ip, TOPOLOGY)?;
        let (target_id, target_ip) = at.target;
        let target = Lease::acquire(
            &manager,
            target_id,
            target_ip,
            (target_key(service), service),
        )?;
        // The pair the watchers are told about. Held directly rather than
        // through the subscription, which may be another speaker's and is
        // torn down on its own schedule.
        let told = anchor.told(&target.id).clone();
        retain_direct_watch(watched, &told, key);
        let routed = Arc::new(Routed {
            anchor,
            fallback_ip,
            key,
            service,
            watched: Arc::clone(watched),
            told: Mutex::new(Some(told)),
            target: Mutex::new(Some(target)),
            topology: Mutex::new(Some(topology)),
        });
        watches.retain(|watch| watch.strong_count() > 0);
        watches.push(Arc::downgrade(&routed));
        Ok(CoordinatorWatch(routed))
    }

    /// What each group watch's group stores for its key now. Taken before a
    /// topology change, it is what those watchers were last told: a group's
    /// values are emitted as they change, on the pair its watches hold.
    pub(crate) fn group_values(&self, store: &RwLock<StateStore>) -> GroupValues {
        let watches = self.watches.lock();
        let store = store.read();
        watches
            .iter()
            .filter_map(Weak::upgrade)
            .filter_map(|routed| {
                let Anchor::Group(group_id) = &routed.anchor else {
                    return None;
                };
                let value = store.group_change(group_id, routed.key)?;
                Some(((group_id.clone(), routed.key), value))
            })
            .collect()
    }

    /// Move every watch whose speaker's or group's coordinator is no longer
    /// the one it holds a lease on, and every topology lease whose speaker's
    /// IP changed. Called after the topology changes, with no lock held.
    ///
    /// Returns the pairs that group watches made watched by moving: anything
    /// the topology change emitted on them reached nobody.
    pub(crate) fn retarget(&self, store: &RwLock<StateStore>) -> Vec<NewlyTold> {
        let mut newly_told = Vec::new();
        let Ok(manager) = self.manager() else {
            return newly_told;
        };
        let mut watches = self.watches.lock();
        watches.retain(|watch| watch.strong_count() > 0);
        for routed in watches.iter().filter_map(Weak::upgrade) {
            let (placement, topology_known) = {
                let store = store.read();
                let placement = routed.anchor.resolve(&store, routed.fallback_ip);
                (placement, !store.groups.is_empty())
            };
            // A group that is gone has no coordinator to follow. One the
            // loaded topology no longer has was dissolved, and its old
            // coordinator's pair and subscriptions now serve another group.
            let Some(at) = placement else {
                if topology_known {
                    routed.release();
                }
                continue;
            };
            let (topology_id, topology_ip) = at.topology;
            routed.move_lease(
                &routed.topology,
                &manager,
                topology_id,
                topology_ip,
                TOPOLOGY,
            );
            let (target_id, target_ip) = at.target;
            let target = (target_key(routed.service), routed.service);
            routed.move_lease(&routed.target, &manager, target_id, target_ip, target);
            if let (Some(told), Anchor::Group(group_id)) = (routed.move_told(), &routed.anchor) {
                newly_told.push(NewlyTold {
                    told,
                    group_id: group_id.clone(),
                    key: routed.key,
                });
            }
        }
        newly_told
    }
}

/// What [`CoordinatorWatches::group_values`] returns: each watched group's
/// stored value per key, absent where it has none.
pub(crate) type GroupValues = HashMap<(GroupId, &'static str), PropertyChange>;

/// A pair a group watch made watched when it moved to its group's new
/// coordinator.
pub(crate) struct NewlyTold {
    /// The new coordinator, on which the group's values are emitted.
    pub(crate) told: SpeakerId,
    pub(crate) group_id: GroupId,
    pub(crate) key: &'static str,
}

/// What a watch follows.
enum Anchor {
    /// A speaker's coordinator-owned property, emitted on the speaker itself.
    Speaker(SpeakerId),
    /// A group-scoped property, emitted on the group's coordinator.
    Group(GroupId),
}

/// Where a watch's leases belong: the `(id, ip)` whose service subscription
/// it leases, and the one whose topology subscription it leases.
struct Placement {
    target: (SpeakerId, IpAddr),
    topology: (SpeakerId, IpAddr),
}

impl Placement {
    /// Both leases on one speaker.
    fn on(id: SpeakerId, ip: IpAddr) -> Self {
        Self {
            target: (id.clone(), ip),
            topology: (id, ip),
        }
    }
}

impl Anchor {
    /// Where the leases belong now, or `None` for a group the store does not
    /// know. `fallback_ip` stands in for an IP the store does not know.
    fn resolve(&self, store: &StateStore, fallback_ip: IpAddr) -> Option<Placement> {
        match self {
            Self::Speaker(id) => Some(Placement {
                target: store.coordinator_target(id, fallback_ip),
                topology: (id.clone(), store.speaker_ip(id, fallback_ip)),
            }),
            Self::Group(group_id) => {
                let coordinator = &store.groups.get(group_id)?.coordinator_id;
                let ip = store.speaker_ip(coordinator, fallback_ip);
                Some(Placement::on(coordinator.clone(), ip))
            }
        }
    }

    /// The speaker whose `(id, key)` the watchers are told about, when the
    /// watch leases `coordinator`'s subscription.
    fn told<'a>(&'a self, coordinator: &'a SpeakerId) -> &'a SpeakerId {
        match self {
            Self::Speaker(id) => id,
            Self::Group(_) => coordinator,
        }
    }
}

impl fmt::Display for Anchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Speaker(id) => write!(f, "{id}"),
            Self::Group(id) => write!(f, "group {id}"),
        }
    }
}

/// One watch: the leases it holds now, and what it needs to take others.
struct Routed {
    anchor: Anchor,
    /// Where to subscribe when the store does not know a speaker's IP.
    fallback_ip: IpAddr,
    key: &'static str,
    /// The service of the coordinator subscription this watch leases.
    service: Service,
    watched: Arc<RwLock<WatchCounts>>,
    /// The speaker whose `(id, key)` this watch holds in the watched set,
    /// `None` while its group is gone.
    told: Mutex<Option<SpeakerId>>,
    /// The coordinator's `service` subscription, under [`target_key`].
    /// `None` while its group is gone.
    target: Mutex<Option<Lease>>,
    /// A topology subscription (the speaker's own, or the group
    /// coordinator's), which tells this watch when to move. `None` while its
    /// group is gone.
    topology: Mutex<Option<Lease>>,
}

/// A lease on one speaker's subscription.
struct Lease {
    id: SpeakerId,
    ip: IpAddr,
    _guard: WatchGuard,
}

impl Lease {
    /// Lease `id`'s `service` subscription at `ip`, under `key`.
    fn acquire(
        manager: &SonosEventManager,
        id: SpeakerId,
        ip: IpAddr,
        (key, service): (&'static str, Service),
    ) -> Result<Self, EventManagerError> {
        let guard = manager.acquire_watch(&id, key, ip, service)?;
        Ok(Self {
            id,
            ip,
            _guard: guard,
        })
    }
}

impl Routed {
    /// Lease `(ip, service)` for `id` and release the previous lease, in that
    /// order: when both are the same subscription, or another watch shares the
    /// old one, it stays open. The released lease ends its subscription only
    /// after the event manager's grace period, if nothing else holds it. A
    /// watch whose group was gone holds no lease, and takes one here.
    fn move_lease(
        &self,
        lease: &Mutex<Option<Lease>>,
        manager: &SonosEventManager,
        id: SpeakerId,
        ip: IpAddr,
        (key, service): (&'static str, Service),
    ) {
        let mut lease = lease.lock();
        if lease.as_ref().is_some_and(|l| l.id == id && l.ip == ip) {
            return;
        }
        match Lease::acquire(manager, id, ip, (key, service)) {
            Ok(new) => {
                tracing::debug!(
                    watch = %self.anchor,
                    property = self.key,
                    service = ?service,
                    from = ?lease.as_ref().map(|l| l.ip),
                    to = %ip,
                    "moving watch lease"
                );
                let old = lease.replace(new);
                drop(lease);
                drop(old);
            }
            // The worker is gone, so no subscription would deliver anyway.
            Err(e) => tracing::debug!(
                watch = %self.anchor,
                property = self.key,
                error = %e,
                "could not move watch lease"
            ),
        }
    }

    /// Hold the pair the watchers are told about now, then release the one
    /// held before. Only a group watch's pair moves: with its coordinator.
    /// Returns the new pair's speaker if nothing watched that pair before.
    fn move_told(&self) -> Option<SpeakerId> {
        let target = self.target.lock();
        let now = self.anchor.told(&target.as_ref()?.id);
        let mut told = self.told.lock();
        if told.as_ref() == Some(now) {
            return None;
        }
        let was_watched = is_pair_watched(&self.watched.read(), now, self.key);
        retain_direct_watch(&self.watched, now, self.key);
        if let Some(old) = told.replace(now.clone()) {
            release_direct_watch(&self.watched, &old, self.key);
        }
        (!was_watched).then(|| now.clone())
    }

    /// Stop holding any pair in the watched set.
    fn release_told(&self) {
        let told = self.told.lock().take();
        if let Some(old) = told {
            release_direct_watch(&self.watched, &old, self.key);
        }
    }

    /// Let go of the pair and both leases, for a group that is gone.
    fn release(&self) {
        self.release_told();
        drop(self.target.lock().take());
        drop(self.topology.lock().take());
    }
}

impl Drop for Routed {
    fn drop(&mut self) {
        // The leases are released after this, as their fields drop.
        self.release_told();
    }
}

/// A watch of a coordinator-owned property of one speaker, returned by
/// [`StateManager::acquire_coordinator_watch`](crate::StateManager::acquire_coordinator_watch),
/// or of a group-scoped property of one group, returned by
/// [`StateManager::acquire_group_watch`](crate::StateManager::acquire_group_watch).
///
/// Holds a lease on the subscription of the speaker's or group's coordinator
/// (the speaker itself when it is standalone) and follows it when the
/// topology changes. A group watch whose group a regroup dissolved holds
/// nothing until a topology event names the group again. Dropping it
/// releases whatever lease it holds then.
#[must_use = "dropping the watch releases its subscription"]
pub struct CoordinatorWatch(Arc<Routed>);

impl CoordinatorWatch {
    /// The speaker whose subscription this watch holds now, and its IP.
    /// `None` while the watch is a group's whose id is gone.
    pub fn target(&self) -> Option<(SpeakerId, IpAddr)> {
        let target = self.0.target.lock();
        target.as_ref().map(|t| (t.id.clone(), t.ip))
    }

    /// The IP whose topology subscription this watch holds now.
    #[cfg(test)]
    pub(crate) fn topology_ip(&self) -> Option<IpAddr> {
        self.0.topology.lock().as_ref().map(|t| t.ip)
    }
}

impl fmt::Debug for CoordinatorWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoordinatorWatch")
            .field("watch", &self.0.anchor.to_string())
            .field("key", &self.0.key)
            .field("target", &self.target())
            .finish()
    }
}
