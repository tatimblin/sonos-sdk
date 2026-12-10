//! Background event worker for consuming events from SonosEventManager
//!
//! This module provides a background thread that consumes events from the
//! SonosEventManager and applies them to the StateStore.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{mpsc, Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use parking_lot::RwLock;

use sonos_events::{EnrichedEvent, EventData, EventSource};

use sonos_api::services::content_directory::ContentDirectoryState;
use sonos_api::{Service, ServiceScope};

use crate::coordinator_watch::{CoordinatorWatches, GroupValues, NewlyTold};
use crate::decoder::{decode_event, decode_topology_event, PropertyChange, TopologyChanges};
use crate::diagnostic::{raw_variables, RawVariable};
use crate::iter::EventFanout;
use crate::model::SpeakerId;
use crate::property::{
    Alarms, ButtonLock, CrossfadeMode, CurrentTrack, Favorites, MediaSource, PlayMode,
    PlaybackState, Playlists, Position, Property, Queue, QueuePosition, Scope, SleepTimer,
    SoftwareUpdate, StatusLight, TransportActions, TransportStatus,
};
use crate::replication_filter::ReplicationFilter;
use crate::state::{
    is_pair_watched, reads_coordinator, watch_generation, ChangeEvent, ChangeSource, Deliveries,
    Delivery, RefreshFn, StateStore, StateWatchRegistry, WatchCounts, WriteOutcome, WriteStamp,
};

/// Spawns the state event worker thread
///
/// This worker:
/// - Consumes events from SonosEventManager's event stream
/// - Decodes them into typed property changes
/// - Applies changes to the StateStore
/// - Emits ChangeEvents for watched properties
/// - Drops DeviceProperties NOTIFYs that only bump the household-wide
///   settings counters (see [`ReplicationFilter`])
/// - Emits each changed raw NOTIFY variable for speakers with diagnostics
///   watched (see [`emit_diagnostics`])
/// - Asks for a fresh copy of watched values that events do not carry when an
///   event makes them stale (see [`refresh_targets`])
/// - Records whether each subscription is being delivered by polling (see
///   [`record_delivery`])
/// - Takes each speaker's own topology attributes (battery, ...) from that
///   speaker's own view when it has one (see [`view_speaks_for`])
///
/// It takes the event receiver, not the `SonosEventManager`: holding the
/// manager here would keep it alive for as long as this thread runs, while this
/// thread runs until the manager is gone, so neither would ever be dropped.
pub(crate) fn spawn_state_event_worker(
    events: mpsc::Receiver<EnrichedEvent>,
    store: Arc<RwLock<StateStore>>,
    fanout: Arc<EventFanout>,
    refresh: Arc<OnceLock<RefreshFn>>,
    subscriptions: Arc<StateWatchRegistry>,
    coordinator_watches: Arc<CoordinatorWatches>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        tracing::debug!("state event worker started, waiting for events");

        // Consume events from event manager (blocking)
        run_event_loop(
            events.into_iter(),
            &store,
            &fanout,
            &refresh,
            &subscriptions,
            &coordinator_watches,
        );

        tracing::info!("state event worker stopped");
    })
}

/// How long before the topology says a speaker became a coordinator an event
/// the gate held for it may have been sent and still be applied. Live, a
/// speaker leaving a group sent its own AVTransport NOTIFY about 0.2 s before
/// the topology NOTIFY. Anything older is from its time as a member.
const HELD_EVENT_WINDOW: Duration = Duration::from_secs(5);

/// Escalate the panic log every N panics so a repeatedly-failing decode path is
/// impossible to miss in a long-running log.
const PANIC_ESCALATION_INTERVAL: u64 = 10;

/// Drain `events`, applying each one to the store.
///
/// Each event is processed inside `catch_unwind` so that a panic anywhere in
/// decoding or applying a single event terminates that event, not the worker.
/// Before this guard existed, one panic silently killed the thread and *every*
/// subsequent state update — with no log, no `Err`, and no panic surfacing to
/// the user, because the `JoinHandle` is never joined.
///
/// Panics are counted and logged at `error!` every single time; they are never
/// swallowed. `catch_unwind` here is a containment boundary, not a way to
/// tolerate bugs.
fn run_event_loop<I>(
    events: I,
    store: &Arc<RwLock<StateStore>>,
    fanout: &EventFanout,
    refresh: &OnceLock<RefreshFn>,
    subscriptions: &StateWatchRegistry,
    coordinator_watches: &CoordinatorWatches,
) where
    I: Iterator<Item = EnrichedEvent>,
{
    let StateWatchRegistry {
        watched,
        ip_to_speaker,
        deliveries,
        ..
    } = subscriptions;
    let mut panic_count: u64 = 0;
    let mut last_raw = LastRaw::default();
    let mut replication = ReplicationFilter::default();

    for event in events {
        record_delivery(subscriptions, &event);

        // `AssertUnwindSafe` is sound here for two reasons:
        //
        // 1. Every piece of shared state is behind a `parking_lot::RwLock`,
        //    which — unlike `std::sync::RwLock` — does not poison on panic. A
        //    guard held at unwind time is simply released, so the store and the
        //    watched set stay usable afterwards.
        // 2. Events are independent: an aborted event leaves the store in a
        //    partially-updated but internally consistent shape (each
        //    `PropertyChange` is applied under its own lock acquisition), and
        //    the next topology or service event overwrites it wholesale.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if replication.is_replication_only(&event) {
                tracing::trace!(speaker_ip = %event.speaker_ip, "settings-replication-only NOTIFY dropped");
                return;
            }
            emit_diagnostics(&event, &mut last_raw, watched, fanout, ip_to_speaker);
            let topology = matches!(event.event_data, EventData::ZoneGroupTopology(_));
            let group_values = topology.then(|| coordinator_watches.group_values(store));
            let stale = handle_event(&event, store, watched, fanout, ip_to_speaker, deliveries);
            if let Some(group_values) = group_values {
                // After the store has the new groups, and with no lock held.
                let newly_told = coordinator_watches.retarget(store);
                let stamp = WriteStamp::observed_at(ChangeSource::Event, event.observed_at);
                tell_moved_group_watches(store, fanout, &group_values, newly_told, stamp);
            }
            if let Some(refresh) = refresh.get() {
                for (speaker_id, key) in stale {
                    refresh(&speaker_id, key);
                }
            }
        }));

        if result.is_err() {
            panic_count += 1;
            tracing::error!(
                speaker_ip = %event.speaker_ip,
                service = ?event.service,
                panic_count,
                "panic while processing event; skipping this event and continuing"
            );

            if panic_count.is_multiple_of(PANIC_ESCALATION_INTERVAL) {
                tracing::error!(
                    panic_count,
                    "state event worker keeps panicking: state updates are being \
                     dropped and this is a bug that needs fixing"
                );
            }
        }
    }
}

/// Tell each group watch that moved to its group's new coordinator the
/// group's values that differ from what it was told before the topology
/// change, on the pair it holds now.
///
/// A topology change that moves coordination within a group keeps the group
/// id, and writes values such as the group's name. It emits them on the new
/// coordinator's pair before the watch moves there, so they reach nobody.
/// A value the group no longer has is told when one arrives, by the new
/// coordinator's subscription.
fn tell_moved_group_watches(
    store: &RwLock<StateStore>,
    fanout: &EventFanout,
    told_before: &GroupValues,
    newly_told: Vec<NewlyTold>,
    stamp: WriteStamp,
) {
    for NewlyTold {
        told,
        group_id,
        key,
    } in newly_told
    {
        let Some(now) = store.read().group_change(&group_id, key) else {
            continue;
        };
        if told_before.get(&(group_id, key)) != Some(&now) {
            tracing::debug!(
                "{key} of a group now coordinated by {} told on its new pair",
                told.as_str()
            );
            fanout.send(ChangeEvent::new(told, now, stamp));
        }
    }
}

/// Note that `event`'s subscription has delivered, and by which mechanism.
///
/// The stream switches a subscription to polling when its NOTIFYs stop, and
/// back when one arrives, without telling anyone. Each event still says where it
/// came from, so the latest event's source is the current mode. Recorded for
/// every event, before any filtering, because a polled update that changes
/// nothing a watcher cares about is still evidence of the fallback, and a
/// speaker's topology view must count as its own before it is applied (see
/// [`view_speaks_for`]).
///
/// Only while the subscription is live. Teardown forgets the pair, but events
/// already queued, or routed before the subscription task closes, still reach
/// this thread; recording one would bring the pair back for good, and the
/// speaker's own view would keep counting as live after it has stopped.
pub(crate) fn record_delivery(subscriptions: &StateWatchRegistry, event: &EnrichedEvent) {
    let delivery = match event.event_source {
        EventSource::PollingDetection { .. } => Delivery::Poll,
        EventSource::UPnPNotification { .. } => Delivery::Notify,
    };
    let pair = (event.speaker_ip, event.service);
    // Checked under the write lock: the teardown releases the holds before it
    // removes the pair, so it either refuses this update or removes it after.
    let mut deliveries = subscriptions.deliveries.write();
    if subscriptions.is_live(pair.0, pair.1) {
        deliveries.insert(pair, delivery);
    }
}

/// The last value of each raw variable per speaker, kept only while
/// diagnostics are watched on it, tagged with that watch's generation so a
/// new watch starts empty. Keyed by service, variable and channel.
type LastRaw = HashMap<SpeakerId, (u64, HashMap<(Service, String, Option<String>), String>)>;

/// Emit every variable in `event`'s NOTIFY body whose value differs from the
/// last one seen, as a [`PropertyChange::Diagnostic`] from the speaker that sent
/// it, if diagnostics are watched on that speaker.
///
/// The body is parsed only then, so diagnostics cost nothing when nobody asked.
/// This runs before the coordinator gate: a group member's own NOTIFYs are
/// reported as it sent them. Polls carry no body, so they report nothing.
fn emit_diagnostics(
    event: &EnrichedEvent,
    last_raw: &mut LastRaw,
    watched: &RwLock<WatchCounts>,
    fanout: &EventFanout,
    ip_to_speaker: &RwLock<HashMap<IpAddr, SpeakerId>>,
) {
    let Some(body) = &event.notify_body else {
        return;
    };
    let Some(speaker_id) = ip_to_speaker.read().get(&event.speaker_ip).cloned() else {
        return;
    };
    let Some(generation) = watch_generation(&watched.read(), &speaker_id, RawVariable::KEY) else {
        // Free the values of a watch that has ended.
        last_raw.remove(&speaker_id);
        return;
    };
    let stamp = WriteStamp::observed_at(ChangeSource::Event, event.observed_at);
    let (seen_generation, seen) = last_raw
        .entry(speaker_id.clone())
        .or_insert_with(|| (generation, HashMap::new()));
    if *seen_generation != generation {
        // A new watch since these values were seen: report them all again.
        *seen_generation = generation;
        seen.clear();
    }
    for raw in raw_variables(event.service, body) {
        let key = (raw.service, raw.variable.clone(), raw.channel.clone());
        if seen.get(&key) == Some(&raw.value) {
            continue;
        }
        seen.insert(key, raw.value.clone());
        let change = PropertyChange::Diagnostic(raw);
        fanout.send(ChangeEvent::new(speaker_id.clone(), change, stamp));
    }
}

/// Process a single event: resolve identity, gate on coordinator, decode, apply.
///
/// Returns the `(speaker, property key)` pairs to fetch again — see
/// [`refresh_targets`].
fn handle_event(
    event: &EnrichedEvent,
    store: &Arc<RwLock<StateStore>>,
    watched: &Arc<RwLock<WatchCounts>>,
    fanout: &EventFanout,
    ip_to_speaker: &Arc<RwLock<std::collections::HashMap<IpAddr, SpeakerId>>>,
    deliveries: &RwLock<Deliveries>,
) -> Vec<(SpeakerId, &'static str)> {
    tracing::trace!(
        speaker_ip = %event.speaker_ip,
        service = ?event.service,
        "received event"
    );

    // Test-only injection point for `test_worker_survives_decoder_panic`. Kept
    // behind `cfg(test)` so no permanent production API exists for it.
    #[cfg(test)]
    if event.speaker_ip == tests::PANIC_TRIGGER_IP {
        panic!("injected test panic while decoding event");
    }

    // One stamp for the whole event, taken from when the event was *observed*
    // upstream — not from `Instant::now()`. Everything between observation and
    // this line (HTTP receive, parse, two channel hops, worker scheduling) is
    // latency, not new information, and stamping here would make a stale NOTIFY
    // outrank a local write or a `fetch()` that genuinely saw the device later.
    let stamp = WriteStamp::observed_at(ChangeSource::Event, event.observed_at);

    // Handle ZoneGroupTopology events specially - they affect all speakers
    if let EventData::ZoneGroupTopology(ref zgt_event) = event.event_data {
        tracing::trace!(speaker_ip = %event.speaker_ip, "processing ZoneGroupTopology event");
        let mut topology_changes = decode_topology_event(zgt_event);
        {
            let (store, deliveries) = (store.read(), deliveries.read());
            topology_changes.retain_member_values(|member| {
                view_speaks_for(member, event.speaker_ip, &store, &deliveries)
            });
        }
        if let Some(update) = topology_changes.software_update.take() {
            // Before the groups: a NOTIFY that carries only this variable
            // has none, and `apply_topology_changes` ignores it.
            apply_software_update(store, watched, fanout, update, stamp);
        }
        let regrouped = apply_topology_changes(
            store,
            watched,
            fanout,
            ip_to_speaker,
            topology_changes,
            stamp,
        );
        let mut stale = Vec::new();
        for (speaker_id, held) in regrouped {
            let recent = held.iter().filter(|held| {
                event.observed_at.duration_since(held.observed_at) <= HELD_EVENT_WINDOW
            });
            for held_event in recent {
                stale.extend(handle_event(
                    held_event,
                    store,
                    watched,
                    fanout,
                    ip_to_speaker,
                    deliveries,
                ));
            }
            for target in coordinator_change_refreshes(
                COORDINATOR_OWNED,
                &store.read(),
                &watched.read(),
                &speaker_id,
            ) {
                // Every member of a group that moved asks its coordinator.
                if !stale.contains(&target) {
                    stale.push(target);
                }
            }
        }
        return stale;
    }

    // Look up speaker_id from IP for non-topology events
    let speaker_id = {
        let ip_map = ip_to_speaker.read();

        tracing::trace!(
            "ip_to_speaker map has {} entries: {:?}",
            ip_map.len(),
            ip_map.keys().collect::<Vec<_>>()
        );

        match ip_map.get(&event.speaker_ip) {
            Some(id) => id.clone(),
            None => {
                // Routine around an IP change (until the next topology event
                // remaps it) and for devices the SDK does not track, so not a
                // warning.
                tracing::debug!(
                    speaker_ip = %event.speaker_ip,
                    service = ?event.service,
                    "dropping event from a speaker IP not in the ip_to_speaker map"
                );
                return Vec::new();
            }
        }
    };

    tracing::trace!(
        "mapped IP {} to speaker_id {}",
        event.speaker_ip,
        speaker_id.as_str()
    );

    // For PerCoordinator services (e.g. AVTransport), skip events from
    // non-coordinator speakers. Their events carry empty/default values
    // because the coordinator owns playback state for the whole group.
    // The coordinator's events will be propagated to members below.
    if event.service.scope() == ServiceScope::PerCoordinator {
        let coordinator_lookup = {
            let s = store.read();
            s.speaker_to_group
                .get(&speaker_id)
                .and_then(|gid| s.groups.get(gid))
                .map(|group| group.coordinator_id == speaker_id)
        };

        // A lookup miss means we have no topology yet (or the speaker is absent
        // from it), so the speaker is treated as its own coordinator. That is
        // the right default for a standalone speaker and for the pre-topology
        // window, but it also means a stale/incomplete topology silently makes
        // every group member act as a coordinator — so say so out loud.
        let is_coordinator = coordinator_lookup.unwrap_or_else(|| {
            tracing::debug!(
                "no group data for {} while handling PerCoordinator {:?} event; \
                 treating it as its own coordinator",
                speaker_id.as_str(),
                event.service
            );
            true
        });

        if !is_coordinator {
            tracing::debug!(
                "holding PerCoordinator {:?} event from non-coordinator {}",
                event.service,
                speaker_id.as_str()
            );
            store
                .write()
                .held
                .insert((speaker_id, event.service), event.clone());
            return Vec::new();
        }
    }

    // Decode event
    let changes = decode_event(event);
    tracing::trace!(
        speaker = %speaker_id.as_str(),
        service = ?event.service,
        "decoded {} property changes from event",
        changes.len()
    );

    // Apply changes to the originating speaker (coordinator), keeping those
    // that changed its stored value: a NOTIFY repeats every variable, not
    // just the ones that moved.
    let changed: Vec<PropertyChange> = changes
        .iter()
        .filter(|change| {
            tracing::trace!(speaker = %speaker_id.as_str(), "applying change: {:?}", change);
            apply_property_change(store, watched, fanout, &speaker_id, change, stamp).changed()
        })
        .cloned()
        .collect();

    // For PerCoordinator services, notify group members who are watching
    // the properties that changed. No data is copied — members read the
    // coordinator's value at read time via get_resolved().
    if event.service.scope() == ServiceScope::PerCoordinator {
        let members = {
            let s = store.read();
            resolve_group_members(&s, &speaker_id)
        };
        if !members.is_empty() {
            // A notification, not a write, so nothing is ordered against this
            // stamp — but consumers read `ChangeEvent::timestamp` from it, and a
            // member must be told the same observation time as the coordinator,
            // so it reuses the event's stamp rather than taking a fresh one.
            notify_group_members(watched, fanout, &members, &changed, stamp);
        }
    }

    let mut s = store.write();
    let watched = watched.read();
    refresh_targets(
        REFRESH_TRIGGERS,
        &mut s,
        &watched,
        &speaker_id,
        event.service,
        &event.event_data,
        &changes,
    )
}

/// When an event makes a property's cached value stale.
#[derive(Clone, Copy)]
enum Trigger {
    /// A decoded change for which this returns true.
    Change(fn(&PropertyChange) -> bool),
    /// Any event from this service, whether or not it decodes to a change. A
    /// DeviceProperties NOTIFY can name no changed variable (status light,
    /// button lock), so the event itself is the signal.
    Notify(Service),
    /// A counter the event carries that moved since the last one this speaker
    /// sent. The device bumps it whenever the value changes without saying what
    /// the value now is. The function reads it, or `None` when the event does
    /// not carry it; `0` means there is no value, which the decoder stores
    /// itself, so it is recorded but never fetched.
    Counter(fn(&EventData) -> Option<u32>),
}

/// A property that events do not carry, and when to fetch it again.
#[derive(Clone, Copy)]
struct RefreshTrigger {
    key: &'static str,
    when: Trigger,
    /// [`reads_coordinator`] for the property: whether a group member's value
    /// is the coordinator's, so a member's watch asks for the coordinator's
    /// copy. A per-speaker value is fetched only when watched on that speaker.
    reads_coordinator: fn() -> bool,
}

/// Every property fetched again when an event makes it stale. A property joins
/// by adding a row; `sonos-sdk` maps the key to its fetch.
const REFRESH_TRIGGERS: &[RefreshTrigger] = &[
    RefreshTrigger {
        key: Position::KEY,
        when: Trigger::Change(position_jumped),
        reads_coordinator: reads_coordinator::<Position>,
    },
    RefreshTrigger {
        key: SleepTimer::KEY,
        when: Trigger::Counter(sleep_timer_generation),
        reads_coordinator: reads_coordinator::<SleepTimer>,
    },
    // Neither is evented. Changing one sends a DeviceProperties NOTIFY in
    // which nothing changed; ReplicationFilter has already dropped the ones
    // that only bump the household's settings counters.
    RefreshTrigger {
        key: StatusLight::KEY,
        when: Trigger::Notify(Service::DeviceProperties),
        reads_coordinator: reads_coordinator::<StatusLight>,
    },
    RefreshTrigger {
        key: ButtonLock::KEY,
        when: Trigger::Notify(Service::DeviceProperties),
        reads_coordinator: reads_coordinator::<ButtonLock>,
    },
    RefreshTrigger {
        key: Alarms::KEY,
        when: Trigger::Counter(alarm_list_version),
        reads_coordinator: reads_coordinator::<Alarms>,
    },
    RefreshTrigger {
        key: Favorites::KEY,
        when: Trigger::Counter(favorites_version),
        reads_coordinator: reads_coordinator::<Favorites>,
    },
    RefreshTrigger {
        key: Playlists::KEY,
        when: Trigger::Counter(playlists_version),
        reads_coordinator: reads_coordinator::<Playlists>,
    },
    RefreshTrigger {
        key: Queue::KEY,
        when: Trigger::Counter(queue_version),
        reads_coordinator: reads_coordinator::<Queue>,
    },
];

/// Sonos events never carry `RelTime`, so a cached `Position` only changes when
/// someone fetches it. It jumps when the track or the transport state changes
/// (a new track starts at 0:00; play, pause and stop move the anchor).
fn position_jumped(change: &PropertyChange) -> bool {
    matches!(
        change,
        PropertyChange::CurrentTrack(_) | PropertyChange::PlaybackState(_)
    )
}

/// Events carry only `SleepTimerGeneration`, never the remaining time. A
/// coordinator sends it when a timer is set, changed or cancelled, sometimes
/// twice in a row, and not when a timer runs out.
fn sleep_timer_generation(data: &EventData) -> Option<u32> {
    match data {
        EventData::AVTransport(state) => state.sleep_timer_generation,
        _ => None,
    }
}

/// Events carry only `AlarmListVersion`, `<speaker that made the last
/// edit>:<counter>`, never the list. The counter is household-wide and rises on
/// every alarm created, changed or deleted; `0` means the list was never
/// edited, so there are no alarms and nothing to fetch.
fn alarm_list_version(data: &EventData) -> Option<u32> {
    match data {
        EventData::AlarmClock(state) => state
            .alarm_list_version
            .as_deref()?
            .rsplit(':')
            .next()?
            .trim()
            .parse()
            .ok(),
        _ => None,
    }
}

/// Events carry only `FavoritesUpdateID`, never the list. See
/// [`household_list_version`].
fn favorites_version(data: &EventData) -> Option<u32> {
    let EventData::ContentDirectory(state) = data else {
        return None;
    };
    household_list_version(state, |s| &s.favorites_update_id, Favorites::CONTAINER)
}

/// Events carry only `SavedQueuesUpdateID`, never the list. See
/// [`household_list_version`].
fn playlists_version(data: &EventData) -> Option<u32> {
    let EventData::ContentDirectory(state) = data else {
        return None;
    };
    household_list_version(state, |s| &s.saved_queues_update_id, Playlists::CONTAINER)
}

/// The counter of a household list's version, `<speaker that made the last
/// edit>,<counter>` (`FavoritesUpdateID`, `SavedQueuesUpdateID`). The counter
/// is household-wide and rises on every entry added, changed or removed; `0`
/// (`RINCON_FFFFFFFFFFFF99999,0`) means the list was never edited.
///
/// A poll cannot read those versions. It reports the speaker's own version of
/// the list's `container` instead, which also moves on every edit, so the
/// counter falls back to that. The two numbers differ, so switching between
/// NOTIFYs and polls fetches the list once more than needed.
fn household_list_version(
    state: &ContentDirectoryState,
    version: fn(&ContentDirectoryState) -> &Option<String>,
    container: &str,
) -> Option<u32> {
    match version(state).as_deref() {
        Some(id) => id.rsplit(',').next()?.trim().parse().ok(),
        None => state.container_update_id(container),
    }
}

/// Queue events carry only the version of the speaker's queue, never its
/// tracks. It rises on every track added, removed or moved; `0` is a queue
/// never edited, which has no tracks. An event about the other queue
/// (`QueueID` 1) carries none. Only the coordinator's events get here: a
/// member's are held, since its own queue is not the group's.
fn queue_version(data: &EventData) -> Option<u32> {
    match data {
        EventData::Queue(state) => state.update_id,
        _ => None,
    }
}

/// The `(speaker, property key)` pairs to fetch again after an event from
/// `service` on `speaker_id` that carried `data` and decoded to `changes`:
/// every row of `triggers` the event fires. Only a watched value is worth the
/// round trip: watched on the speaker itself, or, for a value members read from
/// their coordinator, on any member of the group it coordinates.
///
/// Every [`Trigger::Counter`] row records the event's counter in `store`, watched
/// or not, so a repeat of the last value fetches nothing.
fn refresh_targets(
    triggers: &[RefreshTrigger],
    store: &mut StateStore,
    watched: &WatchCounts,
    speaker_id: &SpeakerId,
    service: Service,
    data: &EventData,
    changes: &[PropertyChange],
) -> Vec<(SpeakerId, &'static str)> {
    let members = resolve_group_members(store, speaker_id);
    triggers
        .iter()
        .filter(|row| match row.when {
            Trigger::Change(stale_when) => changes.iter().any(stale_when),
            Trigger::Notify(from) => from == service,
            Trigger::Counter(read) => {
                read(data).is_some_and(|n| store.record_counter(speaker_id, row.key, n) && n != 0)
            }
        })
        .filter(|row| {
            let members: &[SpeakerId] = if (row.reads_coordinator)() {
                &members
            } else {
                &[]
            };
            std::iter::once(speaker_id)
                .chain(members)
                .any(|id| is_pair_watched(watched, id, row.key))
        })
        .map(|row| (speaker_id.clone(), row.key))
        .collect()
}

/// The key of every property a group member reads from its coordinator
/// ([`reads_coordinator`]). A speaker that becomes or stops being a
/// coordinator drops its copy of all of them, and any speaker whose
/// coordinator changed reads another copy, so a watched one is fetched again
/// (see [`coordinator_change_refreshes`]).
///
/// `ValidPlayModes` and `NextTrack` are coordinator-owned too but are left
/// out: no action returns them, so there is nothing to fetch. Their dropped
/// copies read `None` until the next AVTransport event carries them.
const COORDINATOR_OWNED: &[&str] = &[
    PlaybackState::KEY,
    Position::KEY,
    CurrentTrack::KEY,
    PlayMode::KEY,
    CrossfadeMode::KEY,
    TransportActions::KEY,
    TransportStatus::KEY,
    SleepTimer::KEY,
    MediaSource::KEY,
    QueuePosition::KEY,
    Queue::KEY,
];

/// The `(speaker, property key)` pairs to fetch again after `speaker_id`'s
/// coordinator changed: every key of `owned` watched on the speaker, from its
/// new coordinator. Such a watch now reads another speaker's copy, which may
/// be missing or out of date. Its watch moves to the new coordinator's
/// subscription, but that fills the pair only with its first NOTIFY, and
/// never if the SUBSCRIBE fails.
fn coordinator_change_refreshes(
    owned: &[&'static str],
    store: &StateStore,
    watched: &WatchCounts,
    speaker_id: &SpeakerId,
) -> Vec<(SpeakerId, &'static str)> {
    let coordinator = store.resolve_coordinator(speaker_id);
    owned
        .iter()
        .filter(|key| is_pair_watched(watched, speaker_id, key))
        .map(|key| (coordinator.clone(), *key))
        .collect()
}

/// Whether the topology view sent from `sender_ip` may set `member`'s own
/// attributes (battery, ...).
///
/// Each speaker's ZoneGroupTopology subscription delivers that speaker's own
/// view of the whole household, and the views can disagree: for 26 minutes a
/// Roam's view gave its own battery as 99% while every other speaker's gave
/// 100%. With one subscription per watched speaker, the last NOTIFY would
/// win. So a member's own view is authoritative: while its own subscription
/// is live and has delivered a view, other views do not set its attributes.
/// Without one, any view does. The topology's structure (groups,
/// coordinators) is not filtered and stays last-wins.
fn view_speaks_for(
    member: &SpeakerId,
    sender_ip: IpAddr,
    store: &StateStore,
    deliveries: &Deliveries,
) -> bool {
    match store.speakers.get(member).map(|speaker| speaker.ip_address) {
        Some(ip) => ip == sender_ip || !deliveries.contains_key(&(ip, Service::ZoneGroupTopology)),
        None => true,
    }
}

/// Store the household's available update and, if it changed, emit it on
/// every speaker it is watched through.
///
/// It is one household value, and any speaker's ZoneGroupTopology view can
/// carry it first. Emitting only on the speaker that sent it would miss a
/// watcher on another speaker: by the time that speaker's own view arrives,
/// the value is unchanged and nothing is emitted.
fn apply_software_update(
    store: &RwLock<StateStore>,
    watched: &RwLock<WatchCounts>,
    fanout: &EventFanout,
    update: SoftwareUpdate,
    stamp: WriteStamp,
) {
    // A system-scoped write ignores the speaker id.
    let household = SpeakerId::new("");
    if !store
        .write()
        .set(&household, update.clone(), stamp)
        .changed()
    {
        return;
    }
    let watchers: Vec<SpeakerId> = watched
        .read()
        .keys()
        .filter(|(_, key)| *key == SoftwareUpdate::KEY)
        .map(|(speaker_id, _)| speaker_id.clone())
        .collect();
    for speaker_id in watchers {
        let change = PropertyChange::SoftwareUpdate(update.clone());
        fanout.send(ChangeEvent::new(speaker_id, change, stamp));
    }
}

/// Apply topology changes from a ZoneGroupTopology event
///
/// This function:
/// 1. Clears existing groups from the store
/// 2. Adds new groups from the TopologyChanges
/// 3. Updates GroupMembership, Battery, RoomName, SoftwareVersion and
///    BondedSet for each speaker, and each group's GroupName
/// 4. Updates boot_seq, speaker IPs, and home theaters
/// 5. Emits change events for watched GroupMembership, Battery, RoomName,
///    SoftwareVersion, BondedSet and GroupName properties
/// 6. Forgets the coordinator-owned values and counters of every speaker that
///    became or stopped being a coordinator (see
///    [`StateStore::forget_coordinator_values`])
/// 7. Emits the value a watched coordinator-owned property now reads, where
///    the new coordinator has one and it differs from what the speaker read
///    before (see [`StateStore::resolved_coordinator_owned`]). A speaker that
///    joins a group sends its own `x-rincon:` NOTIFY first; without this its
///    watchers would be left with that, while it reads the coordinator's
///    values. A value its new coordinator does not have yet is told when it
///    arrives, by the fetch or the first NOTIFY.
///
/// Returns every listed speaker whose coordinator changed, including a member
/// that moved straight from one group to another, with the events the
/// coordinator gate held for it if it is now a coordinator, for the caller to
/// apply.
///
/// A topology event with no groups is treated as a *partial* event and ignored,
/// not as "the household has no groups" — see the early return below.
///
/// `stamp` is the observation stamp of the originating event and covers the whole
/// snapshot: every membership in a single topology event was observed at the same
/// moment, so they must not be able to order against each other.
fn apply_topology_changes(
    store: &Arc<RwLock<StateStore>>,
    watched: &Arc<RwLock<WatchCounts>>,
    fanout: &EventFanout,
    ip_to_speaker: &Arc<RwLock<std::collections::HashMap<IpAddr, SpeakerId>>>,
    changes: TopologyChanges,
    stamp: WriteStamp,
) -> Vec<(SpeakerId, Vec<EnrichedEvent>)> {
    tracing::debug!(
        "applying topology changes: {} groups, {} memberships",
        changes.groups.len(),
        changes.memberships.len()
    );

    // A ZoneGroupTopology NOTIFY does not have to carry ZoneGroupState. Sonos
    // sends topology events for other variables too (AlarmRunSequence,
    // ThirdPartyMediaServersX, an empty <VanishedDevices></VanishedDevices>,
    // ...), and `ZoneGroupTopologyEvent::zone_groups()` returns an empty Vec
    // when the ZoneGroupState variable is absent. Clearing on such an event
    // would drop every group, every group property, and every speaker→group
    // mapping in response to an unrelated update, leaving `groups()` empty and
    // coordinator resolution wrong until the next full snapshot arrived.
    if changes.groups.is_empty() {
        // Routine (see above), so debug rather than warn.
        tracing::debug!(
            "ignoring ZoneGroupTopology event with no zone groups \
             ({} memberships, {} boot_seqs, {} IPs, {} home theaters): treating it as a \
             partial event rather than clearing cached group state",
            changes.memberships.len(),
            changes.boot_seqs.len(),
            changes.speaker_ips.len(),
            changes.home_theaters.len()
        );
        return Vec::new();
    }

    // Taken first: the store lock is never held while waiting for this one.
    let watched_pairs: Vec<(SpeakerId, &'static str)> = watched.read().keys().cloned().collect();

    // Apply all changes within a single write lock
    let (speaker_writes, ip_updates, regrouped, moved) = {
        let mut store = store.write();
        let read_before: Vec<Option<PropertyChange>> = watched_pairs
            .iter()
            .map(|(id, key)| store.resolved_coordinator_owned(id, key))
            .collect();
        let listed: Vec<SpeakerId> = changes
            .groups
            .iter()
            .flat_map(|group| group.member_ids.iter().cloned())
            .collect();
        let coordinator_before: Vec<SpeakerId> = listed
            .iter()
            .map(|id| store.resolve_coordinator(id))
            .collect();

        // 1. Clear existing groups, keeping the cached properties (volume, mute)
        //    of groups that come back unchanged. A full snapshot re-lists every
        //    group, not just the ones that changed, and GroupRenderingControl
        //    only sends an event when a value changes, so a dropped value would
        //    stay empty until the user next touched that group's volume.
        let kept_props = store.take_unchanged_group_props(&changes.groups);
        store.clear_groups();

        // 2. Add new groups
        for group in changes.groups {
            tracing::trace!(
                "adding group {} with {} members",
                group.id.as_str(),
                group.member_ids.len()
            );
            store.add_group(group);
        }
        for (group_id, props) in kept_props {
            store.group_props.insert(group_id, props);
        }

        // A speaker that joined a group kept the values it had as a
        // coordinator, and one that left kept the ones from when it joined:
        // the gate drops a member's own events, so nothing updated them in
        // between. Reads resolve to its own copy again once it leaves.
        // A member that moved straight to another group flipped neither way,
        // but reads another coordinator's copy now, so it is listed too.
        let mut regrouped = Vec::new();
        for (speaker_id, before) in listed.into_iter().zip(coordinator_before) {
            let now = store.resolve_coordinator(&speaker_id);
            if now == before {
                continue;
            }
            let (was, is) = (before == speaker_id, now == speaker_id);
            if is == was {
                regrouped.push((speaker_id, Vec::new()));
                continue;
            }
            let held = store.forget_coordinator_values(&speaker_id);
            for row in REFRESH_TRIGGERS
                .iter()
                .filter(|row| (row.reads_coordinator)())
            {
                store.forget_counter(&speaker_id, row.key);
            }
            // Held events are a member's own: only a coordinator's apply.
            regrouped.push((speaker_id, if is { held } else { Vec::new() }));
        }

        // 7. What each watched coordinator-owned pair reads now, where it
        //    differs. Before the flipped speakers' held events apply, so a
        //    speaker that left reads nothing here and is told by its own event.
        let moved: Vec<(SpeakerId, PropertyChange)> = watched_pairs
            .into_iter()
            .zip(read_before)
            .filter_map(|((id, key), before)| {
                let now = store.resolved_coordinator_owned(&id, key)?;
                (before.as_ref() != Some(&now)).then_some((id, now))
            })
            .collect();

        // 3. Update GroupMembership, Battery, RoomName, SoftwareVersion and
        //    BondedSet for each speaker, and GroupName for each group, and track
        //    which ones changed. The value is kept alongside the flag because
        //    the change event carries it, and re-reading it afterwards would
        //    race a subsequent topology event. Every snapshot repeats both, so
        //    most of these writes are no-ops that emit nothing.
        let mut speaker_writes = Vec::new();
        for (speaker_id, membership) in changes.memberships {
            let outcome = store.set(&speaker_id, membership.clone(), stamp);
            speaker_writes.push((
                speaker_id,
                outcome,
                PropertyChange::GroupMembership(membership),
            ));
        }
        for (speaker_id, battery) in changes.batteries {
            let outcome = store.set(&speaker_id, battery.clone(), stamp);
            speaker_writes.push((speaker_id, outcome, PropertyChange::Battery(battery)));
        }
        for (speaker_id, name) in changes.room_names {
            let outcome = store.set(&speaker_id, name.clone(), stamp);
            speaker_writes.push((speaker_id, outcome, PropertyChange::RoomName(name)));
        }
        for (speaker_id, version) in changes.software_versions {
            let outcome = store.set(&speaker_id, version.clone(), stamp);
            speaker_writes.push((
                speaker_id,
                outcome,
                PropertyChange::SoftwareVersion(version),
            ));
        }
        for (speaker_id, set) in changes.bonded_sets {
            let outcome = store.set(&speaker_id, set.clone(), stamp);
            speaker_writes.push((speaker_id, outcome, PropertyChange::BondedSet(set)));
        }
        // Stored on the coordinator's group, and emitted where a group watch
        // holds its pair: on the coordinator.
        for (coordinator_id, name) in changes.group_names {
            let change = PropertyChange::GroupName(name);
            let outcome = change.apply(&mut store, &coordinator_id, stamp);
            speaker_writes.push((coordinator_id, outcome, change));
        }

        // 4. Update boot_seq for each speaker
        for (speaker_id, boot_seq) in changes.boot_seqs {
            if let Some(speaker) = store.speakers.get_mut(&speaker_id) {
                speaker.boot_seq = boot_seq;
            }
        }

        // 5. Apply IP updates from topology location URLs
        let mut changed_ips = Vec::new();
        for (speaker_id, new_ip) in &changes.speaker_ips {
            if let Some(old_ip) = store.update_speaker_ip_address(speaker_id, *new_ip) {
                tracing::info!(
                    speaker = %speaker_id.as_str(),
                    old_ip = %old_ip,
                    new_ip = %new_ip,
                    "speaker IP changed"
                );
                changed_ips.push((old_ip, *new_ip, speaker_id.clone()));
            }
        }

        // 6. Store each main speaker's satellites, and the invisible members
        store.home_theaters = changes.home_theaters.into_iter().collect();
        store.invisible_members = changes.invisible_members.into_iter().collect();

        (speaker_writes, changed_ips, regrouped, moved)
    };

    // Update ip_to_speaker reverse map (outside store lock)
    if !ip_updates.is_empty() {
        let mut map = ip_to_speaker.write();
        for (old_ip, new_ip, speaker_id) in ip_updates {
            map.remove(&old_ip);
            map.insert(new_ip, speaker_id);
        }
    }

    // Emit change events for watched properties (outside write locks)
    let watched_set = watched.read();

    for (speaker_id, outcome, change) in speaker_writes {
        if outcome.changed() && is_pair_watched(&watched_set, &speaker_id, change.key()) {
            tracing::debug!(
                "{} changed for {}, emitting event",
                change.key(),
                speaker_id.as_str()
            );
            fanout.send(ChangeEvent::new(speaker_id, change, stamp));
        }
    }
    for (speaker_id, change) in moved {
        if is_pair_watched(&watched_set, &speaker_id, change.key()) {
            tracing::debug!(
                "{} of {} now reads its new coordinator's value, emitting event",
                change.key(),
                speaker_id.as_str()
            );
            fanout.send(ChangeEvent::new(speaker_id, change, stamp));
        }
    }

    regrouped
}

/// Resolve the non-coordinator group members for the given coordinator speaker.
///
/// Returns an empty Vec if:
/// - The speaker is not in any group
/// - The speaker is not the coordinator of its group
/// - The group has only one member (standalone speaker)
fn resolve_group_members(store: &StateStore, speaker_id: &SpeakerId) -> Vec<SpeakerId> {
    store
        .speaker_to_group
        .get(speaker_id)
        .and_then(|gid| store.groups.get(gid))
        .filter(|group| group.coordinator_id == *speaker_id && group.member_ids.len() > 1)
        .map(|group| {
            group
                .member_ids
                .iter()
                .filter(|id| *id != speaker_id)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Notify group members who are watching speaker-scoped properties that changed
/// on the coordinator.
///
/// `changes` holds only the changes whose write changed the coordinator's
/// stored value, so a member is told of a change exactly when the coordinator
/// is, and a NOTIFY that repeats the same values tells nobody anything.
///
/// Nothing is written to the members' bags — the coordinator's single stored
/// value stays the only copy, and a member's `get_property` still resolves to it
/// via `StateStore::get_resolved()`. What the member now receives is the
/// coordinator's value *on the event*, which is the same value it would resolve
/// to, delivered without a second lookup.
fn notify_group_members(
    watched: &Arc<RwLock<WatchCounts>>,
    fanout: &EventFanout,
    members: &[SpeakerId],
    changes: &[PropertyChange],
    stamp: WriteStamp,
) {
    let watched_set = watched.read();
    for member_id in members {
        for change in changes {
            if change.scope() == Scope::Speaker {
                let key = change.key();
                if is_pair_watched(&watched_set, member_id, key) {
                    tracing::debug!(
                        "notifying member {} of coordinator change for {}",
                        member_id.as_str(),
                        key
                    );
                    fanout.send(ChangeEvent::new(member_id.clone(), change.clone(), stamp));
                }
            }
        }
    }
}

/// Apply a single property change to the store.
///
/// `stamp` comes from the originating event's observation instant and is reused
/// for the notification, so the stored entry and the emitted `ChangeEvent` agree
/// on when this value was observed. It is a parameter rather than taken here
/// because this function runs arbitrarily long after the observation.
///
/// Returns the write's outcome, so the caller tells group members of only the
/// changes that changed something.
fn apply_property_change(
    store: &Arc<RwLock<StateStore>>,
    watched: &Arc<RwLock<WatchCounts>>,
    fanout: &EventFanout,
    speaker_id: &SpeakerId,
    change: &PropertyChange,
    stamp: WriteStamp,
) -> WriteOutcome {
    let key = change.key();

    let outcome = {
        let mut store = store.write();
        change.apply(&mut store, speaker_id, stamp)
    };

    if outcome.changed() {
        let is_watched = is_pair_watched(&watched.read(), speaker_id, key);

        if is_watched {
            tracing::debug!(
                "property {} changed for {}, emitting event",
                key,
                speaker_id.as_str()
            );
            fanout.send(ChangeEvent::new(speaker_id.clone(), change.clone(), stamp));
        }
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iter::ChangeIterator;
    use crate::model::GroupId;
    use crate::property::{
        Battery, BondKind, BondedSet, ChargingState, GroupInfo, GroupMembership, GroupName,
        MicEnabled, Mute, Property, RoomName, SoftwareVersion, Volume,
    };
    use crate::state::retain_direct_watch;

    use sonos_api::Service;
    use sonos_events::WatchRegistry;

    /// Events from this IP make `handle_event` panic, so the worker loop's
    /// `catch_unwind` guard can be tested without a permanent production hook.
    pub(super) const PANIC_TRIGGER_IP: IpAddr =
        IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 255));

    /// An event-sourced stamp for "now", for tests that only need a valid one.
    fn test_stamp() -> WriteStamp {
        WriteStamp::now(ChangeSource::Event)
    }

    #[test]
    fn test_apply_property_change_volume() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let speaker_id = SpeakerId::new("test-speaker");

        // Add speaker to store first
        {
            let mut s = store.write();
            s.add_speaker(crate::model::SpeakerInfo {
                id: speaker_id.clone(),
                name: "Test".to_string(),
                room_name: "Test".to_string(),
                ip_address: "192.168.1.100".parse().unwrap(),
                port: 1400,
                model_name: "Test".to_string(),
                boot_seq: 0,
            });
        }

        // Apply change without watch
        apply_property_change(
            &store,
            &watched,
            &fanout,
            &speaker_id,
            &PropertyChange::Volume(Volume(50)),
            test_stamp(),
        );

        // No event should be emitted (not watched)
        assert!(iter.try_recv().is_none());

        // Verify value was stored
        let stored: Option<Volume> = store.read().get(&speaker_id);
        assert_eq!(stored, Some(Volume(50)));
    }

    #[test]
    fn test_apply_property_change_with_watch() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let speaker_id = SpeakerId::new("test-speaker");

        // Add speaker to store
        {
            let mut s = store.write();
            s.add_speaker(crate::model::SpeakerInfo {
                id: speaker_id.clone(),
                name: "Test".to_string(),
                room_name: "Test".to_string(),
                ip_address: "192.168.1.100".parse().unwrap(),
                port: 1400,
                model_name: "Test".to_string(),
                boot_seq: 0,
            });
        }

        // Register watch
        retain_direct_watch(&watched, &speaker_id, Volume::KEY);

        // Apply change
        apply_property_change(
            &store,
            &watched,
            &fanout,
            &speaker_id,
            &PropertyChange::Volume(Volume(75)),
            test_stamp(),
        );

        // Event should be emitted
        let event = iter.try_recv().unwrap();
        assert_eq!(event.speaker_id, speaker_id);
        assert_eq!(event.property_key(), Volume::KEY);
        assert_eq!(event.service(), Service::RenderingControl);
    }

    // ========================================================================
    // Unit Tests for apply_topology_changes
    // ========================================================================

    /// Helper to create a SpeakerInfo for testing
    fn make_speaker_info(id: &str, name: &str, ip: &str) -> crate::model::SpeakerInfo {
        crate::model::SpeakerInfo {
            id: SpeakerId::new(id),
            name: name.to_string(),
            room_name: name.to_string(),
            ip_address: ip.parse().unwrap(),
            port: 1400,
            model_name: "Test".to_string(),
            boot_seq: 0,
        }
    }

    #[test]
    fn test_apply_property_change_group_volume() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());

        let speaker_id = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");

        // Add speaker and group to store
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.add_group(GroupInfo::new(
                group_id.clone(),
                speaker_id.clone(),
                vec![speaker_id.clone()],
            ));
        }

        // Apply GroupVolume change via the coordinator speaker
        apply_property_change(
            &store,
            &watched,
            &fanout,
            &speaker_id,
            &PropertyChange::GroupVolume(crate::property::GroupVolume(75)),
            test_stamp(),
        );

        // Verify value was stored in group_props
        let s = store.read();
        let stored: Option<crate::property::GroupVolume> = s.get_group(&group_id);
        assert_eq!(stored, Some(crate::property::GroupVolume(75)));
    }

    #[test]
    fn test_apply_property_change_group_volume_no_group() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());

        let speaker_id = SpeakerId::new("RINCON_111");

        // Add speaker but no group
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
        }

        // Apply GroupVolume change - should be silently dropped
        apply_property_change(
            &store,
            &watched,
            &fanout,
            &speaker_id,
            &PropertyChange::GroupVolume(crate::property::GroupVolume(50)),
            test_stamp(),
        );

        // No crash, no stored value
        let s = store.read();
        assert!(s.group_props.is_empty());
    }

    #[test]
    fn test_apply_topology_changes_updates_groups() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());

        // Add speakers to store
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.add_speaker(make_speaker_info("RINCON_222", "Kitchen", "192.168.1.102"));
        }

        // Create topology changes with one group containing both speakers
        let group_id = GroupId::new("RINCON_111:1");
        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");

        let changes = TopologyChanges {
            groups: vec![GroupInfo::new(
                group_id.clone(),
                speaker1.clone(),
                vec![speaker1.clone(), speaker2.clone()],
            )],
            memberships: vec![
                (
                    speaker1.clone(),
                    GroupMembership::new(group_id.clone(), true),
                ),
                (
                    speaker2.clone(),
                    GroupMembership::new(group_id.clone(), false),
                ),
            ],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters: vec![],
            invisible_members: vec![],
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        apply_topology_changes(
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            changes,
            test_stamp(),
        );

        // Verify groups are updated
        let s = store.read();
        assert_eq!(s.groups.len(), 1);

        let group = s.groups.get(&group_id).unwrap();
        assert_eq!(group.coordinator_id, speaker1);
        assert_eq!(group.member_ids.len(), 2);
        assert!(group.member_ids.contains(&speaker1));
        assert!(group.member_ids.contains(&speaker2));
    }

    #[test]
    fn test_apply_topology_changes_replaces_home_theaters_and_invisible_members() {
        use crate::model::{SatelliteMember, SatelliteRole};

        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        let main = SpeakerId::new("RINCON_MAIN");
        let group_id = GroupId::new("RINCON_MAIN:1");
        let sub = SatelliteMember::new(SpeakerId::new("RINCON_SUB"), SatelliteRole::Sub);
        let right = SpeakerId::new("RINCON_RIGHT");

        let snapshot = |home_theaters: Vec<(SpeakerId, Vec<SatelliteMember>)>,
                        invisible_members: Vec<SpeakerId>| TopologyChanges {
            groups: vec![GroupInfo::new(
                group_id.clone(),
                main.clone(),
                vec![main.clone()],
            )],
            memberships: vec![(main.clone(), GroupMembership::new(group_id.clone(), true))],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters,
            invisible_members,
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };

        let apply = |changes| {
            apply_topology_changes(
                &store,
                &watched,
                &fanout,
                &ip_to_speaker,
                changes,
                test_stamp(),
            );
        };

        apply(snapshot(
            vec![(main.clone(), vec![sub.clone()])],
            vec![right.clone()],
        ));
        assert_eq!(
            store.read().home_theaters.get(&main),
            Some(&vec![sub.clone()])
        );
        assert!(store.read().invisible_members.contains(&right));

        // The sub and the pair are removed in the Sonos app: the next
        // snapshot drops them.
        apply(snapshot(vec![], vec![]));
        assert!(store.read().home_theaters.is_empty());
        assert!(store.read().invisible_members.is_empty());
    }

    #[test]
    fn test_apply_topology_changes_updates_group_membership() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());

        // Add speakers to store
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.add_speaker(make_speaker_info("RINCON_222", "Kitchen", "192.168.1.102"));
        }

        let group_id = GroupId::new("RINCON_111:1");
        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");

        let changes = TopologyChanges {
            groups: vec![GroupInfo::new(
                group_id.clone(),
                speaker1.clone(),
                vec![speaker1.clone(), speaker2.clone()],
            )],
            memberships: vec![
                (
                    speaker1.clone(),
                    GroupMembership::new(group_id.clone(), true),
                ),
                (
                    speaker2.clone(),
                    GroupMembership::new(group_id.clone(), false),
                ),
            ],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters: vec![],
            invisible_members: vec![],
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        apply_topology_changes(
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            changes,
            test_stamp(),
        );

        // Verify GroupMembership is updated for each speaker
        let s = store.read();

        let membership1: Option<GroupMembership> = s.get(&speaker1);
        assert!(membership1.is_some());
        let m1 = membership1.unwrap();
        assert_eq!(m1.group_id, group_id);
        assert!(m1.is_coordinator);

        let membership2: Option<GroupMembership> = s.get(&speaker2);
        assert!(membership2.is_some());
        let m2 = membership2.unwrap();
        assert_eq!(m2.group_id, group_id);
        assert!(!m2.is_coordinator);
    }

    #[test]
    fn test_apply_topology_changes_emits_events_for_watched_properties() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");

        // Add speakers to store
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.add_speaker(make_speaker_info("RINCON_222", "Kitchen", "192.168.1.102"));
        }

        // Watch GroupMembership for speaker1 only
        retain_direct_watch(&watched, &speaker1, GroupMembership::KEY);

        let group_id = GroupId::new("RINCON_111:1");

        let changes = TopologyChanges {
            groups: vec![GroupInfo::new(
                group_id.clone(),
                speaker1.clone(),
                vec![speaker1.clone(), speaker2.clone()],
            )],
            memberships: vec![
                (
                    speaker1.clone(),
                    GroupMembership::new(group_id.clone(), true),
                ),
                (
                    speaker2.clone(),
                    GroupMembership::new(group_id.clone(), false),
                ),
            ],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters: vec![],
            invisible_members: vec![],
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        apply_topology_changes(
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            changes,
            test_stamp(),
        );

        // Should receive event for speaker1 (watched) but not speaker2 (not watched)
        let event = iter.try_recv().unwrap();
        assert_eq!(event.speaker_id, speaker1);
        assert_eq!(event.property_key(), GroupMembership::KEY);
        assert_eq!(event.service(), Service::ZoneGroupTopology);

        // No more events (speaker2 is not watched)
        assert!(iter.try_recv().is_none());
    }

    #[test]
    fn test_apply_topology_changes_stores_battery_and_emits_on_change() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);
        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));

        let roam = SpeakerId::new("RINCON_111");
        store
            .write()
            .add_speaker(make_speaker_info("RINCON_111", "Office", "192.168.1.101"));
        retain_direct_watch(&watched, &roam, Battery::KEY);

        let group_id = GroupId::new("RINCON_111:1");
        let apply = |battery: Battery| {
            let changes = TopologyChanges {
                groups: vec![GroupInfo::new(
                    group_id.clone(),
                    roam.clone(),
                    vec![roam.clone()],
                )],
                memberships: vec![],
                boot_seqs: vec![],
                speaker_ips: vec![],
                home_theaters: vec![],
                invisible_members: vec![],
                batteries: vec![(roam.clone(), battery)],
                room_names: vec![],
                software_versions: vec![],
                bonded_sets: vec![],
                group_names: vec![],
                software_update: None,
            };
            apply_topology_changes(
                &store,
                &watched,
                &fanout,
                &ip_to_speaker,
                changes,
                test_stamp(),
            );
        };

        let full = Battery::new(99, ChargingState::Charging, Some(35));
        apply(full.clone());
        assert_eq!(store.read().get::<Battery>(&roam), Some(full.clone()));
        let event = iter.try_recv().unwrap();
        assert!(matches!(event.change, PropertyChange::Battery(ref b) if *b == full));

        // Sonos re-sends the whole topology for unrelated changes.
        apply(full);
        assert!(iter.try_recv().is_none());

        let warmer = Battery::new(99, ChargingState::Charging, Some(36));
        apply(warmer.clone());
        let event = iter.try_recv().unwrap();
        assert!(matches!(event.change, PropertyChange::Battery(ref b) if *b == warmer));
    }

    // ========================================================================
    // Per-member topology attributes come from the member's own view
    // ========================================================================

    const ROAM_IP: &str = "192.0.2.88";
    const OFFICE_IP: &str = "192.0.2.41";

    /// A store knowing a Roam and an Office speaker, no subscriptions, and the
    /// watch registry the event manager would drive.
    struct TwoViews {
        store: Arc<RwLock<StateStore>>,
        fanout: Arc<EventFanout>,
        registry: StateWatchRegistry,
    }

    impl TwoViews {
        fn new() -> Self {
            let store = Arc::new(RwLock::new(StateStore::new()));
            let mut ips = HashMap::new();
            for (id, name, ip) in [
                ("RINCON_ROAM", "Roam", ROAM_IP),
                ("RINCON_OFFICE", "Office", OFFICE_IP),
            ] {
                store.write().add_speaker(make_speaker_info(id, name, ip));
                ips.insert(ip.parse().unwrap(), SpeakerId::new(id));
            }
            let registry = StateWatchRegistry {
                ip_to_speaker: Arc::new(RwLock::new(ips)),
                ..Default::default()
            };
            Self {
                store,
                fanout: Arc::new(EventFanout::new()),
                registry,
            }
        }

        /// The Roam's ZoneGroupTopology subscription opens.
        fn subscribe_roam(&self) {
            self.registry.register_watch(
                &SpeakerId::new("RINCON_ROAM"),
                Battery::KEY,
                Service::ZoneGroupTopology,
            );
        }

        /// The Roam's ZoneGroupTopology guard drops and its subscription is
        /// torn down.
        fn unsubscribe_roam(&self) {
            self.registry
                .unregister_watch(&SpeakerId::new("RINCON_ROAM"), Battery::KEY);
            self.registry
                .subscription_ended(ROAM_IP.parse().unwrap(), Service::ZoneGroupTopology);
        }

        fn run(&self, event: EnrichedEvent) {
            run_event_loop(
                std::iter::once(event),
                &self.store,
                &self.fanout,
                &OnceLock::new(),
                &self.registry,
                &CoordinatorWatches::default(),
            );
        }
    }

    /// The ZoneGroupTopology NOTIFY sent from `from_ip`: both speakers in group
    /// `group`, the Roam's `MoreInfo` reporting `batt_pct`.
    fn view(from_ip: &str, group: &str, batt_pct: u8) -> EnrichedEvent {
        use sonos_api::services::zone_group_topology::events::{
            ZoneGroupInfo, ZoneGroupMemberInfo,
        };
        use sonos_api::services::zone_group_topology::state::ZoneGroupTopologyState;
        use sonos_events::{EventSource, RegistrationId};

        let member = |uuid: &str, ip: &str, more_info: String| {
            let location = format!("http://{ip}:1400/xml/device_description.xml");
            let mut member = ZoneGroupMemberInfo::new(uuid, &location, uuid);
            member.more_info = more_info;
            member
        };
        let roam = member("RINCON_ROAM", ROAM_IP, format!("BattPct:{batt_pct}"));
        let office = member("RINCON_OFFICE", OFFICE_IP, String::new());
        EnrichedEvent::observed_at(
            RegistrationId::new(1),
            from_ip.parse().unwrap(),
            Service::ZoneGroupTopology,
            EventSource::UPnPNotification {
                subscription_id: "uuid:test".to_string(),
            },
            EventData::ZoneGroupTopology(ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
                "RINCON_ROAM",
                group,
                vec![roam, office],
            )])),
            std::time::Instant::now(),
        )
    }

    fn roam_battery_level(store: &RwLock<StateStore>) -> Option<u8> {
        store
            .read()
            .get::<Battery>(&SpeakerId::new("RINCON_ROAM"))
            .map(|battery| battery.level)
    }

    /// The Roam's own view says 99% and the Office's view, arriving later,
    /// says 100%: the Roam's own view wins. The Office's view still sets the
    /// group structure.
    #[test]
    fn test_member_attributes_come_from_the_members_own_view() {
        let views = TwoViews::new();
        views.subscribe_roam();

        views.run(view(ROAM_IP, "RINCON_ROAM:1", 99));
        views.run(view(OFFICE_IP, "RINCON_ROAM:2", 100));

        assert_eq!(roam_battery_level(&views.store), Some(99));
        let membership = views
            .store
            .read()
            .get::<GroupMembership>(&SpeakerId::new("RINCON_ROAM"))
            .unwrap();
        assert_eq!(membership.group_id, GroupId::new("RINCON_ROAM:2"));
    }

    /// With no live subscription of its own, a member's attributes come from
    /// whichever view arrives, including after its own subscription ends.
    #[test]
    fn test_member_attributes_come_from_any_view_without_its_own() {
        let views = TwoViews::new();

        views.run(view(OFFICE_IP, "RINCON_ROAM:1", 100));
        assert_eq!(roam_battery_level(&views.store), Some(100));

        views.subscribe_roam();
        views.run(view(ROAM_IP, "RINCON_ROAM:1", 99));
        views.unsubscribe_roam();
        views.run(view(OFFICE_IP, "RINCON_ROAM:1", 100));
        assert_eq!(roam_battery_level(&views.store), Some(100));
    }

    /// A view of the Roam's own that reaches the worker after its subscription
    /// was torn down (queued, or routed before the task closed) does not make
    /// its own view count as live again.
    #[test]
    fn test_own_view_arriving_after_teardown_does_not_take_back_authority() {
        let views = TwoViews::new();
        views.subscribe_roam();
        views.run(view(ROAM_IP, "RINCON_ROAM:1", 99));

        views.unsubscribe_roam();
        views.run(view(ROAM_IP, "RINCON_ROAM:1", 99));
        views.run(view(OFFICE_IP, "RINCON_ROAM:1", 100));

        assert_eq!(roam_battery_level(&views.store), Some(100));
    }

    /// `view` with the Roam named `name`.
    fn view_naming_roam(from_ip: &str, name: &str) -> EnrichedEvent {
        let mut event = view(from_ip, "RINCON_ROAM:1", 99);
        if let EventData::ZoneGroupTopology(state) = &mut event.event_data {
            state.zone_groups[0].members[0].zone_name = name.to_string();
        }
        event
    }

    /// A rename in the Sonos app reaches a room name watcher once. Another
    /// speaker's view still showing the old name cannot rename it back.
    #[test]
    fn test_room_name_follows_a_rename_in_the_speakers_own_view() {
        let views = TwoViews::new();
        let changes = ChangeIterator::new(&views.fanout);
        let roam = SpeakerId::new("RINCON_ROAM");
        views
            .registry
            .register_watch(&roam, RoomName::KEY, Service::ZoneGroupTopology);

        views.run(view_naming_roam(ROAM_IP, "Office / Roam"));
        views.run(view_naming_roam(ROAM_IP, "Office / Roam"));
        views.run(view_naming_roam(ROAM_IP, "Den"));
        views.run(view_naming_roam(OFFICE_IP, "Office / Roam"));

        let names: Vec<String> = std::iter::from_fn(|| changes.try_recv())
            .filter_map(|event| match event.change {
                PropertyChange::RoomName(name) => Some(name.0),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["Office / Roam", "Den"]);
        assert_eq!(
            views.store.read().get::<RoomName>(&roam),
            Some(RoomName::new("Den"))
        );
    }

    /// The group names a watcher of the Roam's group's name was told.
    fn told_group_names(changes: &ChangeIterator) -> Vec<String> {
        std::iter::from_fn(|| changes.try_recv())
            .filter_map(|event| match event.change {
                PropertyChange::GroupName(name) => Some(name.0),
                _ => None,
            })
            .collect()
    }

    /// Renaming the coordinator's room renames its group, once. Another
    /// speaker's view still showing the old room name cannot rename it back.
    #[test]
    fn test_group_name_follows_a_rename_in_the_coordinators_own_view() {
        let views = TwoViews::new();
        let changes = ChangeIterator::new(&views.fanout);
        let roam = SpeakerId::new("RINCON_ROAM");
        views
            .registry
            .register_watch(&roam, GroupName::KEY, Service::ZoneGroupTopology);

        views.run(view_naming_roam(ROAM_IP, "Office / Roam"));
        views.run(view_naming_roam(ROAM_IP, "Office / Roam"));
        views.run(view_naming_roam(ROAM_IP, "Den"));
        views.run(view_naming_roam(OFFICE_IP, "Office / Roam"));

        assert_eq!(told_group_names(&changes), ["Office / Roam + 1", "Den + 1"]);
        assert_eq!(
            views
                .store
                .read()
                .get_group::<GroupName>(&GroupId::new("RINCON_ROAM:1")),
            Some(GroupName::new("Den + 1"))
        );
    }

    /// The Office leaves the Roam's group, which keeps its id, and joins it
    /// again: the name drops and regains its `+ 1`.
    #[test]
    fn test_group_name_follows_a_regroup() {
        let views = TwoViews::new();
        let changes = ChangeIterator::new(&views.fanout);
        views.registry.register_watch(
            &SpeakerId::new("RINCON_ROAM"),
            GroupName::KEY,
            Service::ZoneGroupTopology,
        );
        let office_alone = || {
            let mut event = view(ROAM_IP, "RINCON_ROAM:1", 99);
            if let EventData::ZoneGroupTopology(state) = &mut event.event_data {
                let office = state.zone_groups[0].members.pop().unwrap();
                state.zone_groups.push(
                    sonos_api::services::zone_group_topology::events::ZoneGroupInfo::new(
                        "RINCON_OFFICE",
                        "RINCON_OFFICE:7",
                        vec![office],
                    ),
                );
            }
            event
        };

        views.run(view(ROAM_IP, "RINCON_ROAM:1", 99));
        views.run(office_alone());
        views.run(view(ROAM_IP, "RINCON_ROAM:1", 99));

        assert_eq!(
            told_group_names(&changes),
            ["RINCON_ROAM + 1", "RINCON_ROAM", "RINCON_ROAM + 1"]
        );
    }

    /// `view` with the Roam running firmware `version`.
    fn view_with_roam_version(from_ip: &str, version: &str) -> EnrichedEvent {
        let mut event = view(from_ip, "RINCON_ROAM:1", 99);
        if let EventData::ZoneGroupTopology(state) = &mut event.event_data {
            state.zone_groups[0].members[0].software_version = version.to_string();
        }
        event
    }

    /// A firmware update reaches a software version watcher once. Another
    /// speaker's view still showing the old version cannot roll it back.
    #[test]
    fn test_software_version_follows_an_update_in_the_speakers_own_view() {
        let views = TwoViews::new();
        let changes = ChangeIterator::new(&views.fanout);
        let roam = SpeakerId::new("RINCON_ROAM");
        views
            .registry
            .register_watch(&roam, SoftwareVersion::KEY, Service::ZoneGroupTopology);

        views.run(view_with_roam_version(ROAM_IP, "92.0-71170"));
        views.run(view_with_roam_version(ROAM_IP, "92.0-71170"));
        views.run(view_with_roam_version(ROAM_IP, "98.1-83231"));
        views.run(view_with_roam_version(OFFICE_IP, "92.0-71170"));

        let versions: Vec<String> = std::iter::from_fn(|| changes.try_recv())
            .filter_map(|event| match event.change {
                PropertyChange::SoftwareVersion(version) => Some(version.0),
                _ => None,
            })
            .collect();
        assert_eq!(versions, ["92.0-71170", "98.1-83231"]);
        assert_eq!(
            views.store.read().get::<SoftwareVersion>(&roam),
            Some(SoftwareVersion::new("98.1-83231"))
        );
    }

    /// A ZoneGroupTopology NOTIFY from `from_ip` that carries only
    /// `AvailableSoftwareUpdate`, as Sonos sends one when only it changes.
    fn update_only(from_ip: &str, update: &str) -> EnrichedEvent {
        let mut event = view(from_ip, "RINCON_ROAM:1", 99);
        if let EventData::ZoneGroupTopology(state) = &mut event.event_data {
            state.zone_groups.clear();
            state.available_software_update = Some(update.to_string());
        }
        event
    }

    /// The household's update, watched through the Office, reaches its
    /// watcher from whichever speaker's view carries it first, also in a
    /// NOTIFY with no groups. A view without the variable leaves it alone.
    #[test]
    fn test_software_update_reaches_its_watcher_from_any_view() {
        let views = TwoViews::new();
        let changes = ChangeIterator::new(&views.fanout);
        let office = SpeakerId::new("RINCON_OFFICE");
        views
            .registry
            .register_watch(&office, SoftwareUpdate::KEY, Service::ZoneGroupTopology);
        let offered = r#"<UpdateItem Type="Software" Version="98.1-83231"/>"#;

        views.run(update_only(ROAM_IP, offered));
        views.run(update_only(OFFICE_IP, offered));
        views.run(view(OFFICE_IP, "RINCON_ROAM:1", 99));
        views.run(update_only(OFFICE_IP, ""));

        let told: Vec<(SpeakerId, Option<String>)> = std::iter::from_fn(|| changes.try_recv())
            .filter_map(|event| match event.change {
                PropertyChange::SoftwareUpdate(update) => {
                    Some((event.speaker_id, update.available.map(|item| item.version)))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            told,
            [
                (office.clone(), Some("98.1-83231".to_string())),
                (office.clone(), None)
            ]
        );
        assert_eq!(
            views.store.read().get_resolved::<SoftwareUpdate>(&office),
            Some(SoftwareUpdate::none())
        );
    }

    /// `view` with the Roam's `ChannelMapSet` set to `map`.
    fn view_with_roam_channel_map(from_ip: &str, map: &str) -> EnrichedEvent {
        let mut event = view(from_ip, "RINCON_ROAM:1", 99);
        if let EventData::ZoneGroupTopology(state) = &mut event.event_data {
            state.zone_groups[0].members[0].channel_map_set = map.to_string();
        }
        event
    }

    /// Bonding reaches a bonded set watcher once. Another speaker's view still
    /// showing the speaker unbonded cannot roll it back.
    #[test]
    fn test_bonded_set_follows_bonding_in_the_speakers_own_view() {
        let views = TwoViews::new();
        let changes = ChangeIterator::new(&views.fanout);
        let roam = SpeakerId::new("RINCON_ROAM");
        views
            .registry
            .register_watch(&roam, BondedSet::KEY, Service::ZoneGroupTopology);
        let pair = "RINCON_ROAM:LF,LF;RINCON_OFFICE:RF,RF";

        views.run(view_with_roam_channel_map(ROAM_IP, ""));
        views.run(view_with_roam_channel_map(ROAM_IP, ""));
        views.run(view_with_roam_channel_map(ROAM_IP, pair));
        views.run(view_with_roam_channel_map(OFFICE_IP, ""));

        let kinds: Vec<BondKind> = std::iter::from_fn(|| changes.try_recv())
            .filter_map(|event| match event.change {
                PropertyChange::BondedSet(set) => Some(set.kind),
                _ => None,
            })
            .collect();
        assert_eq!(kinds, [BondKind::Standalone, BondKind::StereoPair]);
        assert_eq!(
            views.store.read().get::<BondedSet>(&roam),
            Some(BondedSet::from_channel_maps("", pair))
        );
    }

    /// The watch bookkeeping over `watched` and `ip_to_speaker`, with no
    /// subscription live.
    fn registry(
        watched: Arc<RwLock<WatchCounts>>,
        ip_to_speaker: Arc<RwLock<HashMap<IpAddr, SpeakerId>>>,
    ) -> StateWatchRegistry {
        StateWatchRegistry {
            watched,
            ip_to_speaker,
            ..Default::default()
        }
    }

    fn no_deliveries() -> RwLock<Deliveries> {
        RwLock::new(Deliveries::new())
    }

    #[test]
    fn test_apply_topology_changes_clears_old_groups() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());

        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");

        // Add speakers and an initial group
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.add_speaker(make_speaker_info("RINCON_222", "Kitchen", "192.168.1.102"));

            // Add initial group
            let old_group_id = GroupId::new("OLD_GROUP:1");
            s.add_group(GroupInfo::new(
                old_group_id.clone(),
                speaker1.clone(),
                vec![speaker1.clone()],
            ));
        }

        // Verify old group exists
        {
            let s = store.read();
            assert_eq!(s.groups.len(), 1);
            assert!(s.groups.contains_key(&GroupId::new("OLD_GROUP:1")));
        }

        // Apply new topology changes with different group
        let new_group_id = GroupId::new("NEW_GROUP:1");
        let changes = TopologyChanges {
            groups: vec![GroupInfo::new(
                new_group_id.clone(),
                speaker2.clone(),
                vec![speaker1.clone(), speaker2.clone()],
            )],
            memberships: vec![
                (
                    speaker1.clone(),
                    GroupMembership::new(new_group_id.clone(), false),
                ),
                (
                    speaker2.clone(),
                    GroupMembership::new(new_group_id.clone(), true),
                ),
            ],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters: vec![],
            invisible_members: vec![],
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        apply_topology_changes(
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            changes,
            test_stamp(),
        );

        // Verify old group is gone, new group exists
        let s = store.read();
        assert_eq!(s.groups.len(), 1);
        assert!(!s.groups.contains_key(&GroupId::new("OLD_GROUP:1")));
        assert!(s.groups.contains_key(&new_group_id));
    }

    #[test]
    fn test_apply_topology_changes_updates_speaker_to_group_mapping() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());

        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");

        // Add speakers
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.add_speaker(make_speaker_info("RINCON_222", "Kitchen", "192.168.1.102"));
        }

        let group_id = GroupId::new("RINCON_111:1");

        let changes = TopologyChanges {
            groups: vec![GroupInfo::new(
                group_id.clone(),
                speaker1.clone(),
                vec![speaker1.clone(), speaker2.clone()],
            )],
            memberships: vec![
                (
                    speaker1.clone(),
                    GroupMembership::new(group_id.clone(), true),
                ),
                (
                    speaker2.clone(),
                    GroupMembership::new(group_id.clone(), false),
                ),
            ],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters: vec![],
            invisible_members: vec![],
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        apply_topology_changes(
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            changes,
            test_stamp(),
        );

        // Verify speaker_to_group mapping is updated
        let s = store.read();
        assert_eq!(s.speaker_to_group.get(&speaker1), Some(&group_id));
        assert_eq!(s.speaker_to_group.get(&speaker2), Some(&group_id));
    }

    #[test]
    fn test_partial_topology_event_does_not_clear_groups() {
        // A ZoneGroupTopology NOTIFY that carries no ZoneGroupState (e.g. an
        // AlarmRunSequence update, or an empty <VanishedDevices></VanishedDevices>)
        // decodes to zero groups. It must not wipe cached group state.
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let speaker1 = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");

        // Seed one group plus a group-scoped property
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.add_group(GroupInfo::new(
                group_id.clone(),
                speaker1.clone(),
                vec![speaker1.clone()],
            ));
            s.set_group(&group_id, crate::property::GroupVolume(42), test_stamp());
        }

        // Watch GroupMembership so we can also assert nothing is emitted
        retain_direct_watch(&watched, &speaker1, GroupMembership::KEY);

        let partial = TopologyChanges {
            groups: vec![],
            memberships: vec![],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters: vec![],
            invisible_members: vec![],
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        apply_topology_changes(
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            partial,
            test_stamp(),
        );

        // The seeded group, its properties, and the speaker→group mapping survive
        let s = store.read();
        assert_eq!(s.groups.len(), 1);
        assert!(s.groups.contains_key(&group_id));
        assert_eq!(s.speaker_to_group.get(&speaker1), Some(&group_id));
        assert_eq!(
            s.get_group::<crate::property::GroupVolume>(&group_id),
            Some(crate::property::GroupVolume(42))
        );

        // And no spurious notification was emitted
        assert!(iter.try_recv().is_none());
    }

    /// Seed one group with a cached GroupVolume, then apply a full topology
    /// snapshot listing `next_members` under the same group ID.
    fn group_volume_after_snapshot(next_members: &[&str]) -> Option<crate::property::GroupVolume> {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());

        let speaker1 = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.add_speaker(make_speaker_info("RINCON_222", "Kitchen", "192.168.1.102"));
            s.add_group(GroupInfo::new(
                group_id.clone(),
                speaker1.clone(),
                vec![speaker1.clone()],
            ));
            s.set_group(&group_id, crate::property::GroupVolume(42), test_stamp());
        }

        let snapshot = TopologyChanges {
            groups: vec![GroupInfo::new(
                group_id.clone(),
                speaker1,
                next_members.iter().map(|id| SpeakerId::new(*id)).collect(),
            )],
            memberships: vec![],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters: vec![],
            invisible_members: vec![],
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };
        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        apply_topology_changes(
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            snapshot,
            test_stamp(),
        );

        let s = store.read();
        s.get_group::<crate::property::GroupVolume>(&group_id)
    }

    #[test]
    fn test_full_topology_snapshot_keeps_props_of_unchanged_groups() {
        // Sonos re-sends the whole topology for unrelated updates. A group that
        // comes back with the same ID and members keeps its cached volume.
        assert_eq!(
            group_volume_after_snapshot(&["RINCON_111"]),
            Some(crate::property::GroupVolume(42))
        );
    }

    #[test]
    fn test_full_topology_snapshot_drops_props_when_members_change() {
        // A speaker joined: the group volume is now a different average, so the
        // cached value must not be reused.
        assert_eq!(
            group_volume_after_snapshot(&["RINCON_111", "RINCON_222"]),
            None
        );
    }

    // ========================================================================
    // Observation-time stamping of events
    //
    // These drive `handle_event` rather than `apply_property_change`, because
    // the thing under test is precisely *where the stamp comes from* — and only
    // `handle_event` makes that choice. Calling `apply_property_change` with a
    // hand-made stamp would test the store's ordering, which is already covered,
    // and would pass regardless of the bug.
    // ========================================================================

    /// A RenderingControl volume NOTIFY observed at `observed_at`.
    fn volume_event(ip: IpAddr, volume: u8, observed_at: std::time::Instant) -> EnrichedEvent {
        use sonos_api::services::rendering_control::state::RenderingControlState;
        use sonos_events::{EventSource, RegistrationId};

        EnrichedEvent::observed_at(
            RegistrationId::new(1),
            ip,
            Service::RenderingControl,
            EventSource::UPnPNotification {
                subscription_id: "uuid:test".to_string(),
            },
            EventData::RenderingControl({
                let mut state = RenderingControlState::default();
                state.master_volume = Some(volume.to_string());
                state
            }),
            observed_at,
        )
    }

    /// The latest event's source is the subscription's delivery mode: a polled
    /// update marks it as polling, and the next NOTIFY clears that again. The
    /// polled event is for an unwatched property (Volume, while only Mute is
    /// watched), so it is recorded before the filtering that drops it.
    #[test]
    fn test_event_source_records_whether_a_subscription_is_polling() {
        let (store, watched, fanout, _iter, ip_to_speaker, speaker_id, ip) =
            one_speaker_worker_fixture();
        let subscriptions = registry(watched, ip_to_speaker);
        let deliveries = &subscriptions.deliveries;
        let pair = (ip, Service::RenderingControl);
        let run = |event: EnrichedEvent| {
            run_event_loop(
                std::iter::once(event),
                &store,
                &fanout,
                &OnceLock::new(),
                &subscriptions,
                &CoordinatorWatches::default(),
            );
        };
        // The subscription is live, for Mute only.
        subscriptions.register_watch(&speaker_id, Mute::KEY, Service::RenderingControl);

        let mut by_poll = volume_event(ip, 10, std::time::Instant::now());
        by_poll.event_source = EventSource::PollingDetection {
            poll_interval: std::time::Duration::from_secs(5),
        };
        run(by_poll);
        assert!(
            deliveries.read().get(&pair) == Some(&Delivery::Poll),
            "a polled update means polling"
        );

        run(volume_event(ip, 11, std::time::Instant::now()));
        assert!(
            deliveries.read().get(&pair) == Some(&Delivery::Notify),
            "a NOTIFY means events again"
        );
    }

    /// A store, watch set, channel and IP map wired up for one speaker.
    #[allow(clippy::type_complexity)]
    fn one_speaker_worker_fixture() -> (
        Arc<RwLock<StateStore>>,
        Arc<RwLock<WatchCounts>>,
        Arc<EventFanout>,
        ChangeIterator,
        Arc<RwLock<std::collections::HashMap<IpAddr, SpeakerId>>>,
        SpeakerId,
        IpAddr,
    ) {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));

        let speaker_id = SpeakerId::new("RINCON_111");
        // RFC 5737 TEST-NET-1: documentation-only, never routed.
        let speaker_ip: IpAddr = "192.0.2.11".parse().unwrap();

        store
            .write()
            .add_speaker(make_speaker_info("RINCON_111", "Living Room", "192.0.2.11"));

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::from([(
            speaker_ip,
            speaker_id.clone(),
        )])));

        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        (
            store,
            watched,
            fanout,
            iter,
            ip_to_speaker,
            speaker_id,
            speaker_ip,
        )
    }

    /// Advance the monotonic clock far enough that two `Instant`s taken either
    /// side of this call are unambiguously ordered.
    ///
    /// These tests deliberately use *real* instants in real program order rather
    /// than synthetic future ones. A future-dated stamp would make the buggy
    /// `WriteStamp::now()` look older than the fixture and the test would pass
    /// against the bug it exists to catch.
    fn tick() {
        thread::sleep(std::time::Duration::from_millis(20));
    }

    #[test]
    fn test_late_notify_does_not_clobber_fresher_local_action() {
        // The "volume snaps back" regression. A NOTIFY describing the *old*
        // volume 10 is observed on the wire first; the user then sets volume 40;
        // only afterwards does the NOTIFY reach the worker. Stamping the event at
        // apply time made it look newer than the local write, and the volume
        // visibly reverted to 10.
        let (store, watched, fanout, _iter, ip_to_speaker, speaker_id, speaker_ip) =
            one_speaker_worker_fixture();

        // 1. The NOTIFY is observed at the callback server.
        let event = volume_event(speaker_ip, 10, std::time::Instant::now());
        tick();

        // 2. The user's local action lands, strictly later.
        store.write().set(
            &speaker_id,
            Volume(40),
            WriteStamp::now(ChangeSource::LocalAction),
        );
        tick();

        // 3. Only now does the already-stale NOTIFY reach the worker.
        handle_event(
            &event,
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            &no_deliveries(),
        );

        assert_eq!(
            store.read().get::<Volume>(&speaker_id),
            Some(Volume(40)),
            "a NOTIFY observed before a local write must not overwrite it — \
             this is the volume-snaps-back symptom"
        );
    }

    #[test]
    fn test_current_fetch_not_rejected_by_older_notify() {
        // A NOTIFY is observed, then a `fetch()` request goes out — so the fetch
        // holds strictly newer truth — but the NOTIFY reaches the worker before
        // the fetch response lands. Stamping the event at apply time made it look
        // newer than the fetch, so the fetch was dropped as `Stale` and `get()`
        // disagreed with `fetch()` indefinitely.
        let (store, watched, fanout, _iter, ip_to_speaker, speaker_id, speaker_ip) =
            one_speaker_worker_fixture();

        // 1. The NOTIFY is observed at the callback server.
        let event = volume_event(speaker_ip, 10, std::time::Instant::now());
        tick();

        // 2. The fetch request goes out, observing the device strictly later.
        let fetch_observed = std::time::Instant::now();
        tick();

        // 3. The NOTIFY reaches the worker first and is applied.
        handle_event(
            &event,
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            &no_deliveries(),
        );
        assert_eq!(
            store.read().get::<Volume>(&speaker_id),
            Some(Volume(10)),
            "precondition: the event should have been applied"
        );

        // 4. Then the slower fetch response finally lands.
        let outcome = store.write().set(
            &speaker_id,
            Volume(40),
            WriteStamp::observed_at(ChangeSource::Fetch, fetch_observed),
        );

        assert_eq!(
            outcome,
            crate::state::WriteOutcome::Changed,
            "a fetch that observed the device after the event must be accepted, \
             not rejected as stale"
        );
        assert_eq!(store.read().get::<Volume>(&speaker_id), Some(Volume(40)));
    }

    #[test]
    fn test_genuinely_newer_event_still_wins() {
        // The inverse-failure guard: correcting the stamp must not start
        // discarding events that really are newer than the stored value. Here the
        // local write happens first and the NOTIFY is observed after it, so the
        // event must win — on the instant, not merely on the `Event` >
        // `LocalAction` tie-break.
        let (store, watched, fanout, iter, ip_to_speaker, speaker_id, speaker_ip) =
            one_speaker_worker_fixture();
        retain_direct_watch(&watched, &speaker_id, Volume::KEY);

        store.write().set(
            &speaker_id,
            Volume(40),
            WriteStamp::now(ChangeSource::LocalAction),
        );
        tick();

        let event_observed = std::time::Instant::now();
        handle_event(
            &volume_event(speaker_ip, 10, event_observed),
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            &no_deliveries(),
        );

        assert_eq!(
            store.read().get::<Volume>(&speaker_id),
            Some(Volume(10)),
            "an event observed after the stored write must still be applied"
        );

        // And it must still notify — a dropped notification is as bad as a
        // dropped write.
        let notified = iter.try_recv().expect("newer event must still notify");
        assert_eq!(notified.property_key(), Volume::KEY);
        assert_eq!(
            notified.timestamp, event_observed,
            "the emitted event must carry the observation instant, not the apply instant"
        );
    }

    #[test]
    fn test_worker_survives_decoder_panic() {
        use sonos_api::services::rendering_control::state::RenderingControlState;
        use sonos_events::{EnrichedEvent, EventSource, RegistrationId};

        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));

        let speaker_id = SpeakerId::new("RINCON_111");
        let speaker_ip: IpAddr = "192.168.1.101".parse().unwrap();

        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
        }
        retain_direct_watch(&watched, &speaker_id, Volume::KEY);

        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::from([(
            speaker_ip,
            speaker_id.clone(),
        )])));

        let make_event = |ip: IpAddr, volume: &str| {
            EnrichedEvent::observed_at(
                RegistrationId::new(1),
                ip,
                Service::RenderingControl,
                EventSource::UPnPNotification {
                    subscription_id: "uuid:test".to_string(),
                },
                EventData::RenderingControl({
                    let mut state = RenderingControlState::default();
                    state.master_volume = Some(volume.to_string());
                    state
                }),
                std::time::Instant::now(),
            )
        };

        // First event panics (see PANIC_TRIGGER_IP), second is valid.
        // A panic backtrace on stderr during this test is expected.
        let events = vec![
            make_event(PANIC_TRIGGER_IP, "10"),
            make_event(speaker_ip, "37"),
        ];

        run_event_loop(
            events.into_iter(),
            &store,
            &fanout,
            &OnceLock::new(),
            &registry(watched, ip_to_speaker),
            &CoordinatorWatches::default(),
        );

        // The valid event was still processed and its notification delivered
        let event = iter.try_recv().unwrap();
        assert_eq!(event.speaker_id, speaker_id);
        assert_eq!(event.property_key(), Volume::KEY);
        assert_eq!(store.read().get::<Volume>(&speaker_id), Some(Volume(37)));
    }

    #[test]
    fn test_apply_topology_changes_no_event_when_membership_unchanged() {
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let speaker1 = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");

        // Add speaker and set initial membership
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_111",
                "Living Room",
                "192.168.1.101",
            ));
            s.set(
                &speaker1,
                GroupMembership::new(group_id.clone(), true),
                test_stamp(),
            );
        }

        // Watch the property
        retain_direct_watch(&watched, &speaker1, GroupMembership::KEY);

        // Apply same topology (no change)
        let changes = TopologyChanges {
            groups: vec![GroupInfo::new(
                group_id.clone(),
                speaker1.clone(),
                vec![speaker1.clone()],
            )],
            memberships: vec![(
                speaker1.clone(),
                GroupMembership::new(group_id.clone(), true),
            )],
            boot_seqs: vec![],
            speaker_ips: vec![],
            home_theaters: vec![],
            invisible_members: vec![],
            batteries: vec![],
            room_names: vec![],
            software_versions: vec![],
            bonded_sets: vec![],
            group_names: vec![],
            software_update: None,
        };

        let ip_to_speaker = Arc::new(RwLock::new(std::collections::HashMap::new()));
        apply_topology_changes(
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
            changes,
            test_stamp(),
        );

        // No event should be emitted since membership didn't change
        assert!(iter.try_recv().is_none());
    }

    // ========================================================================
    // PerCoordinator Read-Time Resolution Tests
    // ========================================================================

    #[test]
    fn test_per_coordinator_notifies_members_without_data_copy() {
        use crate::property::PlaybackState;

        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let coordinator = SpeakerId::new("RINCON_COORD");
        let member = SpeakerId::new("RINCON_MEMBER");
        let group_id = GroupId::new("RINCON_COORD:1");

        // Add speakers and group
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_COORD",
                "Bedroom",
                "192.168.1.101",
            ));
            s.add_speaker(make_speaker_info(
                "RINCON_MEMBER",
                "Kitchen",
                "192.168.1.102",
            ));
            s.add_group(GroupInfo::new(
                group_id.clone(),
                coordinator.clone(),
                vec![coordinator.clone(), member.clone()],
            ));
        }

        // Watch PlaybackState on both speakers
        retain_direct_watch(&watched, &coordinator, PlaybackState::KEY);
        retain_direct_watch(&watched, &member, PlaybackState::KEY);

        // Simulate what event_worker does: apply changes to coordinator, then notify members
        let changes = vec![PropertyChange::PlaybackState(PlaybackState::Playing)];

        // Apply to coordinator only
        for change in &changes {
            apply_property_change(
                &store,
                &watched,
                &fanout,
                &coordinator,
                change,
                test_stamp(),
            );
        }

        // Notify group members (notification only, no data copy)
        let members = {
            let s = store.read();
            resolve_group_members(&s, &coordinator)
        };
        notify_group_members(&watched, &fanout, &members, &changes, test_stamp());

        // Both coordinator and member should have received ChangeEvents
        let event1 = iter.try_recv().unwrap();
        assert_eq!(event1.speaker_id, coordinator);
        assert_eq!(event1.property_key(), PlaybackState::KEY);

        let event2 = iter.try_recv().unwrap();
        assert_eq!(event2.speaker_id, member);
        assert_eq!(event2.property_key(), PlaybackState::KEY);

        // The member's event carries the coordinator's value, so a member-side
        // consumer needs no store lookup and no coordinator resolution to react.
        assert!(
            matches!(
                event2.change,
                PropertyChange::PlaybackState(PlaybackState::Playing)
            ),
            "member notification must carry the coordinator's value, got {:?}",
            event2.change
        );

        // No more events
        assert!(iter.try_recv().is_none());

        // Coordinator has the value in its own props
        let s = store.read();
        let coord_state: Option<PlaybackState> = s.get(&coordinator);
        assert_eq!(coord_state, Some(PlaybackState::Playing));

        // Member does NOT have the value in its own props (no data copy)
        let member_state: Option<PlaybackState> = s.get(&member);
        assert_eq!(member_state, None);

        // But get_resolved on member returns the coordinator's value
        let resolved_state: Option<PlaybackState> = s.get_resolved(&member);
        assert_eq!(resolved_state, Some(PlaybackState::Playing));
    }

    #[test]
    fn test_per_coordinator_no_notification_for_standalone() {
        use crate::property::PlaybackState;

        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let speaker = SpeakerId::new("RINCON_STANDALONE");
        let group_id = GroupId::new("RINCON_STANDALONE:1");

        // Add standalone speaker (single-member group)
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_STANDALONE",
                "Bedroom",
                "192.168.1.101",
            ));
            s.add_group(GroupInfo::new(
                group_id.clone(),
                speaker.clone(),
                vec![speaker.clone()],
            ));
        }

        // Watch PlaybackState
        retain_direct_watch(&watched, &speaker, PlaybackState::KEY);

        // Apply change to the standalone speaker
        let changes = vec![PropertyChange::PlaybackState(PlaybackState::Playing)];
        for change in &changes {
            apply_property_change(&store, &watched, &fanout, &speaker, change, test_stamp());
        }

        // resolve_group_members should return empty for standalone
        let members = {
            let s = store.read();
            resolve_group_members(&s, &speaker)
        };
        assert!(members.is_empty());

        // Only one event (from the coordinator itself), no extra fan-out
        let event = iter.try_recv().unwrap();
        assert_eq!(event.speaker_id, speaker);
        assert!(iter.try_recv().is_none());
    }

    #[test]
    fn test_per_speaker_service_not_notified() {
        // RenderingControl is PerSpeaker — changes on the coordinator should NOT
        // notify group members even when a group exists.
        let store = Arc::new(RwLock::new(StateStore::new()));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let coordinator = SpeakerId::new("RINCON_COORD");
        let member = SpeakerId::new("RINCON_MEMBER");
        let group_id = GroupId::new("RINCON_COORD:1");

        // Add speakers and group
        {
            let mut s = store.write();
            s.add_speaker(make_speaker_info(
                "RINCON_COORD",
                "Bedroom",
                "192.168.1.101",
            ));
            s.add_speaker(make_speaker_info(
                "RINCON_MEMBER",
                "Kitchen",
                "192.168.1.102",
            ));
            s.add_group(GroupInfo::new(
                group_id.clone(),
                coordinator.clone(),
                vec![coordinator.clone(), member.clone()],
            ));
        }

        // Watch Volume on both speakers
        retain_direct_watch(&watched, &coordinator, Volume::KEY);
        retain_direct_watch(&watched, &member, Volume::KEY);

        // Apply Volume change only to coordinator (PerSpeaker service — no notification)
        apply_property_change(
            &store,
            &watched,
            &fanout,
            &coordinator,
            &PropertyChange::Volume(Volume(80)),
            test_stamp(),
        );

        // RenderingControl is PerSpeaker, so we do NOT notify members.
        // Only the coordinator gets the event.
        let event = iter.try_recv().unwrap();
        assert_eq!(event.speaker_id, coordinator);
        assert_eq!(event.property_key(), Volume::KEY);

        // No event for the member
        assert!(iter.try_recv().is_none());

        // Verify member does NOT have the volume value
        let s = store.read();
        let coord_vol: Option<Volume> = s.get(&coordinator);
        let member_vol: Option<Volume> = s.get(&member);
        assert_eq!(coord_vol, Some(Volume(80)));
        assert_eq!(member_vol, None);
    }

    #[test]
    fn test_resolve_group_members_empty_for_non_coordinator() {
        // resolve_group_members should return empty when called with
        // a non-coordinator speaker.
        let mut store = StateStore::new();

        let coordinator = SpeakerId::new("RINCON_COORD");
        let member = SpeakerId::new("RINCON_MEMBER");
        let group_id = GroupId::new("RINCON_COORD:1");

        store.add_speaker(make_speaker_info(
            "RINCON_COORD",
            "Bedroom",
            "192.168.1.101",
        ));
        store.add_speaker(make_speaker_info(
            "RINCON_MEMBER",
            "Kitchen",
            "192.168.1.102",
        ));
        store.add_group(GroupInfo::new(
            group_id,
            coordinator,
            vec![SpeakerId::new("RINCON_COORD"), member.clone()],
        ));

        // Non-coordinator should never resolve group members
        let members = resolve_group_members(&store, &member);
        assert!(members.is_empty());
    }

    #[test]
    fn test_notify_group_members_only_notifies_watched() {
        use crate::property::PlaybackState;

        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        let fanout = Arc::new(EventFanout::new());
        let iter = ChangeIterator::new(&fanout);

        let member_watched = SpeakerId::new("RINCON_WATCHED");
        let member_unwatched = SpeakerId::new("RINCON_UNWATCHED");

        // Only watch PlaybackState on one member
        retain_direct_watch(&watched, &member_watched, PlaybackState::KEY);
        // member_unwatched is NOT in the watched set

        let changes = vec![PropertyChange::PlaybackState(PlaybackState::Playing)];
        let members = vec![member_watched.clone(), member_unwatched.clone()];

        notify_group_members(&watched, &fanout, &members, &changes, test_stamp());

        // Only the watched member should get a notification
        let event = iter.try_recv().unwrap();
        assert_eq!(event.speaker_id, member_watched);
        assert_eq!(event.property_key(), PlaybackState::KEY);

        // No event for the unwatched member
        assert!(iter.try_recv().is_none());
    }

    /// AVTransport data carrying `generation` as its `SleepTimerGeneration`.
    fn sleep_timer_data(generation: Option<u32>) -> EventData {
        let mut state = sonos_api::services::av_transport::state::AVTransportState::default();
        state.sleep_timer_generation = generation;
        EventData::AVTransport(state)
    }

    /// Event data carrying no counter, for rows that do not read one.
    fn no_data() -> EventData {
        sleep_timer_data(None)
    }

    /// A two-speaker group with nothing watched, for `refresh_targets`.
    fn refresh_fixture() -> (StateStore, Arc<RwLock<WatchCounts>>, SpeakerId, SpeakerId) {
        let coordinator = SpeakerId::new("RINCON_COORD");
        let member = SpeakerId::new("RINCON_MEMBER");
        let mut store = StateStore::new();
        store.add_speaker(make_speaker_info("RINCON_COORD", "Bedroom", "192.0.2.21"));
        store.add_speaker(make_speaker_info("RINCON_MEMBER", "Kitchen", "192.0.2.22"));
        store.add_group(GroupInfo::new(
            GroupId::new("RINCON_COORD:1"),
            coordinator.clone(),
            vec![coordinator.clone(), member.clone()],
        ));
        let watched = Arc::new(RwLock::new(WatchCounts::new()));
        (store, watched, coordinator, member)
    }

    #[test]
    fn test_position_refreshed_when_track_or_state_changes_while_watched() {
        use crate::property::{CurrentTrack, PlaybackState};

        let (mut store, watched, coordinator, _) = refresh_fixture();
        retain_direct_watch(&watched, &coordinator, Position::KEY);

        for change in [
            PropertyChange::CurrentTrack(CurrentTrack::new()),
            PropertyChange::PlaybackState(PlaybackState::Paused),
        ] {
            assert_eq!(
                refresh_targets(
                    REFRESH_TRIGGERS,
                    &mut store,
                    &watched.read(),
                    &coordinator,
                    Service::AVTransport,
                    &no_data(),
                    &[change]
                ),
                vec![(coordinator.clone(), Position::KEY)]
            );
        }
    }

    #[test]
    fn test_position_refreshed_for_coordinator_when_a_member_watches() {
        use crate::property::PlaybackState;

        let (mut store, watched, coordinator, member) = refresh_fixture();
        retain_direct_watch(&watched, &member, Position::KEY);

        let changes = [PropertyChange::PlaybackState(PlaybackState::Playing)];
        assert_eq!(
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &coordinator,
                Service::AVTransport,
                &no_data(),
                &changes
            ),
            vec![(coordinator, Position::KEY)]
        );
    }

    #[test]
    fn test_position_not_refreshed_when_unwatched_or_unaffected() {
        use crate::property::{PlaybackState, Volume};

        let (mut store, watched, coordinator, _) = refresh_fixture();
        let state_change = [PropertyChange::PlaybackState(PlaybackState::Playing)];
        assert_eq!(
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &coordinator,
                Service::AVTransport,
                &no_data(),
                &state_change
            ),
            vec![],
            "nobody watches the position"
        );

        retain_direct_watch(&watched, &coordinator, Position::KEY);
        let volume_change = [PropertyChange::Volume(Volume::new(30))];
        assert_eq!(
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &coordinator,
                Service::AVTransport,
                &no_data(),
                &volume_change
            ),
            vec![],
            "a volume change does not move the position"
        );
    }

    /// A status-light or button-lock change sends a DeviceProperties NOTIFY in
    /// which nothing changed: the event alone fetches each watched one.
    #[test]
    fn test_light_and_lock_refreshed_on_any_device_properties_event() {
        let (mut store, watched, coordinator, _) = refresh_fixture();
        retain_direct_watch(&watched, &coordinator, StatusLight::KEY);
        retain_direct_watch(&watched, &coordinator, ButtonLock::KEY);
        let mut targets = |service| {
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &coordinator,
                service,
                &no_data(),
                &[],
            )
        };

        assert_eq!(
            targets(Service::DeviceProperties),
            vec![
                (coordinator.clone(), StatusLight::KEY),
                (coordinator.clone(), ButtonLock::KEY)
            ]
        );
        assert_eq!(
            targets(Service::RenderingControl),
            vec![],
            "another service"
        );
    }

    #[test]
    fn test_per_speaker_value_not_refreshed_for_a_member_watch() {
        let (mut store, watched, coordinator, member) = refresh_fixture();
        retain_direct_watch(&watched, &member, StatusLight::KEY);

        assert_eq!(
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &coordinator,
                Service::DeviceProperties,
                &no_data(),
                &[],
            ),
            vec![],
            "the member's status light is its own, not the coordinator's"
        );
    }

    // ========================================================================
    // Diagnostics: raw NOTIFY variables
    // ========================================================================

    /// A RenderingControl NOTIFY with its body, as the speaker sent it.
    fn rc_notify(ip: IpAddr, volume: u8, bass: i8) -> EnrichedEvent {
        let mut event = volume_event(ip, volume, std::time::Instant::now());
        event.notify_body = Some(format!(
            r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event&gt;&lt;InstanceID val=&quot;0&quot;&gt;&lt;Volume channel=&quot;Master&quot; val=&quot;{volume}&quot;/&gt;&lt;Bass val=&quot;{bass}&quot;/&gt;&lt;/InstanceID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#
        ));
        event
    }

    /// Every diagnostic line emitted so far.
    fn diagnostic_lines(iter: &ChangeIterator) -> Vec<String> {
        iter.try_iter()
            .filter_map(|event| match event.change {
                PropertyChange::Diagnostic(raw) => Some(raw.to_string()),
                _ => None,
            })
            .collect()
    }

    fn run_events(
        events: Vec<EnrichedEvent>,
        store: &Arc<RwLock<StateStore>>,
        watched: &Arc<RwLock<WatchCounts>>,
        fanout: &EventFanout,
        ip_to_speaker: &Arc<RwLock<std::collections::HashMap<IpAddr, SpeakerId>>>,
    ) {
        run_event_loop(
            events.into_iter(),
            store,
            fanout,
            &OnceLock::new(),
            &registry(Arc::clone(watched), Arc::clone(ip_to_speaker)),
            &CoordinatorWatches::default(),
        );
    }

    #[test]
    fn diagnostics_are_silent_unless_watched() {
        let (store, watched, fanout, iter, ip_to_speaker, _, ip) = one_speaker_worker_fixture();
        run_events(
            vec![rc_notify(ip, 25, 0)],
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
        );
        assert_eq!(diagnostic_lines(&iter), Vec::<String>::new());
    }

    #[test]
    fn diagnostics_report_each_variable_until_it_stops_changing() {
        let (store, watched, fanout, iter, ip_to_speaker, id, ip) = one_speaker_worker_fixture();
        retain_direct_watch(&watched, &id, RawVariable::KEY);
        let events = vec![
            rc_notify(ip, 25, 0),
            rc_notify(ip, 25, 0),
            rc_notify(ip, 30, 0),
        ];
        run_events(events, &store, &watched, &fanout, &ip_to_speaker);
        assert_eq!(
            diagnostic_lines(&iter),
            [
                "RenderingControl.Volume[Master] 25",
                "RenderingControl.Bass 0",
                "RenderingControl.Volume[Master] 30",
            ]
        );
    }

    /// A quiet speaker may send nothing between one watch ending and the next
    /// starting; the new watch must still report its values afresh.
    #[test]
    fn a_rewatch_with_no_event_in_between_reports_values_afresh() {
        let (_, watched, fanout, iter, ip_to_speaker, id, ip) = one_speaker_worker_fixture();
        let mut last_raw = LastRaw::default();
        let mut emit =
            |event| emit_diagnostics(&event, &mut last_raw, &watched, &fanout, &ip_to_speaker);

        retain_direct_watch(&watched, &id, RawVariable::KEY);
        emit(rc_notify(ip, 25, 0));
        assert_eq!(diagnostic_lines(&iter).len(), 2);

        watched.write().clear();
        retain_direct_watch(&watched, &id, RawVariable::KEY);
        emit(rc_notify(ip, 25, 0));
        assert_eq!(diagnostic_lines(&iter).len(), 2);
    }

    /// A DeviceProperties NOTIFY with its body: the speaker's room name and the
    /// household's settings counters.
    fn dp_notify(ip: IpAddr, zone_name: &str, counters: &str) -> EnrichedEvent {
        use sonos_api::services::device_properties::state::DevicePropertiesState;

        let mut event = volume_event(ip, 0, std::time::Instant::now());
        event.service = Service::DeviceProperties;
        event.event_data = EventData::DeviceProperties(DevicePropertiesState::default());
        event.notify_body = Some(format!(
            r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><ZoneName>{zone_name}</ZoneName></e:property><e:property><SettingsReplicationState>{counters}</SettingsReplicationState></e:property></e:propertyset>"#
        ));
        event
    }

    #[test]
    fn diagnostics_skip_a_settings_replication_bump() {
        let (store, watched, fanout, iter, ip_to_speaker, id, ip) = one_speaker_worker_fixture();
        retain_direct_watch(&watched, &id, RawVariable::KEY);
        let events = vec![
            dp_notify(ip, "Den", "R_A,4"),
            dp_notify(ip, "Den", "R_A,5"),
            dp_notify(ip, "Study", "R_A,6"),
        ];
        run_events(events, &store, &watched, &fanout, &ip_to_speaker);
        assert_eq!(
            diagnostic_lines(&iter),
            [
                "DeviceProperties.ZoneName Den",
                "DeviceProperties.SettingsReplicationState R_A,4",
                "DeviceProperties.ZoneName Study",
                "DeviceProperties.SettingsReplicationState R_A,6",
            ]
        );
    }

    /// Every DeviceProperties NOTIFY repeats `MicEnabled`; only a new value is
    /// a change. A speaker without a microphone leaves it out, which is not
    /// `false`.
    #[test]
    fn mic_enabled_emits_each_new_value_from_device_properties_events() {
        use sonos_api::services::device_properties::state::DevicePropertiesState;

        let (store, watched, fanout, iter, ip_to_speaker, id, ip) = one_speaker_worker_fixture();
        retain_direct_watch(&watched, &id, MicEnabled::KEY);
        let notify = |mic_enabled| {
            let mut event = dp_notify(ip, "Den", "R_A,4");
            let mut state = DevicePropertiesState::default();
            state.mic_enabled = mic_enabled;
            event.event_data = EventData::DeviceProperties(state);
            event
        };
        let events = vec![notify(Some(false)), notify(Some(false)), notify(Some(true))];
        run_events(events, &store, &watched, &fanout, &ip_to_speaker);

        let emitted: Vec<_> = iter
            .try_iter()
            .filter_map(|event| match event.change {
                PropertyChange::MicEnabled(mic) => Some(mic.is_enabled()),
                _ => None,
            })
            .collect();
        assert_eq!(emitted, [false, true]);

        let (store, watched, fanout, _iter, ip_to_speaker, id, _) = one_speaker_worker_fixture();
        retain_direct_watch(&watched, &id, MicEnabled::KEY);
        run_events(
            vec![notify(None)],
            &store,
            &watched,
            &fanout,
            &ip_to_speaker,
        );
        assert_eq!(store.read().get::<MicEnabled>(&id), None, "no microphone");
    }

    /// Every HTControl NOTIFY carries both variables; each watched one emits
    /// only when its own value changes.
    #[test]
    fn ht_control_events_emit_each_new_value() {
        use crate::property::{IrRepeater, OpticalConnected};
        use sonos_api::services::ht_control::state::HTControlState;

        let (store, watched, fanout, iter, ip_to_speaker, id, ip) = one_speaker_worker_fixture();
        retain_direct_watch(&watched, &id, OpticalConnected::KEY);
        retain_direct_watch(&watched, &id, IrRepeater::KEY);
        let notify = |optical, ir: &str| {
            let mut event = volume_event(ip, 0, std::time::Instant::now());
            event.service = Service::HTControl;
            let mut state = HTControlState::default();
            state.toslink_connected = Some(optical);
            state.ir_repeater_state = Some(ir.to_string());
            event.event_data = EventData::HTControl(state);
            event
        };
        let events = vec![notify(false, "On"), notify(true, "On"), notify(true, "Off")];
        run_events(events, &store, &watched, &fanout, &ip_to_speaker);

        let emitted: Vec<_> = iter
            .try_iter()
            .filter_map(|event| match event.change {
                PropertyChange::OpticalConnected(v) => Some(format!("optical {}", v.0)),
                PropertyChange::IrRepeater(v) => Some(format!("ir {}", v.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            emitted,
            ["optical false", "ir On", "optical true", "ir Off"]
        );
    }

    /// A level change arrives without `LineInConnected`; the cable's value
    /// stays and only the level emits.
    #[test]
    fn audio_in_events_emit_each_new_value() {
        use crate::property::{LineInConnected, LineInLevel};
        use sonos_api::services::audio_in::state::AudioInState;

        let (store, watched, fanout, iter, ip_to_speaker, id, ip) = one_speaker_worker_fixture();
        retain_direct_watch(&watched, &id, LineInConnected::KEY);
        retain_direct_watch(&watched, &id, LineInLevel::KEY);
        let notify = |connected: Option<bool>, left, right| {
            let mut event = volume_event(ip, 0, std::time::Instant::now());
            event.service = Service::AudioIn;
            let mut state = AudioInState::default();
            state.line_in_connected = connected;
            state.left_line_in_level = Some(left);
            state.right_line_in_level = Some(right);
            event.event_data = EventData::AudioIn(state);
            event
        };
        let events = vec![notify(Some(false), 1, 1), notify(None, 2, 3)];
        run_events(events, &store, &watched, &fanout, &ip_to_speaker);

        let emitted: Vec<_> = iter
            .try_iter()
            .filter_map(|event| match event.change {
                PropertyChange::LineInConnected(v) => Some(format!("connected {}", v.0)),
                PropertyChange::LineInLevel(v) => Some(format!("level {}/{}", v.left, v.right)),
                _ => None,
            })
            .collect();
        assert_eq!(emitted, ["connected false", "level 1/1", "level 2/3"]);
        assert_eq!(
            store.read().get::<LineInConnected>(&id),
            Some(LineInConnected(false))
        );
    }

    #[test]
    fn test_sleep_timer_fetched_once_per_new_timer_generation() {
        let (mut store, watched, coordinator, member) = refresh_fixture();
        // The coordinator owns the timer, so a member's watch fetches its copy.
        retain_direct_watch(&watched, &member, SleepTimer::KEY);
        let mut targets = |generation| {
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &coordinator,
                Service::AVTransport,
                &sleep_timer_data(generation),
                &[],
            )
        };
        let fetch = vec![(coordinator.clone(), SleepTimer::KEY)];

        assert_eq!(targets(Some(3)), fetch, "the first generation seen");
        assert_eq!(targets(Some(3)), vec![], "a repeat of the same generation");
        assert_eq!(targets(None), vec![], "an event without the counter");
        assert_eq!(targets(Some(4)), fetch, "the timer was changed");
        assert_eq!(targets(Some(0)), vec![], "no timer: decoded, not fetched");
        assert_eq!(targets(Some(4)), fetch, "set again after a cancel");
    }

    /// An AlarmClock event carrying `version` as its `AlarmListVersion`.
    fn alarm_clock_data(version: Option<&str>) -> EventData {
        use sonos_api::services::alarm_clock::state::AlarmClockState;

        let mut state = AlarmClockState::default();
        state.alarm_list_version = version.map(str::to_string);
        EventData::AlarmClock(state)
    }

    #[test]
    fn test_alarms_fetched_when_the_alarm_list_version_moves() {
        let (mut store, watched, speaker, _) = refresh_fixture();
        retain_direct_watch(&watched, &speaker, Alarms::KEY);
        let mut targets = |version| {
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &speaker,
                Service::AlarmClock,
                &alarm_clock_data(version),
                &[],
            )
        };
        let fetch = vec![(speaker.clone(), Alarms::KEY)];

        assert_eq!(
            targets(Some("RINCON_A01400:3")),
            fetch,
            "the first version seen"
        );
        assert_eq!(targets(Some("RINCON_A01400:3")), vec![], "a repeat");
        assert_eq!(targets(None), vec![], "an event without the version");
        assert_eq!(
            targets(Some("RINCON_B01400:4")),
            fetch,
            "an edit from another speaker"
        );
        assert_eq!(
            targets(Some("RINCON_B01400:")),
            vec![],
            "no counter to read"
        );
    }

    /// A ContentDirectory event carrying `version` as its `FavoritesUpdateID`.
    fn content_directory_data(version: Option<&str>) -> EventData {
        use sonos_api::services::content_directory::state::ContentDirectoryState;

        let mut state = ContentDirectoryState::default();
        state.favorites_update_id = version.map(str::to_string);
        EventData::ContentDirectory(state)
    }

    #[test]
    fn test_favorites_fetched_when_the_favorites_version_moves() {
        let (mut store, watched, speaker, _) = refresh_fixture();
        retain_direct_watch(&watched, &speaker, Favorites::KEY);
        let mut targets = |version| {
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &speaker,
                Service::ContentDirectory,
                &content_directory_data(version),
                &[],
            )
        };
        let fetch = vec![(speaker.clone(), Favorites::KEY)];

        assert_eq!(
            targets(Some("RINCON_000E583FEE3401400,4")),
            fetch,
            "the first version seen"
        );
        assert_eq!(
            targets(Some("RINCON_000E583FEE3401400,4")),
            vec![],
            "a repeat"
        );
        assert_eq!(targets(None), vec![], "an event without the version");
        assert_eq!(
            targets(Some("RINCON_5CAAFDAE58BD01400,5")),
            fetch,
            "an edit from another speaker"
        );
        assert_eq!(
            targets(Some("RINCON_FFFFFFFFFFFF99999,0")),
            vec![],
            "never edited"
        );
    }

    /// A ContentDirectory poll: no `FavoritesUpdateID`, the `FV:2` container's
    /// version in `ContainerUpdateIDs`.
    fn content_directory_poll(fv_version: u32) -> EventData {
        use sonos_api::services::content_directory::state::ContentDirectoryState;

        let mut state = ContentDirectoryState::default();
        state.system_update_id = Some(37);
        state.container_update_ids = Some(format!("FV:2,{fv_version}"));
        EventData::ContentDirectory(state)
    }

    #[test]
    fn test_favorites_fetched_under_polling_when_the_container_version_moves() {
        let (mut store, watched, speaker, _) = refresh_fixture();
        retain_direct_watch(&watched, &speaker, Favorites::KEY);
        let mut targets = |data: EventData| {
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &speaker,
                Service::ContentDirectory,
                &data,
                &[],
            )
        };
        let fetch = vec![(speaker.clone(), Favorites::KEY)];

        assert_eq!(targets(content_directory_poll(3)), fetch, "the first poll");
        assert_eq!(
            targets(content_directory_poll(3)),
            vec![],
            "nothing changed"
        );
        assert_eq!(
            targets(content_directory_poll(4)),
            fetch,
            "a favorite edited"
        );
    }

    /// A ContentDirectory NOTIFY with these household versions.
    fn household_versions(favorites: &str, saved_queues: &str) -> EventData {
        let mut state = ContentDirectoryState::default();
        state.favorites_update_id = Some(favorites.to_string());
        state.saved_queues_update_id = Some(saved_queues.to_string());
        EventData::ContentDirectory(state)
    }

    #[test]
    fn test_playlists_fetched_when_the_saved_queues_version_moves() {
        let (mut store, watched, speaker, _) = refresh_fixture();
        retain_direct_watch(&watched, &speaker, Playlists::KEY);
        let mut targets = |data: EventData| {
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &speaker,
                Service::ContentDirectory,
                &data,
                &[],
            )
        };
        let fetch = vec![(speaker.clone(), Playlists::KEY)];

        assert_eq!(
            targets(household_versions("RINCON_A,6", "RINCON_A,5")),
            fetch,
            "the first version seen"
        );
        assert_eq!(
            targets(household_versions("RINCON_A,7", "RINCON_A,5")),
            vec![],
            "only a favorite edited"
        );
        assert_eq!(
            targets(household_versions("RINCON_A,7", "RINCON_B,6")),
            fetch,
            "a playlist saved on another speaker"
        );
    }

    #[test]
    fn test_playlists_fetched_under_polling_when_the_sq_version_moves() {
        let (mut store, watched, speaker, _) = refresh_fixture();
        retain_direct_watch(&watched, &speaker, Playlists::KEY);
        let mut targets = |ids: &str| {
            let mut state = ContentDirectoryState::default();
            state.container_update_ids = Some(ids.to_string());
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &speaker,
                Service::ContentDirectory,
                &EventData::ContentDirectory(state),
                &[],
            )
        };
        let fetch = vec![(speaker.clone(), Playlists::KEY)];

        assert_eq!(targets("FV:2,3,SQ:,2"), fetch, "the first poll");
        assert_eq!(targets("FV:2,4,SQ:,2"), vec![], "only a favorite edited");
        assert_eq!(targets("FV:2,4,SQ:,3"), fetch, "a playlist edited");
    }

    /// A Queue event carrying `update_id` as the version of `Q:0`.
    fn queue_data(update_id: Option<u32>) -> EventData {
        use sonos_api::services::queue::state::QueueState;

        let mut state = QueueState::default();
        state.update_id = update_id;
        EventData::Queue(state)
    }

    #[test]
    fn test_queue_fetched_from_the_coordinator_when_its_version_moves() {
        let (mut store, watched, coordinator, member) = refresh_fixture();
        retain_direct_watch(&watched, &member, Queue::KEY);
        let mut targets = |update_id| {
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                &watched.read(),
                &coordinator,
                Service::Queue,
                &queue_data(update_id),
                &[],
            )
        };
        let fetch = vec![(coordinator.clone(), Queue::KEY)];

        assert_eq!(targets(Some(4)), fetch, "the first version seen");
        assert_eq!(targets(Some(4)), vec![], "a repeat");
        assert_eq!(targets(None), vec![], "an event about the other queue");
        assert_eq!(targets(Some(5)), fetch, "a track added");
    }

    #[test]
    fn test_sleep_timer_generation_recorded_while_unwatched() {
        let (mut store, watched, coordinator, _) = refresh_fixture();
        let mut targets = |watched: &WatchCounts| {
            refresh_targets(
                REFRESH_TRIGGERS,
                &mut store,
                watched,
                &coordinator,
                Service::AVTransport,
                &sleep_timer_data(Some(7)),
                &[],
            )
        };

        assert_eq!(targets(&watched.read()), vec![], "nobody watches the timer");
        retain_direct_watch(&watched, &coordinator, SleepTimer::KEY);
        assert_eq!(
            targets(&watched.read()),
            vec![],
            "a later repeat is still a repeat; the new watch fetched its own value"
        );
    }

    // ========================================================================
    // A speaker joining a group and leaving it again
    // ========================================================================

    use sonos_api::services::av_transport::state::AVTransportState;
    use sonos_api::services::rendering_control::state::RenderingControlState;

    const BASEMENT_IP: &str = "192.0.2.89";

    /// The Roam and the Basement, standalone, with nothing watched.
    struct Regrouping {
        store: Arc<RwLock<StateStore>>,
        watched: Arc<RwLock<WatchCounts>>,
        fanout: EventFanout,
        ip_to_speaker: Arc<RwLock<HashMap<IpAddr, SpeakerId>>>,
        roam: SpeakerId,
        basement: SpeakerId,
    }

    impl Regrouping {
        fn new() -> Self {
            let store = Arc::new(RwLock::new(StateStore::new()));
            let mut ips = HashMap::new();
            for (id, ip) in [("RINCON_ROAM", ROAM_IP), ("RINCON_BASEMENT", BASEMENT_IP)] {
                store.write().add_speaker(make_speaker_info(id, id, ip));
                ips.insert(ip.parse().unwrap(), SpeakerId::new(id));
            }
            let regrouping = Self {
                store,
                watched: Arc::new(RwLock::new(WatchCounts::new())),
                fanout: EventFanout::new(),
                ip_to_speaker: Arc::new(RwLock::new(ips)),
                roam: SpeakerId::new("RINCON_ROAM"),
                basement: SpeakerId::new("RINCON_BASEMENT"),
            };
            regrouping.run(topology(false));
            regrouping
        }

        fn run(&self, event: EnrichedEvent) -> Vec<(SpeakerId, &'static str)> {
            handle_event(
                &event,
                &self.store,
                &self.watched,
                &self.fanout,
                &self.ip_to_speaker,
                &no_deliveries(),
            )
        }

        fn basement_playback_state(&self) -> Option<PlaybackState> {
            self.store
                .read()
                .get_resolved::<PlaybackState>(&self.basement)
        }
    }

    /// A NOTIFY from `ip`, observed now.
    fn notify(ip: &str, service: Service, data: EventData) -> EnrichedEvent {
        use sonos_events::{EventSource, RegistrationId};

        EnrichedEvent::observed_at(
            RegistrationId::new(1),
            ip.parse().unwrap(),
            service,
            EventSource::UPnPNotification {
                subscription_id: "uuid:test".to_string(),
            },
            data,
            std::time::Instant::now(),
        )
    }

    /// A topology NOTIFY: the Basement in the Roam's group, or on its own.
    fn topology(basement_joined: bool) -> EnrichedEvent {
        topology_with_basement_at(basement_joined, BASEMENT_IP)
    }

    /// [`topology`], with the Basement at `basement_ip`.
    fn topology_with_basement_at(basement_joined: bool, basement_ip: &str) -> EnrichedEvent {
        use sonos_api::services::zone_group_topology::events::{
            ZoneGroupInfo, ZoneGroupMemberInfo,
        };
        use sonos_api::services::zone_group_topology::state::ZoneGroupTopologyState;

        let member = |uuid: &str, ip: &str| {
            let location = format!("http://{ip}:1400/xml/device_description.xml");
            ZoneGroupMemberInfo::new(uuid, &location, uuid)
        };
        let roam = member("RINCON_ROAM", ROAM_IP);
        let basement = member("RINCON_BASEMENT", basement_ip);
        let groups = if basement_joined {
            vec![ZoneGroupInfo::new(
                "RINCON_ROAM",
                "RINCON_ROAM:1",
                vec![roam, basement],
            )]
        } else {
            vec![
                ZoneGroupInfo::new("RINCON_ROAM", "RINCON_ROAM:1", vec![roam]),
                ZoneGroupInfo::new("RINCON_BASEMENT", "RINCON_BASEMENT:2", vec![basement]),
            ]
        };
        notify(
            ROAM_IP,
            Service::ZoneGroupTopology,
            EventData::ZoneGroupTopology(ZoneGroupTopologyState::new(groups)),
        )
    }

    /// The Basement's own AVTransport NOTIFY.
    fn basement_avt(edit: impl FnOnce(&mut AVTransportState)) -> EnrichedEvent {
        let mut state = AVTransportState::default();
        edit(&mut state);
        notify(
            BASEMENT_IP,
            Service::AVTransport,
            EventData::AVTransport(state),
        )
    }

    fn transport_state(state: &'static str) -> EnrichedEvent {
        basement_avt(|avt| avt.transport_state = Some(state.to_string()))
    }

    /// Live (Basement and Roam, 2026-12-09): a speaker's own AVTransport
    /// NOTIFY arrives about 0.2 s before the topology NOTIFY, both when it
    /// joins and when it leaves. So its join NOTIFY lands in its own copy, and
    /// its leave NOTIFY reaches the gate while it is still a member.
    #[test]
    fn test_a_speaker_leaving_a_group_reads_the_state_it_sent_on_leaving() {
        let group = Regrouping::new();
        group.run(transport_state("PAUSED_PLAYBACK"));
        group.run(topology(true));

        group.run(transport_state("STOPPED"));
        assert_eq!(
            group.basement_playback_state(),
            None,
            "a member reads the Roam's state, which nobody sent"
        );
        group.run(topology(false));

        assert_eq!(
            group.basement_playback_state(),
            Some(PlaybackState::Stopped)
        );
    }

    /// With no NOTIFY of its own on leaving, a speaker that left a group has
    /// no value rather than the one it had when it joined.
    #[test]
    fn test_a_speaker_leaving_a_group_forgets_what_it_had_before() {
        let group = Regrouping::new();
        group.run(transport_state("PAUSED_PLAYBACK"));
        group.run(topology(true));
        group.run(topology(false));

        assert_eq!(group.basement_playback_state(), None);
    }

    /// An event the speaker sent long before it left describes it as a
    /// member, so it is not applied when it leaves.
    #[test]
    fn test_a_speaker_leaving_a_group_ignores_its_old_member_events() {
        let group = Regrouping::new();
        group.run(topology(true));
        let mut old = transport_state("PAUSED_PLAYBACK");
        old.observed_at -= HELD_EVENT_WINDOW + Duration::from_secs(1);
        group.run(old);
        group.run(topology(false));

        assert_eq!(group.basement_playback_state(), None);
    }

    /// After a speaker leaves, the values it dropped are filled only once its
    /// moved watch's new subscription sends its first NOTIFY, or never if the
    /// SUBSCRIBE fails: every watched one is fetched again from the speaker
    /// itself.
    #[test]
    fn test_a_speaker_leaving_a_group_refetches_its_watched_coordinator_values() {
        let group = Regrouping::new();
        group.run(topology(true));
        retain_direct_watch(&group.watched, &group.basement, PlaybackState::KEY);
        retain_direct_watch(&group.watched, &group.basement, CurrentTrack::KEY);

        assert_eq!(
            group.run(topology(false)),
            vec![
                (group.basement.clone(), PlaybackState::KEY),
                (group.basement.clone(), CurrentTrack::KEY),
            ]
        );
    }

    /// The media source is the coordinator's too: a speaker that left a group
    /// fetches its own again rather than wait for a NOTIFY.
    #[test]
    fn test_a_speaker_leaving_a_group_refetches_its_watched_media_source() {
        let group = Regrouping::new();
        group.run(topology(true));
        retain_direct_watch(&group.watched, &group.basement, MediaSource::KEY);

        assert_eq!(
            group.run(topology(false)),
            vec![(group.basement.clone(), MediaSource::KEY)]
        );
    }

    /// So is the queue position: a speaker that left a group would otherwise
    /// read its old group's track and count until a NOTIFY came.
    #[test]
    fn test_a_speaker_leaving_a_group_refetches_its_watched_queue_position() {
        let group = Regrouping::new();
        group.run(topology(true));
        retain_direct_watch(&group.watched, &group.basement, QueuePosition::KEY);

        assert_eq!(
            group.run(topology(false)),
            vec![(group.basement.clone(), QueuePosition::KEY)]
        );
    }

    /// And the transport status: a speaker that left a group would otherwise
    /// report its old group's error, or miss its own.
    #[test]
    fn test_a_speaker_leaving_a_group_refetches_its_watched_transport_status() {
        let group = Regrouping::new();
        group.run(topology(true));
        retain_direct_watch(&group.watched, &group.basement, TransportStatus::KEY);

        assert_eq!(
            group.run(topology(false)),
            vec![(group.basement.clone(), TransportStatus::KEY)]
        );
    }

    /// The queue too: a speaker that left a group plays its own queue, which
    /// is read again rather than left as its old group's.
    #[test]
    fn test_a_speaker_leaving_a_group_refetches_its_watched_queue() {
        let group = Regrouping::new();
        group.run(topology(true));
        retain_direct_watch(&group.watched, &group.basement, Queue::KEY);

        assert_eq!(
            group.run(topology(false)),
            vec![(group.basement.clone(), Queue::KEY)]
        );
    }

    /// Values events do not carry are fetched again for a watch that now reads
    /// another speaker's copy, and the speaker's counters start afresh.
    #[test]
    fn test_regrouping_refetches_watched_values_events_do_not_carry() {
        let group = Regrouping::new();
        retain_direct_watch(&group.watched, &group.basement, SleepTimer::KEY);
        let sleep_timer =
            |generation| basement_avt(|avt| avt.sleep_timer_generation = Some(generation));
        let basement = vec![(group.basement.clone(), SleepTimer::KEY)];
        assert_eq!(group.run(sleep_timer(8)), basement);

        assert_eq!(
            group.run(topology(true)),
            vec![(group.roam.clone(), SleepTimer::KEY)],
            "joined: the Roam's timer"
        );
        assert_eq!(group.run(topology(false)), basement, "left: its own again");
        assert_eq!(
            group.run(sleep_timer(8)),
            basement,
            "the generation from before it joined is not a repeat"
        );
    }

    /// The Roam's own AVTransport NOTIFY.
    fn roam_transport_state(state: &'static str) -> EnrichedEvent {
        let mut avt = AVTransportState::default();
        avt.transport_state = Some(state.to_string());
        notify(ROAM_IP, Service::AVTransport, EventData::AVTransport(avt))
    }

    impl Regrouping {
        /// Watch the Basement's `PlaybackState`, and every change event from
        /// now on.
        fn watch_basement_playback_state(&self) -> mpsc::Receiver<ChangeEvent> {
            retain_direct_watch(&self.watched, &self.basement, PlaybackState::KEY);
            self.fanout.subscribe().1
        }
    }

    fn told(events: &mpsc::Receiver<ChangeEvent>) -> Vec<(SpeakerId, PropertyChange)> {
        events
            .try_iter()
            .map(|event| (event.speaker_id, event.change))
            .collect()
    }

    /// Live (Basement joining the Roam, 2026-12-09): the joining speaker's own
    /// NOTIFY is applied while it is still standalone, so its watchers are
    /// told its `x-rincon:` follower state. Once it is a member it reads the
    /// Roam's value, and they must be told that too.
    #[test]
    fn test_a_speaker_joining_a_group_reports_its_coordinators_values() {
        let group = Regrouping::new();
        group.run(roam_transport_state("PAUSED_PLAYBACK"));
        let events = group.watch_basement_playback_state();

        group.run(transport_state("STOPPED"));
        group.run(topology(true));

        let basement = group.basement.clone();
        assert_eq!(
            told(&events),
            vec![
                (
                    basement.clone(),
                    PropertyChange::PlaybackState(PlaybackState::Stopped)
                ),
                (
                    basement,
                    PropertyChange::PlaybackState(PlaybackState::Paused)
                ),
            ]
        );
    }

    /// A speaker's own values, such as its volume, are still its own in a
    /// group: joining neither tells its watchers the coordinator's nor drops
    /// its copy.
    #[test]
    fn test_a_speaker_joining_a_group_keeps_its_own_values() {
        let group = Regrouping::new();
        let stamp = WriteStamp::now(ChangeSource::Event);
        group.store.write().set(&group.roam, Volume(20), stamp);
        group.store.write().set(&group.basement, Volume(10), stamp);
        retain_direct_watch(&group.watched, &group.basement, Volume::KEY);
        let events = group.fanout.subscribe().1;

        group.run(topology(true));

        assert_eq!(told(&events), vec![]);
        assert_eq!(
            group.store.read().get_resolved::<Volume>(&group.basement),
            Some(Volume(10))
        );
    }

    /// Every topology NOTIFY repeats the whole household, so one that changes
    /// no coordinator tells nobody anything.
    #[test]
    fn test_a_topology_that_moves_no_speaker_reports_nothing() {
        let group = Regrouping::new();
        group.run(transport_state("PAUSED_PLAYBACK"));
        let events = group.watch_basement_playback_state();

        group.run(topology(false));

        assert_eq!(told(&events), vec![]);
    }

    /// A speaker that leaves is told its own value once, by its own NOTIFY.
    #[test]
    fn test_a_speaker_leaving_a_group_reports_its_own_values_once() {
        let group = Regrouping::new();
        group.run(roam_transport_state("PAUSED_PLAYBACK"));
        group.run(topology(true));
        let events = group.watch_basement_playback_state();

        group.run(transport_state("STOPPED"));
        group.run(topology(false));

        assert_eq!(
            told(&events),
            vec![(
                group.basement.clone(),
                PropertyChange::PlaybackState(PlaybackState::Stopped)
            )]
        );
    }

    /// Every coordinator NOTIFY repeats all its variables. A watching member
    /// is told once when the coordinator's value changes, and not again when
    /// a later NOTIFY repeats it.
    #[test]
    fn test_a_member_is_told_of_its_coordinators_changes_once() {
        let group = Regrouping::new();
        group.run(topology(true));
        let events = group.watch_basement_playback_state();

        group.run(roam_transport_state("PLAYING"));
        group.run(roam_transport_state("PLAYING"));

        assert_eq!(
            told(&events),
            vec![(
                group.basement.clone(),
                PropertyChange::PlaybackState(PlaybackState::Playing)
            )]
        );
    }

    impl Regrouping {
        /// Add an Office speaker, standalone, and return its id.
        fn add_office(&self) -> SpeakerId {
            let office = SpeakerId::new("RINCON_OFFICE");
            self.store.write().add_speaker(make_speaker_info(
                office.as_str(),
                office.as_str(),
                OFFICE_IP,
            ));
            self.ip_to_speaker
                .write()
                .insert(OFFICE_IP.parse().unwrap(), office.clone());
            self.run(basement_with_roam_office_alone());
            office
        }
    }

    /// The Basement in the Roam's group, the Office on its own.
    fn basement_with_roam_office_alone() -> EnrichedEvent {
        zone_groups(&[
            (
                "RINCON_ROAM",
                "RINCON_ROAM:1",
                &["RINCON_ROAM", "RINCON_BASEMENT"],
            ),
            ("RINCON_OFFICE", "RINCON_OFFICE:3", &["RINCON_OFFICE"]),
        ])
    }

    /// The Basement moved straight to the Office's group, the Roam alone.
    fn basement_with_office() -> EnrichedEvent {
        zone_groups(&[
            ("RINCON_ROAM", "RINCON_ROAM:1", &["RINCON_ROAM"]),
            (
                "RINCON_OFFICE",
                "RINCON_OFFICE:3",
                &["RINCON_OFFICE", "RINCON_BASEMENT"],
            ),
        ])
    }

    /// A member moving from one group to another becomes and stops being
    /// nobody's coordinator, but reads its new coordinator's copy, which may
    /// be missing, and the SUBSCRIBE that would fill it may fail. So its
    /// watched values are fetched from the new coordinator.
    #[test]
    fn test_a_member_moving_to_another_group_refetches_from_its_new_coordinator() {
        let group = Regrouping::new();
        let office = group.add_office();
        retain_direct_watch(&group.watched, &group.basement, PlaybackState::KEY);

        assert_eq!(
            group.run(basement_with_office()),
            vec![(office, PlaybackState::KEY)]
        );
    }

    /// The new coordinator's stored value is told once, by the move. The
    /// fetch writes the same value again, which changes nothing and so tells
    /// nobody.
    #[test]
    fn test_a_member_moving_to_another_group_reports_its_new_coordinators_values_once() {
        let group = Regrouping::new();
        let office = group.add_office();
        group.run(roam_transport_state("PAUSED_PLAYBACK"));
        let mut office_avt = AVTransportState::default();
        office_avt.transport_state = Some("PLAYING".to_string());
        group.run(notify(
            OFFICE_IP,
            Service::AVTransport,
            EventData::AVTransport(office_avt),
        ));
        let events = group.watch_basement_playback_state();

        group.run(basement_with_office());
        let fetched = group.store.write().set(
            &office,
            PlaybackState::Playing,
            WriteStamp::now(ChangeSource::Fetch),
        );

        assert_eq!(
            told(&events),
            vec![(
                group.basement.clone(),
                PropertyChange::PlaybackState(PlaybackState::Playing)
            )]
        );
        assert!(!fetched.changed(), "the fetch tells nobody again");
    }

    /// Every speaker whose coordinator changed asks for its watched values,
    /// but a group's members share one coordinator: it is asked once.
    #[test]
    fn test_a_coordinator_handover_refetches_each_value_once() {
        let group = Regrouping::new();
        group.run(topology(true));
        retain_direct_watch(&group.watched, &group.roam, PlaybackState::KEY);
        retain_direct_watch(&group.watched, &group.basement, PlaybackState::KEY);

        assert_eq!(
            group.run(led_by_basement()),
            vec![(group.basement.clone(), PlaybackState::KEY)]
        );
    }

    /// A watch of the Basement's `PlaybackState` through a real event
    /// manager. Its SUBSCRIBEs go to TEST-NET addresses and never succeed,
    /// which does not matter: only where the lease is held is checked.
    struct WatchedBasement {
        _manager: Arc<sonos_events::SonosEventManager>,
        registry: Arc<StateWatchRegistry>,
        watches: CoordinatorWatches,
        watch: crate::CoordinatorWatch,
    }

    impl Regrouping {
        fn watch_basement(&self) -> WatchedBasement {
            let registry = Arc::new(registry(
                Arc::clone(&self.watched),
                Arc::clone(&self.ip_to_speaker),
            ));
            let manager =
                Arc::new(sonos_events::SonosEventManager::new(Arc::clone(&registry) as _).0);
            let watches = CoordinatorWatches::default();
            watches.set_manager(&manager);
            let watch = watches
                .acquire(
                    &self.store,
                    &self.watched,
                    &self.basement,
                    BASEMENT_IP.parse().unwrap(),
                    PlaybackState::KEY,
                    Service::AVTransport,
                )
                .unwrap();
            WatchedBasement {
                _manager: manager,
                registry,
                watches,
                watch,
            }
        }

        /// Run `event` through the worker's loop, as the event manager would.
        fn deliver(&self, event: EnrichedEvent, basement: &WatchedBasement) {
            run_event_loop(
                std::iter::once(event),
                &self.store,
                &self.fanout,
                &OnceLock::new(),
                &basement.registry,
                &basement.watches,
            );
        }

        fn basement_watched(&self) -> bool {
            is_pair_watched(&self.watched.read(), &self.basement, PlaybackState::KEY)
        }
    }

    impl WatchedBasement {
        /// Whether the `AVTransport` subscription on `ip` is torn down.
        fn torn_down(&self, ip: &str) -> bool {
            torn_down(&self.registry, ip, Service::AVTransport)
        }
    }

    /// Whether the `service` subscription on `ip` has lost its last guard
    /// within a second. The event manager tears it down 50 ms later.
    fn torn_down(registry: &StateWatchRegistry, ip: &str, service: Service) -> bool {
        let ip = ip.parse().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while std::time::Instant::now() < deadline {
            if !registry.is_live(ip, service) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    /// Watched while standalone, the Basement's coordinator-owned values come
    /// from the Roam once it joins the Roam's group, so its watch must lease
    /// the Roam's subscription. Live, it stayed subscribed to itself, whose
    /// events the gate drops, and read `None` while grouped.
    #[test]
    fn test_a_watch_follows_its_speaker_into_a_group() {
        let group = Regrouping::new();
        let basement = group.watch_basement();
        assert_eq!(basement.watch.target().unwrap().0, group.basement);

        group.deliver(topology(true), &basement);
        assert_eq!(
            basement.watch.target(),
            Some((group.roam.clone(), ROAM_IP.parse().unwrap()))
        );

        assert!(
            basement.torn_down(BASEMENT_IP),
            "the Basement's own subscription is released"
        );
        assert!(group.basement_watched(), "its watchers are still told");
    }

    /// Watched as a member, the Basement leases the Roam's subscription; once
    /// it leaves, its values are its own again.
    #[test]
    fn test_a_watch_follows_its_speaker_out_of_a_group() {
        let group = Regrouping::new();
        group.run(topology(true));
        let basement = group.watch_basement();
        assert_eq!(basement.watch.target().unwrap().0, group.roam);

        group.deliver(topology(false), &basement);
        assert_eq!(
            basement.watch.target(),
            Some((group.basement.clone(), BASEMENT_IP.parse().unwrap()))
        );
        assert!(
            basement.torn_down(ROAM_IP),
            "the Roam's subscription is released"
        );
    }

    /// Only a topology event moves a watch, and nothing else may subscribe to
    /// one, so each watch holds its own speaker's topology subscription. It
    /// marks no property watched: with no `group_membership` watch, a regroup
    /// emits no `GroupMembership` event.
    #[test]
    fn test_a_coordinator_watch_holds_its_own_speakers_topology_subscription() {
        let group = Regrouping::new();
        let basement = group.watch_basement();
        let events = group.fanout.subscribe().1;
        let topology_ip: IpAddr = BASEMENT_IP.parse().unwrap();
        assert!(basement
            .registry
            .is_live(topology_ip, Service::ZoneGroupTopology));

        group.deliver(topology(true), &basement);
        assert_eq!(told(&events), vec![]);

        drop(basement.watch);
        assert!(torn_down(
            &basement.registry,
            BASEMENT_IP,
            Service::ZoneGroupTopology
        ));
    }

    /// A topology lease is not left on a speaker nobody watches: if it were
    /// shared and stayed on the first watched speaker, that speaker going away
    /// would stop every other watch from following regroups.
    #[test]
    fn test_a_topology_subscription_is_released_with_its_speakers_watches() {
        let group = Regrouping::new();
        let basement = group.watch_basement();
        let roam = basement
            .watches
            .acquire(
                &group.store,
                &group.watched,
                &group.roam,
                ROAM_IP.parse().unwrap(),
                CurrentTrack::KEY,
                Service::AVTransport,
            )
            .unwrap();
        let roam_ip: IpAddr = ROAM_IP.parse().unwrap();
        assert!(basement
            .registry
            .is_live(roam_ip, Service::ZoneGroupTopology));

        drop(basement.watch);
        assert!(torn_down(
            &basement.registry,
            BASEMENT_IP,
            Service::ZoneGroupTopology
        ));
        assert!(basement
            .registry
            .is_live(roam_ip, Service::ZoneGroupTopology));
        drop(roam);
    }

    /// A speaker that topology reports at a new IP has its topology lease
    /// moved there, so the watch keeps hearing about regroups.
    #[test]
    fn test_a_topology_subscription_follows_its_speakers_new_ip() {
        const NEW_BASEMENT_IP: &str = "192.0.2.90";
        let group = Regrouping::new();
        let basement = group.watch_basement();

        group.deliver(topology_with_basement_at(false, NEW_BASEMENT_IP), &basement);
        assert_eq!(
            basement.watch.topology_ip(),
            Some(NEW_BASEMENT_IP.parse::<IpAddr>().unwrap())
        );
    }

    /// Live (Basement in the Roam's group, 2026-12-09): with only the
    /// Basement watched, the Roam emitted its own `PlaybackState` events too,
    /// because the lease on its subscription marked its pair watched.
    #[test]
    fn test_a_members_watch_does_not_watch_its_coordinator() {
        let group = Regrouping::new();
        group.run(topology(true));
        let basement = group.watch_basement();
        let events = group.fanout.subscribe().1;

        group.deliver(roam_transport_state("PAUSED_PLAYBACK"), &basement);

        assert_eq!(
            told(&events),
            vec![(
                group.basement.clone(),
                PropertyChange::PlaybackState(PlaybackState::Paused)
            )]
        );
        assert!(
            basement
                .registry
                .is_live(ROAM_IP.parse().unwrap(), Service::AVTransport),
            "the lease still keeps the Roam's subscription live"
        );
    }

    /// Someone who watches the coordinator itself is still told.
    #[test]
    fn test_a_coordinator_watched_beside_its_member_is_told() {
        let group = Regrouping::new();
        group.run(topology(true));
        let basement = group.watch_basement();
        let _roam = basement
            .watches
            .acquire(
                &group.store,
                &group.watched,
                &group.roam,
                ROAM_IP.parse().unwrap(),
                PlaybackState::KEY,
                Service::AVTransport,
            )
            .unwrap();
        let events = group.fanout.subscribe().1;

        group.deliver(roam_transport_state("PAUSED_PLAYBACK"), &basement);

        let paused = PropertyChange::PlaybackState(PlaybackState::Paused);
        assert_eq!(
            told(&events),
            vec![
                (group.roam.clone(), paused.clone()),
                (group.basement.clone(), paused)
            ]
        );
    }

    /// A dropped watch falls silent at once, although the mute watch keeps
    /// the speaker's RenderingControl subscription open. It used to emit until
    /// that subscription was torn down.
    #[test]
    fn test_a_dropped_watch_falls_silent_while_a_sibling_keeps_its_subscription() {
        let group = Regrouping::new();
        let registry = Arc::new(registry(
            Arc::clone(&group.watched),
            Arc::clone(&group.ip_to_speaker),
        ));
        let manager = sonos_events::SonosEventManager::new(Arc::clone(&registry) as _).0;
        let ip: IpAddr = BASEMENT_IP.parse().unwrap();
        let watch = |key| {
            manager
                .acquire_watch(&group.basement, key, ip, Service::RenderingControl)
                .unwrap()
        };
        let volume = watch(Volume::KEY);
        let _mute = watch(Mute::KEY);
        let events = group.fanout.subscribe().1;

        drop(volume);
        let mut rc = RenderingControlState::default();
        rc.master_volume = Some("30".to_string());
        rc.master_mute = Some("1".to_string());
        run_event_loop(
            std::iter::once(notify(
                BASEMENT_IP,
                Service::RenderingControl,
                EventData::RenderingControl(rc),
            )),
            &group.store,
            &group.fanout,
            &OnceLock::new(),
            &registry,
            &CoordinatorWatches::default(),
        );

        assert_eq!(
            told(&events),
            vec![(group.basement.clone(), PropertyChange::Mute(Mute(true)))]
        );
    }

    // ========================================================================
    // A group's watch following its coordinator
    // ========================================================================

    /// A topology NOTIFY with one group per entry of `(coordinator, id,
    /// members)`, from the Roam and the Basement.
    fn zone_groups(groups: &[(&str, &str, &[&str])]) -> EnrichedEvent {
        use sonos_api::services::zone_group_topology::events::{
            ZoneGroupInfo, ZoneGroupMemberInfo,
        };
        use sonos_api::services::zone_group_topology::state::ZoneGroupTopologyState;

        let member = |uuid: &str| {
            let ip = match uuid {
                "RINCON_ROAM" => ROAM_IP,
                "RINCON_OFFICE" => OFFICE_IP,
                _ => BASEMENT_IP,
            };
            let location = format!("http://{ip}:1400/xml/device_description.xml");
            ZoneGroupMemberInfo::new(uuid, &location, uuid)
        };
        let groups = groups
            .iter()
            .map(|(coordinator, id, members)| {
                ZoneGroupInfo::new(
                    *coordinator,
                    *id,
                    members.iter().map(|m| member(m)).collect(),
                )
            })
            .collect();
        notify(
            ROAM_IP,
            Service::ZoneGroupTopology,
            EventData::ZoneGroupTopology(ZoneGroupTopologyState::new(groups)),
        )
    }

    /// The Roam's group, its id unchanged, coordinated by the Basement: what
    /// the Roam delegating coordination to the Basement does.
    fn led_by_basement() -> EnrichedEvent {
        zone_groups(&[(
            "RINCON_BASEMENT",
            "RINCON_ROAM:1",
            &["RINCON_ROAM", "RINCON_BASEMENT"],
        )])
    }

    /// A `GroupRenderingControl` NOTIFY from `ip` carrying the group volume.
    fn group_volume_from(ip: &str, volume: u16) -> EnrichedEvent {
        use sonos_api::services::group_rendering_control::state::GroupRenderingControlState;

        let mut grc = GroupRenderingControlState::default();
        grc.group_volume = Some(volume);
        notify(
            ip,
            Service::GroupRenderingControl,
            EventData::GroupRenderingControl(grc),
        )
    }

    impl WatchedBasement {
        /// A watch of the Roam's group's `GroupVolume` through the same
        /// event manager, taken while the Roam coordinates it.
        fn watch_roam_group_volume(&self, group: &Regrouping) -> crate::CoordinatorWatch {
            self.watch_roam_group(
                group,
                crate::property::GroupVolume::KEY,
                Service::GroupRenderingControl,
            )
        }

        /// A watch of the Roam's group's `key`, taken while the Roam
        /// coordinates it.
        fn watch_roam_group(
            &self,
            group: &Regrouping,
            key: &'static str,
            service: Service,
        ) -> crate::CoordinatorWatch {
            self.watches
                .acquire_group(
                    &group.store,
                    &group.watched,
                    &GroupId::new("RINCON_ROAM:1"),
                    (&group.roam, ROAM_IP.parse().unwrap()),
                    key,
                    service,
                )
                .unwrap()
        }

        fn watch_roam_group_name(&self, group: &Regrouping) -> crate::CoordinatorWatch {
            self.watch_roam_group(group, GroupName::KEY, Service::ZoneGroupTopology)
        }
    }

    /// Delegating coordination keeps the group id but renames the group
    /// after its new coordinator. The name is written, and emitted on the
    /// new coordinator, before the watch moves to that pair, so its watcher
    /// used to be told nothing while `get()` read the new name.
    #[test]
    fn test_a_group_watch_is_told_its_groups_new_name_when_coordination_moves() {
        let group = Regrouping::new();
        group.run(topology(true));
        let manager = group.watch_basement();
        let _name = manager.watch_roam_group_name(&group);
        let events = group.fanout.subscribe().1;

        group.deliver(led_by_basement(), &manager);

        assert_eq!(
            told(&events),
            vec![(
                group.basement.clone(),
                PropertyChange::GroupName(GroupName::new("RINCON_BASEMENT + 1"))
            )]
        );
    }

    /// Two watches of one group move to the same pair; its watchers are told
    /// the new name once.
    #[test]
    fn test_two_watches_of_a_groups_name_are_told_once_when_coordination_moves() {
        let group = Regrouping::new();
        group.run(topology(true));
        let manager = group.watch_basement();
        let _name = manager.watch_roam_group_name(&group);
        let _again = manager.watch_roam_group_name(&group);
        let events = group.fanout.subscribe().1;

        group.deliver(led_by_basement(), &manager);

        assert_eq!(told(&events).len(), 1);
    }

    /// The group's volume is kept when only its coordinator changes, and its
    /// watcher has already been told it: moving tells it nothing again.
    #[test]
    fn test_a_group_watch_is_not_told_an_unchanged_value_when_coordination_moves() {
        let group = Regrouping::new();
        group.run(topology(true));
        let manager = group.watch_basement();
        let _volume = manager.watch_roam_group_volume(&group);
        group.deliver(group_volume_from(ROAM_IP, 30), &manager);
        let events = group.fanout.subscribe().1;

        group.deliver(led_by_basement(), &manager);

        assert_eq!(told(&events), vec![]);
        assert_eq!(
            group
                .store
                .read()
                .get_group::<crate::property::GroupVolume>(&GroupId::new("RINCON_ROAM:1")),
            Some(crate::property::GroupVolume(30)),
            "the value is still there to be told"
        );
    }

    /// A group keeps its id when coordination moves to another member. Its
    /// values then come from the new coordinator's subscription and are
    /// emitted on it. A group watch used to stay on the speaker that
    /// coordinated when it was taken, whose events the gate drops.
    #[test]
    fn test_a_group_watch_follows_its_group_to_a_new_coordinator_and_back() {
        use crate::property::GroupVolume;

        let group = Regrouping::new();
        group.run(topology(true));
        let manager = group.watch_basement();
        let volume = manager.watch_roam_group_volume(&group);
        assert_eq!(volume.target().unwrap().0, group.roam);
        let events = group.fanout.subscribe().1;

        group.deliver(led_by_basement(), &manager);
        assert_eq!(
            volume.target(),
            Some((group.basement.clone(), BASEMENT_IP.parse().unwrap()))
        );
        assert!(
            torn_down(&manager.registry, ROAM_IP, Service::GroupRenderingControl),
            "the Roam's subscription is released"
        );
        group.deliver(group_volume_from(BASEMENT_IP, 30), &manager);
        assert_eq!(
            told(&events),
            vec![(
                group.basement.clone(),
                PropertyChange::GroupVolume(GroupVolume(30))
            )]
        );

        group.deliver(topology(true), &manager);
        assert_eq!(volume.target().unwrap().0, group.roam);
        group.deliver(group_volume_from(ROAM_IP, 31), &manager);
        assert_eq!(
            told(&events),
            vec![(
                group.roam.clone(),
                PropertyChange::GroupVolume(GroupVolume(31))
            )]
        );
        assert!(
            !is_pair_watched(&group.watched.read(), &group.basement, GroupVolume::KEY),
            "the Basement's pair is released with its lease"
        );
    }

    /// A group id a regroup dissolved names no coordinator. Its watch does not
    /// follow its old coordinator into another group, whose values are not
    /// this group's, and lets go of the old coordinator's subscriptions,
    /// which nothing it watches uses any more. It takes them back when the
    /// group id returns.
    #[test]
    fn test_a_group_watch_releases_its_leases_while_its_group_is_gone() {
        let group = Regrouping::new();
        group.run(topology(true));
        let manager = group.watch_basement();
        let volume = manager.watch_roam_group_volume(&group);

        group.deliver(
            zone_groups(&[(
                "RINCON_BASEMENT",
                "RINCON_BASEMENT:6",
                &["RINCON_ROAM", "RINCON_BASEMENT"],
            )]),
            &manager,
        );

        assert_eq!(volume.target(), None);
        assert!(
            torn_down(&manager.registry, ROAM_IP, Service::GroupRenderingControl),
            "the old coordinator's subscription is released"
        );
        assert!(
            torn_down(&manager.registry, ROAM_IP, Service::ZoneGroupTopology),
            "so is its topology subscription"
        );

        group.deliver(topology(true), &manager);
        assert_eq!(
            volume.target(),
            Some((group.roam.clone(), ROAM_IP.parse().unwrap()))
        );
        assert!(manager
            .registry
            .is_live(ROAM_IP.parse().unwrap(), Service::ZoneGroupTopology));
    }

    /// Live (2026-12-09): a watch of the Basement's own group's volume, taken
    /// while it was standalone, kept holding the Basement's pair after it
    /// joined the Roam and its group id was dissolved. Once it left, its new
    /// group's `GroupVolume(29)` was emitted to a watcher of the old group.
    #[test]
    fn test_a_group_watch_lets_go_of_its_pair_when_its_group_is_gone() {
        use crate::property::GroupVolume;

        let group = Regrouping::new();
        group.run(topology(false));
        let manager = group.watch_basement();
        let volume = manager
            .watches
            .acquire_group(
                &group.store,
                &group.watched,
                &GroupId::new("RINCON_BASEMENT:2"),
                (&group.basement, BASEMENT_IP.parse().unwrap()),
                GroupVolume::KEY,
                Service::GroupRenderingControl,
            )
            .unwrap();
        let events = group.fanout.subscribe().1;

        group.deliver(topology(true), &manager);
        assert!(
            !is_pair_watched(&group.watched.read(), &group.basement, GroupVolume::KEY),
            "the dissolved group's coordinator pair is released"
        );

        group.deliver(
            zone_groups(&[
                ("RINCON_ROAM", "RINCON_ROAM:1", &["RINCON_ROAM"]),
                ("RINCON_BASEMENT", "RINCON_BASEMENT:3", &["RINCON_BASEMENT"]),
            ]),
            &manager,
        );
        group.deliver(group_volume_from(BASEMENT_IP, 29), &manager);
        assert_eq!(told(&events), vec![], "nobody watches the new group");

        // Someone else's watch of the pair outlives the inert one's drop.
        retain_direct_watch(&group.watched, &group.basement, GroupVolume::KEY);
        drop(volume);
        assert!(is_pair_watched(
            &group.watched.read(),
            &group.basement,
            GroupVolume::KEY
        ));
    }
}
