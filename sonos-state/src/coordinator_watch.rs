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
//! Only a topology event says that a coordinator changed, so while any
//! coordinator watch exists they share one lease on a `ZoneGroupTopology`
//! subscription. Any speaker's view describes the whole household, so one is
//! enough. It is held under [`TOPOLOGY_KEY`], which no property has, so it
//! makes no `ChangeEvent` watched: a `GroupMembership` event is still emitted
//! only for a speaker whose `group_membership` is watched.

use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::{Mutex, RwLock};
use sonos_api::Service;
use sonos_events::{EventManagerError, SonosEventManager, WatchGuard};

use crate::model::SpeakerId;
use crate::state::{release_direct_watch, retain_direct_watch, StateStore, WatchCounts};

/// The watched-set key the shared topology lease registers under. No property
/// has it, so the pair it marks emits nothing.
pub(crate) const TOPOLOGY_KEY: &str = "coordinator_watch_topology";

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
    /// The topology lease every watch shares: weak, so it is released with
    /// the last watch.
    topology: Mutex<Weak<WatchGuard>>,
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
        let topology = self.topology_lease(&manager, speaker_id, speaker_ip)?;
        let (id, ip) = store.read().coordinator_target(speaker_id, speaker_ip);
        let guard = manager.acquire_watch(&id, key, ip, service)?;
        // The speaker's own pair is what its watchers are told about. Held
        // directly rather than through the subscription, which may be another
        // speaker's and is torn down on its own schedule.
        retain_direct_watch(watched, speaker_id, key);
        let routed = Arc::new(Routed {
            speaker_id: speaker_id.clone(),
            speaker_ip,
            key,
            service,
            watched: Arc::clone(watched),
            target: Mutex::new(Target {
                id,
                ip,
                _guard: guard,
            }),
            _topology: topology,
        });
        watches.retain(|watch| watch.strong_count() > 0);
        watches.push(Arc::downgrade(&routed));
        Ok(CoordinatorWatch(routed))
    }

    /// The topology lease the watches share, taken on `speaker_id`'s own
    /// subscription if no watch holds one.
    fn topology_lease(
        &self,
        manager: &SonosEventManager,
        speaker_id: &SpeakerId,
        speaker_ip: IpAddr,
    ) -> Result<Arc<WatchGuard>, EventManagerError> {
        let mut topology = self.topology.lock();
        if let Some(lease) = topology.upgrade() {
            return Ok(lease);
        }
        let lease = Arc::new(manager.acquire_watch(
            speaker_id,
            TOPOLOGY_KEY,
            speaker_ip,
            Service::ZoneGroupTopology,
        )?);
        *topology = Arc::downgrade(&lease);
        Ok(lease)
    }

    /// Move every watch whose speaker's coordinator is no longer the one it
    /// holds a lease on. Called after the topology changes, with no lock held.
    pub(crate) fn retarget(&self, store: &RwLock<StateStore>) {
        let Ok(manager) = self.manager() else {
            return;
        };
        let mut watches = self.watches.lock();
        watches.retain(|watch| watch.strong_count() > 0);
        for routed in watches.iter().filter_map(Weak::upgrade) {
            let (id, ip) = store
                .read()
                .coordinator_target(&routed.speaker_id, routed.speaker_ip);
            routed.move_to(&manager, id, ip);
        }
    }
}

/// One watch: the lease it holds now, and what it needs to take another.
struct Routed {
    speaker_id: SpeakerId,
    /// Where to subscribe when the store does not know the coordinator's IP.
    speaker_ip: IpAddr,
    key: &'static str,
    service: Service,
    watched: Arc<RwLock<WatchCounts>>,
    target: Mutex<Target>,
    /// Keeps the topology subscription that tells this watch when to move.
    _topology: Arc<WatchGuard>,
}

/// The speaker whose subscription a watch leases.
struct Target {
    id: SpeakerId,
    ip: IpAddr,
    _guard: WatchGuard,
}

impl Routed {
    /// Lease `(ip, service)` for `id` and release the previous lease, in that
    /// order: when both are the same subscription, or another watch shares the
    /// old one, it stays open. The released lease ends its subscription only
    /// after the event manager's grace period, if nothing else holds it.
    fn move_to(&self, manager: &SonosEventManager, id: SpeakerId, ip: IpAddr) {
        let mut target = self.target.lock();
        if target.id == id && target.ip == ip {
            return;
        }
        match manager.acquire_watch(&id, self.key, ip, self.service) {
            Ok(guard) => {
                tracing::debug!(
                    speaker = %self.speaker_id,
                    property = self.key,
                    from = %target.ip,
                    to = %ip,
                    "moving watch to the speaker's coordinator"
                );
                let old = std::mem::replace(
                    &mut *target,
                    Target {
                        id,
                        ip,
                        _guard: guard,
                    },
                );
                drop(target);
                drop(old);
            }
            // The worker is gone, so no subscription would deliver anyway.
            Err(e) => tracing::debug!(
                speaker = %self.speaker_id,
                property = self.key,
                error = %e,
                "could not move watch to the speaker's coordinator"
            ),
        }
    }
}

impl Drop for Routed {
    fn drop(&mut self) {
        // The lease is released after this, as the `target` field drops.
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
