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

use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::{Mutex, RwLock};
use sonos_api::Service;
use sonos_events::{EventManagerError, SonosEventManager, WatchGuard};

use crate::model::SpeakerId;
use crate::state::{release_direct_watch, retain_direct_watch, StateStore, WatchCounts};

/// The watched-set key the topology leases register under. No property
/// has it, so the pair it marks emits nothing.
pub(crate) const TOPOLOGY_KEY: &str = "coordinator_watch_topology";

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
        let manager = self.manager()?;
        let mut watches = self.watches.lock();
        let (own_ip, (id, ip)) = {
            let store = store.read();
            (
                store.speaker_ip(speaker_id, speaker_ip),
                store.coordinator_target(speaker_id, speaker_ip),
            )
        };
        let topology = Lease::acquire(
            &manager,
            speaker_id.clone(),
            own_ip,
            TOPOLOGY_KEY,
            Service::ZoneGroupTopology,
        )?;
        let target = Lease::acquire(&manager, id, ip, target_key(service), service)?;
        // The speaker's own pair is what its watchers are told about. Held
        // directly rather than through the subscription, which may be another
        // speaker's and is torn down on its own schedule.
        retain_direct_watch(watched, speaker_id, key);
        let routed = Arc::new(Routed {
            speaker_id: speaker_id.clone(),
            speaker_ip,
            key,
            watched: Arc::clone(watched),
            target: Mutex::new(target),
            topology: Mutex::new(topology),
        });
        watches.retain(|watch| watch.strong_count() > 0);
        watches.push(Arc::downgrade(&routed));
        Ok(CoordinatorWatch(routed))
    }

    /// Move every watch whose speaker's coordinator is no longer the one it
    /// holds a lease on, and every topology lease whose speaker's IP changed.
    /// Called after the topology changes, with no lock held.
    pub(crate) fn retarget(&self, store: &RwLock<StateStore>) {
        let Ok(manager) = self.manager() else {
            return;
        };
        let mut watches = self.watches.lock();
        watches.retain(|watch| watch.strong_count() > 0);
        for routed in watches.iter().filter_map(Weak::upgrade) {
            let (own_ip, (id, ip)) = {
                let store = store.read();
                (
                    store.speaker_ip(&routed.speaker_id, routed.speaker_ip),
                    store.coordinator_target(&routed.speaker_id, routed.speaker_ip),
                )
            };
            routed.move_lease(
                &routed.topology,
                &manager,
                routed.speaker_id.clone(),
                own_ip,
            );
            routed.move_lease(&routed.target, &manager, id, ip);
        }
    }
}

/// One watch: the leases it holds now, and what it needs to take others.
struct Routed {
    speaker_id: SpeakerId,
    /// Where to subscribe when the store does not know a speaker's IP.
    speaker_ip: IpAddr,
    key: &'static str,
    watched: Arc<RwLock<WatchCounts>>,
    /// The coordinator's `service` subscription, under [`target_key`].
    target: Mutex<Lease>,
    /// The speaker's own topology subscription, which tells this watch when
    /// to move.
    topology: Mutex<Lease>,
}

/// A lease on one speaker's subscription.
struct Lease {
    id: SpeakerId,
    ip: IpAddr,
    key: &'static str,
    service: Service,
    _guard: WatchGuard,
}

impl Lease {
    fn acquire(
        manager: &SonosEventManager,
        id: SpeakerId,
        ip: IpAddr,
        key: &'static str,
        service: Service,
    ) -> Result<Self, EventManagerError> {
        let guard = manager.acquire_watch(&id, key, ip, service)?;
        Ok(Self {
            id,
            ip,
            key,
            service,
            _guard: guard,
        })
    }
}

impl Routed {
    /// Lease `(ip, service)` for `id` and release the previous lease, in that
    /// order: when both are the same subscription, or another watch shares the
    /// old one, it stays open. The released lease ends its subscription only
    /// after the event manager's grace period, if nothing else holds it.
    fn move_lease(
        &self,
        lease: &Mutex<Lease>,
        manager: &SonosEventManager,
        id: SpeakerId,
        ip: IpAddr,
    ) {
        let mut lease = lease.lock();
        if lease.id == id && lease.ip == ip {
            return;
        }
        match Lease::acquire(manager, id, ip, lease.key, lease.service) {
            Ok(new) => {
                tracing::debug!(
                    speaker = %self.speaker_id,
                    property = self.key,
                    service = ?lease.service,
                    from = %lease.ip,
                    to = %ip,
                    "moving watch lease"
                );
                let old = std::mem::replace(&mut *lease, new);
                drop(lease);
                drop(old);
            }
            // The worker is gone, so no subscription would deliver anyway.
            Err(e) => tracing::debug!(
                speaker = %self.speaker_id,
                property = self.key,
                error = %e,
                "could not move watch lease"
            ),
        }
    }
}

impl Drop for Routed {
    fn drop(&mut self) {
        // The leases are released after this, as their fields drop.
        release_direct_watch(&self.watched, &self.speaker_id, self.key);
    }
}

/// A watch of a coordinator-owned property of one speaker, returned by
/// [`StateManager::acquire_coordinator_watch`](crate::StateManager::acquire_coordinator_watch).
///
/// Holds a lease on the subscription of the speaker's coordinator (itself when
/// it is standalone) and follows it when the topology changes. Dropping it
/// releases whatever lease it holds then.
#[must_use = "dropping the watch releases its subscription"]
pub struct CoordinatorWatch(Arc<Routed>);

impl CoordinatorWatch {
    /// The speaker whose subscription this watch holds now, and its IP.
    pub fn target(&self) -> (SpeakerId, IpAddr) {
        let target = self.0.target.lock();
        (target.id.clone(), target.ip)
    }

    /// The IP whose topology subscription this watch holds now.
    #[cfg(test)]
    pub(crate) fn topology_ip(&self) -> IpAddr {
        self.0.topology.lock().ip
    }
}

impl fmt::Debug for CoordinatorWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (target, ip) = self.target();
        f.debug_struct("CoordinatorWatch")
            .field("speaker_id", &self.0.speaker_id)
            .field("key", &self.0.key)
            .field("target", &target)
            .field("target_ip", &ip)
            .finish()
    }
}
