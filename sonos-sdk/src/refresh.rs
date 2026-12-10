//! Keeps watched values current that events do not carry.
//!
//! Some values never arrive in an event: Sonos events never carry `RelTime`, so
//! a cached [`Position`] is as old as the last `fetch()`, and they say only that
//! a [`SleepTimer`] changed, not how long is left. Others are dropped and may
//! get no event to refill them soon: a speaker that leaves a group forgets the
//! values it read from its coordinator, and the subscription its watch moves to
//! fills them only with its first NOTIFY, or never if the SUBSCRIBE fails.
//! `sonos-state` knows when such a watched value has gone stale and calls the
//! hook installed here with the speaker and the property key; the hook queues
//! the pair for a background thread that runs that property's fetch from
//! [`FETCHES`]. The fetch writes through the normal
//! store path, so watchers get a `ChangeEvent` like any other update.

use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::thread;

use sonos_api::SonosClient;
use sonos_state::property::Property;
use sonos_state::{
    Alarms, ButtonLock, CrossfadeMode, CurrentTrack, Favorites, LedFeedback, MediaSource, PlayMode,
    PlaybackState, Playlists, Position, Queue, QueuePosition, RefreshFn, SleepTimer, SpeakerId,
    StateManager, StatusLight, TransportActions, TransportStatus,
};

use crate::property::{Fetchable, PropertyHandle, SpeakerContext};
use crate::SdkError;

/// One property of one speaker to fetch again: `(speaker, P::KEY)`.
type Request = (SpeakerId, &'static str);

/// Fetches one property into the store.
type Fetch = fn(Arc<SpeakerContext>) -> Result<(), SdkError>;

/// The fetch for each property key that `sonos-state` can ask to refresh: the
/// rows of its `REFRESH_TRIGGERS` and every key of its `COORDINATOR_OWNED`.
const FETCHES: &[(&str, Fetch)] = &[
    (Position::KEY, fetch_into_store::<Position>),
    (SleepTimer::KEY, fetch_into_store::<SleepTimer>),
    (PlaybackState::KEY, fetch_into_store::<PlaybackState>),
    (CurrentTrack::KEY, fetch_into_store::<CurrentTrack>),
    (PlayMode::KEY, fetch_into_store::<PlayMode>),
    (CrossfadeMode::KEY, fetch_into_store::<CrossfadeMode>),
    (TransportActions::KEY, fetch_into_store::<TransportActions>),
    (TransportStatus::KEY, fetch_into_store::<TransportStatus>),
    (MediaSource::KEY, fetch_into_store::<MediaSource>),
    (QueuePosition::KEY, fetch_queue_position),
    (StatusLight::KEY, fetch_into_store::<StatusLight>),
    (ButtonLock::KEY, fetch_into_store::<ButtonLock>),
    (LedFeedback::KEY, fetch_into_store::<LedFeedback>),
    (Alarms::KEY, fetch_into_store::<Alarms>),
    (Favorites::KEY, fetch_favorites),
    (Playlists::KEY, fetch_playlists),
    (Queue::KEY, fetch_queue),
];

/// The properties events never carry, so a new watch starts from a fresh copy.
const REFRESHED_ON_WATCH: &[&str] = &[
    Position::KEY,
    SleepTimer::KEY,
    StatusLight::KEY,
    ButtonLock::KEY,
    LedFeedback::KEY,
    Alarms::KEY,
    Favorites::KEY,
    Playlists::KEY,
    Queue::KEY,
];

fn fetch_into_store<P: Fetchable>(context: Arc<SpeakerContext>) -> Result<(), SdkError> {
    PropertyHandle::<P>::new(context).fetch().map(drop)
}

/// Two SOAP calls, so not `Fetchable`.
fn fetch_queue_position(context: Arc<SpeakerContext>) -> Result<(), SdkError> {
    PropertyHandle::<QueuePosition>::new(context)
        .fetch()
        .map(drop)
}

/// Paged, so not `Fetchable`.
fn fetch_favorites(context: Arc<SpeakerContext>) -> Result<(), SdkError> {
    PropertyHandle::<Favorites>::new(context).fetch().map(drop)
}

/// Paged, so not `Fetchable`.
fn fetch_playlists(context: Arc<SpeakerContext>) -> Result<(), SdkError> {
    PropertyHandle::<Playlists>::new(context).fetch().map(drop)
}

/// Paged, so not `Fetchable`.
fn fetch_queue(context: Arc<SpeakerContext>) -> Result<(), SdkError> {
    PropertyHandle::<Queue>::new(context).fetch().map(drop)
}

fn fetch_for(key: &str) -> Option<Fetch> {
    FETCHES.iter().find(|(k, _)| *k == key).map(|(_, f)| *f)
}

/// Whether the property `key` is kept current by fetching it, so a new watch
/// should start from a fresh copy.
pub(crate) fn refreshes(key: &str) -> bool {
    REFRESHED_ON_WATCH.contains(&key)
}

/// Install the refresh hook on `state_manager`.
pub(crate) fn install(state_manager: &Arc<StateManager>, api_client: &SonosClient) {
    let client = api_client.clone();
    install_with(state_manager, move |sm, request| {
        fetch(sm, &client, request);
    });
}

/// Install a hook that queues requests for a worker running `fetch`.
///
/// The worker thread is spawned on the first request, so a system that never
/// needs a refresh never pays for it. The hook lives on the manager and owns
/// the only `Sender`; the thread holds a `Weak` manager, so dropping the system
/// closes the channel and the thread exits instead of keeping the manager alive.
fn install_with<F>(state_manager: &Arc<StateManager>, fetch: F)
where
    F: Fn(&Arc<StateManager>, Request) + Clone + Send + Sync + 'static,
{
    let weak_sm = Arc::downgrade(state_manager);
    let sender: Mutex<Option<Sender<Request>>> = Mutex::new(None);

    let hook: RefreshFn = Arc::new(move |speaker_id: &SpeakerId, key: &'static str| {
        let mut sender = sender.lock().unwrap_or_else(|e| e.into_inner());
        let tx = sender.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            spawn_worker(rx, weak_sm.clone(), fetch.clone());
            tx
        });
        // A closed channel means the worker could not start or the system is
        // shutting down; either way there is nothing left to refresh.
        let _ = tx.send((speaker_id.clone(), key));
    });

    state_manager.set_refresh(hook);
}

fn spawn_worker<F>(rx: Receiver<Request>, state_manager: Weak<StateManager>, fetch: F)
where
    F: Fn(&Arc<StateManager>, Request) + Send + 'static,
{
    let spawned = thread::Builder::new()
        .name("sonos-refresh".into())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                let pending = drain_unique(first, &rx);
                let Some(sm) = state_manager.upgrade() else {
                    return;
                };
                for request in pending {
                    fetch(&sm, request);
                }
            }
        });

    if let Err(e) = spawned {
        // Watched values that events do not carry now go stale until the next
        // manual fetch.
        tracing::error!(error = %e, "could not start the refresh thread");
    }
}

/// `first` and everything already queued behind it, each request once.
///
/// One event can queue the same pair several times (a track change carries
/// both the track and the state), so a burst costs one fetch per pair.
fn drain_unique(first: Request, rx: &Receiver<Request>) -> Vec<Request> {
    let mut seen = HashSet::new();
    std::iter::once(first)
        .chain(rx.try_iter())
        .filter(|request| seen.insert(request.clone()))
        .collect()
}

fn fetch(state_manager: &Arc<StateManager>, client: &SonosClient, (speaker_id, key): Request) {
    let Some(fetch) = fetch_for(key) else {
        tracing::debug!(speaker = %speaker_id, property = key, "refresh skipped: no fetch for property");
        return;
    };
    let Some(ip) = state_manager.get_speaker_ip(&speaker_id) else {
        tracing::debug!(speaker = %speaker_id, property = key, "refresh skipped: speaker ip unknown");
        state_manager.refresh_failed(&speaker_id, key);
        return;
    };
    tracing::trace!(speaker = %speaker_id, property = key, "refreshing");
    let context = SpeakerContext::new(
        speaker_id.clone(),
        ip,
        Arc::clone(state_manager),
        client.clone(),
    );
    if let Err(e) = fetch(context) {
        tracing::debug!(speaker = %speaker_id, ip = %ip, property = key, error = %e, "refresh failed");
        state_manager.refresh_failed(&speaker_id, key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_drain_unique_fetches_each_pair_once() {
        let a = SpeakerId::new("RINCON_A");
        let b = SpeakerId::new("RINCON_B");
        let (tx, rx) = mpsc::channel();
        for request in [
            (a.clone(), Position::KEY),
            (b.clone(), Position::KEY),
            (a.clone(), "other"),
            (a.clone(), Position::KEY),
        ] {
            tx.send(request).unwrap();
        }

        let first = rx.recv().unwrap();
        assert_eq!(
            drain_unique(first, &rx),
            vec![(a.clone(), Position::KEY), (b, Position::KEY), (a, "other")],
            "a repeated pair is fetched once; another key on the same speaker is not a repeat"
        );
    }

    #[test]
    fn test_request_reaches_the_fetch_with_its_key() {
        let manager = Arc::new(StateManager::new());
        let (seen_tx, seen_rx) = mpsc::channel();
        install_with(&manager, move |_, request| {
            let _ = seen_tx.send(request);
        });

        let speaker = SpeakerId::new("RINCON_A");
        manager.request_refresh(&speaker, "some_key");

        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(5)),
            Ok((speaker, "some_key"))
        );
    }

    #[test]
    fn test_refreshed_properties_have_a_fetch() {
        assert!(refreshes(Position::KEY));
        assert!(refreshes(SleepTimer::KEY));
        assert!(refreshes(StatusLight::KEY));
        assert!(refreshes(ButtonLock::KEY));
        assert!(refreshes(LedFeedback::KEY));
        assert!(refreshes(Alarms::KEY));
        assert!(refreshes(Favorites::KEY));
        assert!(refreshes(Playlists::KEY));
        assert!(refreshes(Queue::KEY));
        assert!(!refreshes("no_such_property"));
        assert!(REFRESHED_ON_WATCH
            .iter()
            .all(|key| fetch_for(key).is_some()));
    }

    /// A speaker that leaves a group drops every value it read from its
    /// coordinator; each one a watch can ask for must be fetchable again.
    #[test]
    fn test_coordinator_owned_properties_have_a_fetch_but_no_watch_refresh() {
        for key in [
            PlaybackState::KEY,
            CurrentTrack::KEY,
            PlayMode::KEY,
            CrossfadeMode::KEY,
            TransportActions::KEY,
            TransportStatus::KEY,
            MediaSource::KEY,
            QueuePosition::KEY,
        ] {
            assert!(fetch_for(key).is_some(), "{key}");
            assert!(!refreshes(key), "{key}: events carry it");
        }
    }
}
