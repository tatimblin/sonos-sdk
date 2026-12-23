//! SonosSystem - Main entry point for the SDK
//!
//! Provides a sync-first, DOM-like API for controlling Sonos devices.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use sonos_api::operation::{ComposableOperation, UPnPOperation};
use sonos_api::services::alarm_clock::{self, AlarmSettings};
use sonos_api::services::zone_group_topology::ZoneGroupTopologyState;
use sonos_api::SonosClient;
use sonos_discovery::{self, Device};

#[cfg(feature = "test-support")]
use sonos_state::GroupInfo;
use sonos_state::{
    Alarm, Alarms, ChangeSource, EventInitFn, GroupId, PlayMode, RoomName, SpeakerId, StateManager,
    Topology, WriteStamp,
};

use crate::property::{
    AlarmsHandle, FavoritesHandle, PlaylistsHandle, PropertyHandle, SoftwareUpdateHandle,
    SpeakerContext,
};
use crate::speaker::find_by_room_name;
use crate::{cache, Group, SdkError, Speaker};

/// How `build_speakers` reports two devices that share a name.
#[derive(Clone, Copy)]
enum Collisions {
    /// Two visible speakers share a name: a real, if unusual, conflict.
    Warn,
    /// Satellites aren't known (yet, or at all when no speaker answered the
    /// topology fetch), so a home theater's own devices collide.
    Quiet,
}

/// Compute the display name for a device.
///
/// Prefers `room_name` (user-assigned in the Sonos app, e.g., "Kitchen").
/// Falls back to `name` (UPnP `friendlyName`) when `room_name` is absent or unknown.
fn display_name(device: &Device) -> String {
    if device.room_name.is_empty() || device.room_name == "Unknown" {
        device.name.clone()
    } else {
        device.room_name.clone()
    }
}

/// Tell the SOAP client's unreachable memo that `devices` just answered.
///
/// Each was read from the network a moment ago (an SSDP reply and a description
/// fetch, or a fetch from a known IP), which sonos-discovery does with its own
/// HTTP client. A connect failure the SOAP client recorded earlier would otherwise
/// fail every request to the speaker for up to 30 s, including the topology fetch
/// that follows. Devices read from the disk cache prove nothing and are not passed.
fn mark_reachable(devices: &[Device]) {
    let client = SonosClient::new();
    for ip in devices
        .iter()
        .filter_map(|d| d.ip_address.parse::<IpAddr>().ok())
    {
        client.mark_reachable(ip);
    }
}

/// Save the discovery cache, logging rather than failing on error.
///
/// A missing cache only costs the next run an SSDP sweep, so it is not fatal,
/// but a cache that can never be written makes every run pay it.
fn save_cache(devices: &[Device], topology_ip: Option<IpAddr>) {
    if let Err(e) = cache::save(devices, topology_ip) {
        tracing::warn!(
            dir = ?cache::cache_dir(),
            error = %e,
            "could not save the speaker discovery cache"
        );
    }
}

/// `alarm` as `CreateAlarm`/`UpdateAlarm` take it. An unknown play mode
/// (`None`) is sent as `NORMAL`, the SCPD's default.
fn alarm_settings(alarm: &Alarm) -> AlarmSettings {
    AlarmSettings {
        start_local_time: alarm.start_time.clone(),
        duration: alarm.duration.clone(),
        recurrence: alarm.recurrence.to_string(),
        enabled: alarm.enabled,
        room_uuid: alarm.room.as_str().to_string(),
        program_uri: alarm.program_uri.clone(),
        program_metadata: alarm.program_metadata.clone(),
        play_mode: alarm.play_mode.unwrap_or(PlayMode::Normal).to_string(),
        volume: alarm.volume,
        include_linked_zones: alarm.include_linked_zones,
    }
}

/// The alarm with this id from `alarms`, switched on or off.
fn with_enabled(alarms: &Alarms, id: u32, enabled: bool) -> Result<Alarm, SdkError> {
    let mut alarm = alarms
        .iter()
        .find(|alarm| alarm.id == id)
        .cloned()
        .ok_or_else(|| SdkError::InvalidOperation(format!("the household has no alarm {id}")))?;
    alarm.enabled = enabled;
    Ok(alarm)
}

fn no_speakers() -> SdkError {
    SdkError::InvalidOperation("the system has no speakers".to_string())
}

/// Find a speaker by name with case-insensitive fallback.
///
/// Tries an exact O(1) HashMap lookup first, then falls back to
/// case-insensitive iteration (O(n), typically n < 50).
fn find_speaker_by_name(speakers: &HashMap<String, Speaker>, name: &str) -> Option<Speaker> {
    find_by_room_name(speakers.values(), name)
        .or_else(|| speakers.get(name))
        .or_else(|| {
            speakers
                .values()
                .find(|s| s.name.eq_ignore_ascii_case(name))
        })
        .cloned()
}

/// The devices the Sonos app hides, so the SDK gives them no [`Speaker`]
/// handle: every home-theater satellite, and the second speaker of each
/// stereo pair (a group member marked `Invisible="1"`). Commands for a pair
/// go to its visible speaker, and [`Speaker::bonded_set`] lists both.
pub(crate) fn hidden_speaker_ids(state_manager: &StateManager) -> HashSet<SpeakerId> {
    state_manager
        .get_satellite_ids()
        .into_iter()
        .chain(state_manager.get_invisible_member_ids())
        .collect()
}

/// Main system entry point - provides DOM-like API
///
/// SonosSystem is fully synchronous - no async/await required.
///
/// # Example
///
/// ```rust,ignore
/// use sonos_sdk::SonosSystem;
///
/// fn main() -> Result<(), sonos_sdk::SdkError> {
///     let system = SonosSystem::new()?;
///
///     // Get speaker by name
///     let speaker = system.speaker("Living Room")
///         .ok_or_else(|| sonos_sdk::SdkError::SpeakerNotFound("Living Room".to_string()))?;
///
///     // Three methods on each property:
///     let volume = speaker.volume.get();              // Get cached value
///     let fresh_volume = speaker.volume.fetch()?;     // API call + update cache
///     let current = speaker.volume.watch()?;          // Start watching for changes
///
///     // Iterate over changes
///     for event in system.iter() {
///         println!("Property changed: {:?}", event);
///     }
///
///     Ok(())
/// }
/// ```
pub struct SonosSystem {
    /// State manager for property values.
    ///
    /// Also the sole owner of the lazily-created `SonosEventManager`, which it
    /// holds in a `OnceLock`. `SonosSystem` deliberately keeps no second handle:
    /// the field that used to sit here claimed to be "kept alive here to prevent
    /// the Arc from being dropped" but was permanently `None`, because the
    /// `Arc::try_unwrap` that populated it could never succeed while the
    /// init closure held the other reference. Since `state_manager` outlives
    /// every `watch()` anyway, one owner is all that was ever needed.
    state_manager: Arc<StateManager>,

    /// API client for direct operations
    api_client: SonosClient,

    /// Speaker handles by name
    speakers: RwLock<HashMap<String, Speaker>>,

    /// Timestamp of last rediscovery attempt (seconds since UNIX_EPOCH, 0 = never)
    last_rediscovery: AtomicU64,

    /// Who finds this system's speakers, which decides what it does on the
    /// network and disk by itself. See [`Discovery`].
    discovery: Discovery,

    /// When a topology fetch last found no speaker; see [`TOPOLOGY_RETRY_BACKOFF`].
    topology_failed_at: Mutex<Option<Instant>>,

    /// The IP that last answered a topology fetch, as the disk cache records
    /// it (`new()` seeds it from there). `ensure_topology` probes it first and
    /// writes the cache only when a different IP answers.
    topology_ip: Mutex<Option<IpAddr>>,
}

/// Who finds a system's speakers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Discovery {
    /// `new()`: the SDK, through SSDP and the disk cache. Topology is fetched,
    /// a lookup miss reruns SSDP, and both are saved to the cache.
    Sdk,
    /// `from_ips()`: the application. Topology is fetched, but nothing runs
    /// SSDP or touches the disk cache: a rediscovery would replace the
    /// caller's speakers with whatever SSDP reaches, and the cache belongs to
    /// `new()`.
    Caller,
    /// The test constructors: no network I/O and no cache.
    Offline,
}

const REDISCOVERY_COOLDOWN_SECS: u64 = 30;

/// How long a failed topology fetch holds off the next one.
const TOPOLOGY_RETRY_BACKOFF: Duration = Duration::from_secs(15);

/// How many speakers one round of the topology fetch asks at once. Every
/// speaker returns the same topology, so a few concurrent requests mean one
/// asleep or departed speaker costs nothing while another answers, without
/// flooding the network with one per speaker.
const TOPOLOGY_RACE_WIDTH: usize = 3;

/// One speaker's topology fetch. `Send + Sync + 'static` because each runs on
/// its own thread, and a losing probe is left to finish on its own.
type TopologyProbe =
    Arc<dyn Fn(&str) -> Result<ZoneGroupTopologyState, sonos_api::ApiError> + Send + Sync>;

/// The order `ensure_topology` asks speakers for topology: the IP that last
/// answered, then the rest by IP, so the order is the same every run.
fn topology_candidates(
    speakers: impl IntoIterator<Item = IpAddr>,
    last_answered: Option<IpAddr>,
) -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = speakers.into_iter().collect();
    ips.sort_by_key(|&ip| (Some(ip) != last_answered, ip));
    ips
}

/// Ask `candidates` for topology [`TOPOLOGY_RACE_WIDTH`] at a time, in order,
/// and return the first answer: which IP, when it was asked, and the topology.
/// A round's probes run concurrently, so a speaker that hangs until the
/// connect timeout delays nothing once another in its round answers; the next
/// round starts only when the whole round failed.
///
/// The probes run on detached threads rather than `std::thread::scope`, which
/// would wait for the slowest probe of the round before returning. A losing
/// probe finishes on its own within the SOAP client's timeouts and its answer
/// is dropped.
fn race_topology(
    candidates: &[IpAddr],
    probe: &TopologyProbe,
) -> Option<(IpAddr, Instant, ZoneGroupTopologyState)> {
    for round in candidates.chunks(TOPOLOGY_RACE_WIDTH) {
        let (answers, results) = std::sync::mpsc::channel();
        for &ip in round {
            let (answers, probe) = (answers.clone(), Arc::clone(probe));
            std::thread::spawn(move || {
                let observed = Instant::now();
                let _ = answers.send((ip, observed, probe(&ip.to_string())));
            });
        }
        // Hang up our own sender so the loop ends once every probe has sent.
        drop(answers);
        for (ip, observed, result) in results {
            match result {
                Ok(state) => return Some((ip, observed, state)),
                Err(e) => tracing::debug!(%ip, error = %e, "topology fetch failed"),
            }
        }
    }
    None
}

impl SonosSystem {
    /// Create a new SonosSystem with cache-first device discovery (sync)
    ///
    /// Discovery strategy:
    /// 1. Try loading cached devices from disk (~/.cache/sonos/cache.json)
    /// 2. If cache is fresh (< 24h), use cached devices
    /// 3. If cache is stale, run SSDP; fall back to stale cache if SSDP finds nothing
    /// 4. If no cache exists, run SSDP discovery
    /// 5. If no devices found anywhere, return `Err(SdkError::DiscoveryFailed)`
    pub fn new() -> Result<Self, SdkError> {
        let (devices, topology_ip) = match cache::load() {
            Some(cached) if !cache::is_stale(&cached) => {
                // Fresh cache — use directly
                (cached.devices, cached.topology_ip)
            }
            Some(cached) => {
                // Stale cache — try SSDP, fall back to stale data
                let fresh = sonos_discovery::get_with_timeout(Duration::from_secs(3));
                if fresh.is_empty() {
                    tracing::warn!(
                        cached_devices = cached.devices.len(),
                        "no speakers answered discovery; using the expired speaker cache"
                    );
                    (cached.devices, cached.topology_ip)
                } else {
                    mark_reachable(&fresh);
                    save_cache(&fresh, cached.topology_ip);
                    (fresh, cached.topology_ip)
                }
            }
            None => {
                // No cache — full SSDP discovery
                let fresh = sonos_discovery::get_with_timeout(Duration::from_secs(3));
                if fresh.is_empty() {
                    return Err(SdkError::DiscoveryFailed(
                        "no Sonos devices found on the network".to_string(),
                    ));
                }
                mark_reachable(&fresh);
                save_cache(&fresh, None);
                (fresh, None)
            }
        };

        Self::construct(devices, Discovery::Sdk, |system| {
            *system.topology_ip.lock().unwrap_or_else(|e| e.into_inner()) = topology_ip;
        })
    }

    /// Create a SonosSystem from known speaker IP addresses, for an
    /// application that finds speakers its own way.
    ///
    /// One reachable speaker is enough. Each address's device description is
    /// read from port 1400 (an address that does not answer within 3 seconds,
    /// or is not a Sonos speaker, is left out). Then one of them is asked for
    /// the household topology, and every member it lists that `ips` left out
    /// is looked up the same way.
    ///
    /// Never runs SSDP and never reads or writes the disk cache, so a speaker
    /// that misses both lookups stays missing: `speaker(name)` returns `None`
    /// for it, where a [`Self::new`] system would rerun SSDP. Build a new
    /// system to pick it up. IPv4 only, like SSDP discovery.
    ///
    /// Returns `Err(SdkError::DiscoveryFailed)` when no speaker is found, or
    /// only satellites and the hidden halves of stereo pairs are.
    ///
    /// ```no_run
    /// # use std::net::Ipv4Addr;
    /// # use sonos_sdk::SonosSystem;
    /// let system = SonosSystem::from_ips([Ipv4Addr::new(192, 168, 1, 20)])?;
    /// # Ok::<(), sonos_sdk::SdkError>(())
    /// ```
    pub fn from_ips(ips: impl IntoIterator<Item = Ipv4Addr>) -> Result<Self, SdkError> {
        let client = SonosClient::new();
        let probe: TopologyProbe =
            Arc::new(move |ip| sonos_api::services::zone_group_topology::state::poll(&client, ip));
        Self::from_ips_with(
            ips.into_iter().collect(),
            sonos_discovery::get_from_ips,
            probe,
        )
    }

    /// [`Self::from_ips`] with the device lookup and topology fetch passed in,
    /// so tests can run it without a network.
    fn from_ips_with(
        ips: Vec<Ipv4Addr>,
        lookup: impl Fn(Vec<Ipv4Addr>) -> Vec<Device>,
        probe: TopologyProbe,
    ) -> Result<Self, SdkError> {
        let mut devices = lookup(ips);
        mark_reachable(&devices);
        let ips = devices.iter().filter_map(|d| d.ip_address.parse().ok());
        let topology = race_topology(&topology_candidates(ips, None), &probe);

        if let Some((_, _, state)) = &topology {
            let known: HashSet<SpeakerId> = devices.iter().map(|d| SpeakerId::new(&d.id)).collect();
            let missing = sonos_state::decode_topology_event(state)
                .speaker_ips
                .into_iter()
                .filter(|(id, _)| !known.contains(id))
                .filter_map(|(_, ip)| match ip {
                    IpAddr::V4(ip) => Some(ip),
                    IpAddr::V6(_) => None,
                })
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                let found = lookup(missing);
                mark_reachable(&found);
                devices.extend(found);
            }
        }

        if devices.is_empty() {
            return Err(SdkError::DiscoveryFailed(
                "no Sonos speaker answered at the given addresses".to_string(),
            ));
        }
        // Hand construction the topology already fetched, rather than fetching
        // it again, or the failure, so it does not retry at once.
        let system = Self::construct(devices, Discovery::Caller, |system| match topology {
            Some((_, observed, state)) => system.apply_polled_topology(&state, observed),
            None => system.record_topology_failure(Instant::now()),
        })?;
        if system.speakers().is_empty() {
            return Err(SdkError::DiscoveryFailed(
                "only satellites or hidden stereo-pair speakers answered".to_string(),
            ));
        }
        Ok(system)
    }

    /// Create a SonosSystem from pre-discovered devices WITHOUT any network I/O.
    ///
    /// Runs the same construction sequence as the normal constructor, except
    /// that the topology *poll* is skipped and the system is marked [`Discovery::Offline`] so
    /// a lookup miss cannot trigger SSDP rediscovery. The topology-dependent
    /// steps still execute; with no topology they simply have nothing to do
    /// (the satellite set is empty, and no IPs have changed).
    ///
    /// Use [`Self::from_devices_offline_with_groups`] or
    /// [`Self::from_devices_offline_with_home_theaters`] to supply the topology
    /// the poll would have returned.
    ///
    /// Exists because the two network paths in the normal constructor
    /// (topology SOAP poll, rediscovery SSDP) dominate test wall time: each
    /// unreachable speaker IP costs the SOAP client's 1.5 s connect timeout
    /// (once per 30 s per IP, thanks to its unreachable-host memo), and a
    /// single lookup miss costs a 3s SSDP sweep. Tests that only exercise
    /// in-memory bookkeeping should pay none of that.
    ///
    /// Only available when the `test-support` feature is enabled (or when
    /// compiling this crate's own test harness).
    #[cfg(any(feature = "test-support", test))]
    pub fn from_devices_offline(devices: Vec<Device>) -> Result<Self, SdkError> {
        Self::construct(devices, Discovery::Offline, |_| {})
    }

    /// Construct offline, but inject the topology `ensure_topology` would have
    /// polled, so the post-topology construction steps still run.
    ///
    /// `seed` is called after the state manager exists and before the
    /// satellite-aware re-key, which is exactly the window `ensure_topology`
    /// occupies in production. It is the only way a test can exercise satellite
    /// filtering — the behavior is defined entirely by topology, and topology
    /// otherwise arrives only over the network.
    ///
    /// Tests go through [`Self::construct`] rather than poking the speaker map
    /// afterwards on purpose: filtering that runs in the wrong *order* is the
    /// entire bug, so a test that reproduces the steps itself could not detect
    /// the production sequence regressing.
    #[cfg(test)]
    fn from_devices_offline_with_topology(
        devices: Vec<Device>,
        seed: impl FnOnce(&Self),
    ) -> Result<Self, SdkError> {
        Self::construct(devices, Discovery::Offline, seed)
    }

    /// Construct offline with an explicit group topology.
    ///
    /// [`Self::with_groups`] only ever builds single-member groups, so without
    /// this a consumer could not test behaviour that depends on group size or
    /// coordinator identity.
    ///
    /// Takes the groups directly and applies them in the same window
    /// `ensure_topology` occupies in production, so the topology-dependent
    /// construction steps run in their real order.
    ///
    /// ```no_run
    /// # use sonos_sdk::SonosSystem;
    /// # use sonos_sdk::{GroupId, SpeakerId};
    /// # use sonos_sdk::sonos_discovery::Device;
    /// # fn f(devices: Vec<Device>) -> Result<(), sonos_sdk::SdkError> {
    /// let system = SonosSystem::from_devices_offline_with_groups(
    ///     devices,
    ///     vec![(
    ///         GroupId::new("RINCON_000:1"),
    ///         SpeakerId::new("RINCON_000"),
    ///         vec![SpeakerId::new("RINCON_000"), SpeakerId::new("RINCON_001")],
    ///     )],
    /// )?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Only available with the `test-support` feature.
    #[cfg(any(feature = "test-support", test))]
    pub fn from_devices_offline_with_groups(
        devices: Vec<Device>,
        groups: Vec<(sonos_state::GroupId, SpeakerId, Vec<SpeakerId>)>,
    ) -> Result<Self, SdkError> {
        Self::from_devices_offline_with_home_theaters(devices, groups, Vec::new())
    }

    /// Construct offline with an explicit group topology and home theater
    /// satellites, as [`Self::from_devices_offline_with_groups`] does for groups.
    ///
    /// `home_theaters` maps each main speaker to its satellites and their
    /// roles. Satellite devices should be in `devices` too, as discovery
    /// returns them; they are excluded from the speaker map exactly as in
    /// production and reported by [`Speaker::satellites()`].
    ///
    /// ```no_run
    /// # use sonos_sdk::{GroupId, SatelliteRole, SonosSystem, SpeakerId};
    /// # use sonos_sdk::sonos_discovery::Device;
    /// # fn f(devices: Vec<Device>) -> Result<(), sonos_sdk::SdkError> {
    /// let main = SpeakerId::new("RINCON_PLAYBAR");
    /// let system = SonosSystem::from_devices_offline_with_home_theaters(
    ///     devices,
    ///     vec![(GroupId::new("RINCON_PLAYBAR:1"), main.clone(), vec![main.clone()])],
    ///     vec![(main, vec![(SpeakerId::new("RINCON_SUB"), SatelliteRole::Sub)])],
    /// )?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Only available with the `test-support` feature.
    #[cfg(any(feature = "test-support", test))]
    pub fn from_devices_offline_with_home_theaters(
        devices: Vec<Device>,
        groups: Vec<(sonos_state::GroupId, SpeakerId, Vec<SpeakerId>)>,
        home_theaters: Vec<(SpeakerId, Vec<(SpeakerId, sonos_state::SatelliteRole)>)>,
    ) -> Result<Self, SdkError> {
        Self::construct(devices, Discovery::Offline, |system| {
            system.state_manager.set_home_theaters(
                home_theaters
                    .into_iter()
                    .map(|(main, sats)| {
                        let members = sats
                            .into_iter()
                            .map(|(id, role)| sonos_state::SatelliteMember::new(id, role))
                            .collect();
                        (main, members)
                    })
                    .collect(),
            );
            let infos: Vec<sonos_state::GroupInfo> = groups
                .into_iter()
                .map(|(id, coordinator, members)| {
                    sonos_state::GroupInfo::new(id, coordinator, members)
                })
                .collect();
            let topology = sonos_state::Topology::new(system.state_manager.speaker_infos(), infos);
            system.state_manager.initialize(topology);
        })
    }

    /// The single construction sequence: in-memory wiring, topology, then the
    /// steps that depend on topology.
    ///
    /// Production and the offline test constructors share this body so the
    /// *order* of the topology-dependent steps has exactly one definition.
    fn construct(
        devices: Vec<Device>,
        discovery: Discovery,
        seed: impl FnOnce(&Self),
    ) -> Result<Self, SdkError> {
        let system = Self::assemble(devices.clone(), discovery)?;

        // Runs before the topology fetch: `new()` supplies the IP that last
        // answered it, tests the topology it would have fetched.
        seed(&system);

        // Prefetch topology before any subscriptions can start.
        // This ensures group structure is known when the first AVTransport
        // events arrive, so PerCoordinator suppression/propagation works
        // from the very first event.
        // No-op when offline, or when `seed` already supplied groups.
        system.ensure_topology();

        // Re-key the speaker map now that satellites are known.
        system.rebuild_speakers_excluding_satellites(&devices)?;

        // Refresh Speaker handle IPs from state store (topology may have updated them)
        if let Ok(mut speakers) = system.speakers.write() {
            for speaker in speakers.values_mut() {
                if let Some(info) = system.state_manager.speaker_info(&speaker.id) {
                    speaker.ip = info.ip_address;
                }
            }
        }

        Ok(system)
    }

    /// Build the in-memory system: state manager, lazy event-init closure,
    /// API client and Speaker handles. Performs no network I/O.
    ///
    /// Every constructor except `with_speakers` reaches it through
    /// [`Self::construct`], so the Arc wiring below has exactly one definition.
    ///
    /// # Why the closure holds a `Weak<StateManager>`
    ///
    /// The closure below is *stored on the very `StateManager` it needs to call*
    /// (`set_event_init` puts it in a `OnceLock` on the manager). Capturing a
    /// strong `Arc<StateManager>` therefore closed a reference cycle: manager →
    /// `OnceLock<EventInitFn>` → closure → manager. Neither end could ever reach
    /// zero, so dropping a `SonosSystem` freed nothing — a measured
    /// `Arc::strong_count` of 2 after `drop(system)` where 1 was expected. Each
    /// construction permanently leaked the `StateManager`, its `StateStore`, the
    /// event-worker thread, the `SonosEventManager` with its tokio runtime, and
    /// the callback server's UDP/TCP socket.
    ///
    /// A `Weak` breaks the cycle without changing the happy path: while the
    /// system is alive the upgrade always succeeds, and the only way it can fail
    /// is a `watch()` racing teardown, where doing nothing is exactly right.
    fn assemble(devices: Vec<Device>, discovery: Discovery) -> Result<Self, SdkError> {
        // 1. Create shared state FIRST — no event manager yet (lazy init)
        let state_manager = Arc::new(StateManager::new());
        state_manager
            .add_devices(devices.clone())
            .map_err(SdkError::StateError)?;

        let api_client = SonosClient::new();

        // 2. Build init closure and store on StateManager (single source of truth)
        let init_fn: EventInitFn = {
            // `start_events` creates the event manager at most once, however many
            // first `watch()` calls race, so this closure needs no lock of its own.
            let weak_sm = Arc::downgrade(&state_manager);
            Arc::new(move || {
                // A failed upgrade means the SonosSystem is being torn down
                // while a watch() is in flight. There is nothing left to
                // start events for, so decline quietly rather than building
                // a runtime and a socket for a dead system.
                let Some(sm) = weak_sm.upgrade() else {
                    tracing::debug!("event manager init skipped: the SonosSystem has been dropped");
                    return;
                };
                // The StateManager owns the event manager; SonosSystem keeps
                // no handle to it.
                sm.start_events();
            })
        };
        state_manager.set_event_init(init_fn);
        crate::refresh::install(&state_manager, &api_client);

        // 3. Build speakers (init fn is on StateManager — no per-speaker threading needed).
        //
        // No topology has been fetched yet, so satellite identity is unknown and
        // every device is a candidate. `construct` rebuilds this map
        // once `ensure_topology` has run; the offline constructors have no
        // topology to consult and keep this provisional map as final.
        //
        // A home theater's satellites share its room name, so this pass sees
        // name collisions that the rebuild resolves; it reports them quietly.
        let speakers = Self::build_speakers(
            &devices,
            &HashSet::new(),
            &state_manager,
            &api_client,
            Collisions::Quiet,
        )?;

        // 4. Assemble struct from the SAME Arcs
        Ok(Self {
            state_manager,
            api_client,
            speakers: RwLock::new(speakers),
            last_rediscovery: AtomicU64::new(0),
            discovery,
            topology_failed_at: Mutex::new(None),
            topology_ip: Mutex::new(None),
        })
    }

    /// Create a test SonosSystem with named speakers and no network access.
    ///
    /// Builds an in-memory system with synthetic speaker data. No SSDP discovery,
    /// no event manager socket binding, no cache reads. Speakers get sequential
    /// IPs starting at `192.168.1.100`.
    ///
    /// Only available when the `test-support` feature is enabled.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let system = SonosSystem::with_speakers(&["Kitchen", "Bedroom"]);
    /// assert_eq!(system.speakers().len(), 2);
    /// assert!(system.speaker("Kitchen").is_some());
    /// ```
    #[cfg(feature = "test-support")]
    pub fn with_speakers(names: &[&str]) -> Self {
        let devices: Vec<Device> = names
            .iter()
            .enumerate()
            .map(|(i, name)| Device {
                id: format!("RINCON_{i:03}"),
                name: name.to_string(),
                room_name: name.to_string(),
                ip_address: format!("192.168.1.{}", 100 + i),
                port: 1400,
                model_name: "Sonos One".to_string(),
            })
            .collect();

        let state_manager = Arc::new(StateManager::new());

        state_manager
            .add_devices(devices.clone())
            .expect("add_devices should not fail with valid test data");

        let api_client = SonosClient::new();
        let speakers = Self::build_speakers(
            &devices,
            &HashSet::new(),
            &state_manager,
            &api_client,
            Collisions::Warn,
        )
        .expect("build_speakers should not fail with valid test data");

        Self {
            state_manager,
            api_client,
            speakers: RwLock::new(speakers),
            last_rediscovery: AtomicU64::new(0),
            discovery: Discovery::Offline,
            topology_failed_at: Mutex::new(None),
            topology_ip: Mutex::new(None),
        }
    }

    /// Create a test SonosSystem with speakers AND group topology.
    ///
    /// Each speaker gets a standalone group (coordinator = self, members = `[self]`).
    /// This makes `system.groups()` and `system.group("name")` work in tests.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let system = SonosSystem::with_groups(&["Kitchen", "Bedroom"]);
    /// assert_eq!(system.groups().len(), 2);
    /// assert!(system.group("Kitchen").is_some());
    /// ```
    #[cfg(feature = "test-support")]
    pub fn with_groups(names: &[&str]) -> Self {
        let system = Self::with_speakers(names);

        let groups: Vec<GroupInfo> = names
            .iter()
            .enumerate()
            .map(|(i, _name)| {
                let speaker_id = SpeakerId::new(format!("RINCON_{i:03}"));
                let group_id = GroupId::new(format!("RINCON_{i:03}:1"));
                GroupInfo::new(group_id, speaker_id.clone(), vec![speaker_id])
            })
            .collect();

        let topology = Topology::new(system.state_manager.speaker_infos(), groups);
        system.state_manager.initialize(topology);

        system
    }

    /// Re-key the name-keyed speaker map with satellite devices excluded.
    ///
    /// Satellite identity comes from topology, which is only available *after*
    /// `ensure_topology()`; the map key comes from the device list, which is
    /// available from the start. This method is the one place both facts are
    /// known, so it is where the map can first be built correctly — which is why
    /// it rebuilds from `devices` instead of filtering the provisional map.
    ///
    /// Filtering the provisional map in place was the bug. A bonded home theater
    /// is one visible coordinator plus N invisible satellites, all reporting the
    /// same `room_name`, so all of them hash to one key and only one survives
    /// insertion. When the survivor was a satellite, the filter then deleted it
    /// and the whole room disappeared — the controllable coordinator having
    /// already been overwritten. Rebuilding with satellites skipped up front
    /// means the coordinator is the only candidate for the key.
    ///
    /// Runs even when no satellites are known (the offline constructors, or a
    /// household without a home theater): the map comes out the same, and this
    /// is the pass that reports a name collision between two visible speakers,
    /// which the provisional pass keeps quiet because satellites cause them.
    fn rebuild_speakers_excluding_satellites(&self, devices: &[Device]) -> Result<(), SdkError> {
        let satellite_ids = hidden_speaker_ids(&self.state_manager);

        let rebuilt = Self::build_speakers(
            devices,
            &satellite_ids,
            &self.state_manager,
            &self.api_client,
            self.collisions(),
        )?;
        if let Ok(mut speakers) = self.speakers.write() {
            *speakers = rebuilt;
        }
        if !satellite_ids.is_empty() {
            tracing::debug!(
                satellites = satellite_ids.len(),
                "excluded satellites and hidden stereo-pair speakers from the speaker map"
            );
        }
        Ok(())
    }

    /// How a speaker-map rebuild should report a name collision.
    ///
    /// Only once topology is known are satellites excluded, so only then is a
    /// collision between two visible speakers. When no speaker answered the
    /// topology fetch (off the home network, say), every home theater still
    /// collides with its own satellites, and warning would repeat the bug the
    /// provisional pass avoids. Offline systems are handed their topology, so
    /// it counts as known.
    fn collisions(&self) -> Collisions {
        if self.discovery == Discovery::Offline || self.state_manager.group_count() > 0 {
            Collisions::Warn
        } else {
            Collisions::Quiet
        }
    }

    /// Build the name-keyed Speaker map from a list of devices.
    ///
    /// `satellite_ids` are the devices the Sonos app hides (see
    /// [`hidden_speaker_ids`]): home-theater surrounds and subs, and the
    /// second speaker of a stereo pair. They are skipped **before** insertion,
    /// not filtered afterwards, because insertion is what collides: every device
    /// in a bonded set reports the same `room_name`, so all of them produce the
    /// same map key. Filtering after the fact can only inspect whichever device
    /// happened to win that collision, and if the winner was a satellite the
    /// entire room is deleted along with it. Skipping first guarantees the
    /// visible coordinator — the one that accepts playback and volume commands —
    /// is the device that reaches the map.
    ///
    /// Pass an empty set when satellite identity is not yet known; every device
    /// is then a candidate, which is the pre-topology status quo.
    ///
    /// Two *genuinely visible* devices sharing a room name remain a real
    /// conflict. Sonos itself prevents this in the app, so it means unusual
    /// state (a rename mid-discovery, a stale cache entry for a replaced unit).
    /// Rather than silently discarding one, both are kept: the first-seen device
    /// holds the plain room name and later ones are suffixed with their speaker
    /// ID, so `speaker("Basement")` stays stable and
    /// `speaker("Basement (RINCON_2)")` reaches the other. Nothing is lost, and
    /// `speakers()` / `speaker_by_id()` see the true device count.
    fn build_speakers(
        devices: &[Device],
        satellite_ids: &HashSet<SpeakerId>,
        state_manager: &Arc<StateManager>,
        api_client: &SonosClient,
        collisions: Collisions,
    ) -> Result<HashMap<String, Speaker>, SdkError> {
        let mut speakers = HashMap::new();
        for device in devices {
            let speaker_id = SpeakerId::new(&device.id);

            // Skip satellites before they can claim the name key.
            if satellite_ids.contains(&speaker_id) {
                tracing::debug!(
                    "skipping satellite speaker {} in room \"{}\"",
                    device.id,
                    display_name(device)
                );
                continue;
            }

            let ip = device
                .ip_address
                .parse()
                .map_err(|_| SdkError::InvalidIpAddress)?;

            let base_name = display_name(device);
            let key = if speakers.contains_key(&base_name) {
                let disambiguated = format!("{base_name} ({})", device.id);
                match collisions {
                    Collisions::Warn => tracing::warn!(
                        "two visible speakers report the name \"{}\"; registering the second as \"{}\"",
                        base_name,
                        disambiguated
                    ),
                    Collisions::Quiet => tracing::debug!(
                        "\"{}\" reported by more than one device before satellites are known; \
                         provisionally registering \"{}\"",
                        base_name,
                        disambiguated
                    ),
                }
                disambiguated
            } else {
                base_name
            };

            let speaker = Speaker::new(
                speaker_id,
                key.clone(),
                ip,
                device.model_name.clone(),
                Arc::clone(state_manager),
                api_client.clone(),
            );

            speakers.insert(key, speaker);
        }
        Ok(speakers)
    }

    /// Get speaker by name (sync)
    ///
    /// Matches the speaker's current room name when the store has one (see
    /// [`Speaker::room_name`]). The topology read at startup supplies it, and
    /// a topology event or fetch updates it, so a lookup follows a rename even
    /// when the discovery cache is stale. Otherwise it matches the name the
    /// speaker was discovered under, which still finds a renamed speaker by
    /// its old name until the next rediscovery.
    ///
    /// If neither matches, a [`Self::new`] system runs an SSDP rediscovery
    /// (rate-limited to once per 30s) before returning `None`. A
    /// [`Self::from_ips`] system returns `None` at once.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let kitchen = sonos.speaker("Kitchen").unwrap();
    /// kitchen.play()?;
    /// ```
    pub fn speaker(&self, name: &str) -> Option<Speaker> {
        {
            let speakers = self.speakers.read().ok()?;
            if let Some(speaker) = find_speaker_by_name(&speakers, name) {
                return Some(speaker);
            }
        }
        // Not found — try rediscovery (cooldown-limited)
        self.try_rediscover(name);
        let speakers = self.speakers.read().ok()?;
        find_speaker_by_name(&speakers, name)
    }

    /// Run SSDP rediscovery with cooldown. Updates internal speaker map and cache.
    ///
    /// Runs only for [`Discovery::Sdk`]: test constructors must never cost a
    /// 3s SSDP sweep, and a `from_ips()` system's speakers are the caller's.
    fn try_rediscover(&self, name: &str) {
        if self.discovery != Discovery::Sdk {
            return;
        }

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let last = self.last_rediscovery.load(Ordering::Relaxed);
        if last > 0 && now - last < REDISCOVERY_COOLDOWN_SECS {
            return; // Cooldown period not elapsed
        }
        self.last_rediscovery.store(now, Ordering::Relaxed);

        // 1. SSDP runs WITHOUT holding any lock (3s)
        tracing::info!(name, "speaker not found, rediscovering");
        let devices = sonos_discovery::get_with_timeout(Duration::from_secs(3));
        if devices.is_empty() {
            tracing::debug!(
                name,
                "rediscovery found no speakers; keeping the current map"
            );
            return;
        }

        mark_reachable(&devices);

        // 2. Register devices with state manager (required for property tracking)
        if let Err(e) = self.state_manager.add_devices(devices.clone()) {
            tracing::warn!(error = %e, "could not register rediscovered speakers");
            return;
        }

        // 3. Build new Speaker handles (no lock needed).
        //
        // Satellites must be excluded here too: this map *replaces* the one
        // built at construction, so rebuilding without the exclusion would
        // resurrect every filtered surround and re-lose its room to the name
        // collision. Any topology already fetched is reused; before the first
        // fetch the set is empty, which is the same state construction starts in.
        let satellite_ids = hidden_speaker_ids(&self.state_manager);
        let new_speakers = match Self::build_speakers(
            &devices,
            &satellite_ids,
            &self.state_manager,
            &self.api_client,
            self.collisions(),
        ) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "could not build speakers from rediscovery");
                return;
            }
        };

        // 4. Acquire write lock BRIEFLY for map swap only
        if let Ok(mut map) = self.speakers.write() {
            *map = new_speakers;
        }

        // 5. Save cache (non-fatal on failure)
        let topology_ip = *self.topology_ip.lock().unwrap_or_else(|e| e.into_inner());
        save_cache(&devices, topology_ip);
    }

    /// Get all speakers (sync)
    pub fn speakers(&self) -> Vec<Speaker> {
        self.speakers
            .read()
            .map(|s| s.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Get speaker by ID (sync)
    pub fn speaker_by_id(&self, speaker_id: &SpeakerId) -> Option<Speaker> {
        let speakers = self.speakers.read().ok()?;
        speakers.values().find(|s| s.id == *speaker_id).cloned()
    }

    /// Get all speaker names (sync)
    pub fn speaker_names(&self) -> Vec<String> {
        self.speakers
            .read()
            .map(|s| s.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The household's alarms
    ///
    /// Alarms belong to the household, not to a speaker: every speaker reports
    /// the same list, so the handle reads and subscribes through one of them
    /// (the speaker with the lowest id, so every call picks the same one) and
    /// `get()` returns the household's one copy. `None` when the system has no
    /// speakers.
    ///
    /// Events never carry the list, only that it changed. A watch fetches it
    /// when it starts and again each time an alarm is created, changed or
    /// deleted, on any speaker or in the Sonos app. The handle has no
    /// `set()`: [`Self::create_alarm`], [`Self::update_alarm`],
    /// [`Self::delete_alarm`] and [`Self::set_alarm_enabled`] change alarms.
    ///
    /// ```rust,ignore
    /// let alarms = system.alarms().expect("a speaker").watch()?;
    /// for event in system.iter() {
    ///     if let PropertyChange::Alarms(alarms) = &event.change {
    ///         for alarm in alarms.iter() {
    ///             println!("{} {} on {}", alarm.start_time, alarm.recurrence, alarm.room);
    ///         }
    ///     }
    /// }
    /// ```
    pub fn alarms(&self) -> Option<AlarmsHandle> {
        self.household_context().map(PropertyHandle::new)
    }

    /// Add an alarm to the household, returning the id Sonos gave it
    ///
    /// Every field of `alarm` but `id` is sent. A `play_mode` of `None` is
    /// sent as `NORMAL`. The alarm is checked before anything is sent:
    /// `start_time` and `duration` must be `hh:mm:ss`, `volume` 0-100, and
    /// `recurrence` one Sonos accepts (not [`Recurrence::Other`] holding
    /// anything else), or this returns [`SdkError::ValidationFailed`].
    ///
    /// The SDK does not write the new list itself: Sonos bumps the
    /// household's `AlarmListVersion`, and a watched [`Self::alarms`]
    /// fetches the list again when that event arrives. Unwatched,
    /// `alarms().fetch()` reads it.
    ///
    /// ```rust,ignore
    /// let mut alarm = Alarm::new(0, kitchen.id.clone());
    /// alarm.start_time = "07:00:00".into();
    /// alarm.duration = "01:00:00".into();
    /// alarm.recurrence = Recurrence::Weekdays;
    /// alarm.enabled = true;
    /// alarm.program_uri = "x-rincon-buzzer:0".into(); // the Sonos chime
    /// alarm.volume = 20;
    /// let id = system.create_alarm(&alarm)?;
    /// ```
    ///
    /// [`Recurrence::Other`]: sonos_state::Recurrence::Other
    pub fn create_alarm(&self, alarm: &Alarm) -> Result<u32, SdkError> {
        let op = alarm_clock::create_alarm(alarm_settings(alarm)).build()?;
        Ok(self.household_exec(op)?.assigned_id)
    }

    /// Replace every setting of the alarm with `alarm.id` with `alarm`'s
    ///
    /// Checked like [`Self::create_alarm`] before anything is sent. Start
    /// from an alarm read from [`Self::alarms`] so the fields you do not
    /// change keep their values. Like every alarm write, the list refreshes
    /// through `AlarmListVersion`, not here.
    pub fn update_alarm(&self, alarm: &Alarm) -> Result<(), SdkError> {
        let op = alarm_clock::update_alarm(alarm.id, alarm_settings(alarm)).build()?;
        self.household_exec(op)
    }

    /// Delete the alarm with this id
    ///
    /// Like every alarm write, the list refreshes through
    /// `AlarmListVersion`, not here.
    pub fn delete_alarm(&self, id: u32) -> Result<(), SdkError> {
        self.household_exec(alarm_clock::destroy_alarm(id).build()?)
    }

    /// Switch the alarm with this id on or off, keeping its other settings
    ///
    /// `UpdateAlarm` replaces every setting, so this first reads the
    /// household's alarms afresh (`ListAlarms`, which also updates
    /// [`Self::alarms`]' `get()`), then sends the alarm back with only
    /// `enabled` changed. [`SdkError::InvalidOperation`] if no alarm has
    /// this id.
    pub fn set_alarm_enabled(&self, id: u32, enabled: bool) -> Result<(), SdkError> {
        let alarms = self.alarms().ok_or_else(no_speakers)?.fetch()?;
        self.update_alarm(&with_enabled(&alarms, id, enabled)?)
    }

    /// Run an AlarmClock operation on the speaker [`Self::alarms`] uses.
    fn household_exec<Op: UPnPOperation>(
        &self,
        op: ComposableOperation<Op>,
    ) -> Result<Op::Response, SdkError> {
        let context = self.household_context().ok_or_else(no_speakers)?;
        self.api_client
            .execute_enhanced(&context.speaker_ip.to_string(), op)
            .map_err(SdkError::ApiError)
    }

    /// The household's Sonos favorites
    ///
    /// Favorites belong to the household, like [`Self::alarms`]: the handle
    /// reads and subscribes through the speaker with the lowest id, and
    /// `get()` returns the household's one copy. `None` when the system has no
    /// speakers.
    ///
    /// Events never carry the list, only that it changed. A watch reads it
    /// (`Browse` of `FV:2`) when it starts and again each time a favorite is
    /// added, changed or removed, on any speaker or in the Sonos app.
    /// Read-only: the handle has no `set()`.
    ///
    /// ```rust,ignore
    /// let favorites = system.favorites().expect("a speaker").watch()?;
    /// for event in system.iter() {
    ///     if let PropertyChange::Favorites(favorites) = &event.change {
    ///         for favorite in favorites.iter() {
    ///             println!("{} ({:?})", favorite.title, favorite.description);
    ///         }
    ///     }
    /// }
    /// ```
    pub fn favorites(&self) -> Option<FavoritesHandle> {
        self.household_context().map(PropertyHandle::new)
    }

    /// The household's Sonos playlists (saved queues)
    ///
    /// Playlists belong to the household, like [`Self::favorites`]: the
    /// handle reads and subscribes through the speaker with the lowest id,
    /// and `get()` returns the household's one copy. `None` when the system
    /// has no speakers.
    ///
    /// Events never carry the list, only that it changed. A watch reads it
    /// (`Browse` of `SQ:`) when it starts and again each time a playlist is
    /// saved, edited or deleted, on any speaker or in the Sonos app.
    /// Read-only: the handle has no `set()`.
    ///
    /// ```rust,ignore
    /// let playlists = system.playlists().expect("a speaker").watch()?;
    /// for event in system.iter() {
    ///     if let PropertyChange::Playlists(playlists) = &event.change {
    ///         for playlist in playlists.iter() {
    ///             println!("{} {}", playlist.id, playlist.title);
    ///         }
    ///     }
    /// }
    /// ```
    pub fn playlists(&self) -> Option<PlaylistsHandle> {
        self.household_context().map(PropertyHandle::new)
    }

    /// The firmware update Sonos offers the household
    ///
    /// Every speaker reports the same update, so, like [`Self::alarms`], the
    /// handle subscribes through the speaker with the lowest id and `get()`
    /// returns the household's one copy. `None` when the system has no
    /// speakers.
    ///
    /// Event-only: no read-only action returns it (`CheckForUpdate` asks
    /// Sonos to check, so the SDK never calls it), so the handle has no
    /// `fetch()`. `get()` is `None` until a ZoneGroupTopology NOTIFY arrives:
    /// the first one after `watch()`, or one from any other watch that
    /// subscribes to the topology. Compare it with a speaker's
    /// `software_version` to see whether that speaker is behind. Read-only:
    /// the SDK never starts an update.
    ///
    /// ```rust,ignore
    /// let update = system.software_update().expect("a speaker").watch()?;
    /// for event in system.iter() {
    ///     if let PropertyChange::SoftwareUpdate(update) = &event.change {
    ///         for speaker in system.speakers() {
    ///             if let Some(version) = speaker.software_version.get() {
    ///                 if update.is_newer_than(&version) {
    ///                     println!("{} can update to {:?}", speaker.name, update.available);
    ///                 }
    ///             }
    ///         }
    ///     }
    /// }
    /// ```
    pub fn software_update(&self) -> Option<SoftwareUpdateHandle> {
        self.household_context().map(PropertyHandle::new)
    }

    /// The speaker a household-wide property reads and subscribes through:
    /// the one with the lowest id, so every handle picks the same one and
    /// repeated watches share one subscription.
    fn household_context(&self) -> Option<Arc<SpeakerContext>> {
        let speakers = self.speakers.read().ok()?;
        let speaker = speakers
            .values()
            .min_by(|a, b| a.id.as_str().cmp(b.id.as_str()))?;
        Some(SpeakerContext::new(
            speaker.id.clone(),
            speaker.ip,
            Arc::clone(&self.state_manager),
            self.api_client.clone(),
        ))
    }

    /// Get the state manager for advanced usage
    pub fn state_manager(&self) -> &Arc<StateManager> {
        &self.state_manager
    }

    /// A non-owning handle to the internal `StateManager`, for leak assertions.
    ///
    /// Exists so a test can outlive the system and check that dropping it
    /// actually freed the manager. `state_manager()` cannot do that job: it
    /// borrows from `&self`, so nothing observable survives the drop, and
    /// cloning the `Arc` first would itself keep the manager alive. A `Weak`
    /// is the only handle that answers "was this really released?".
    #[cfg(test)]
    fn state_manager_weak(&self) -> std::sync::Weak<StateManager> {
        Arc::downgrade(&self.state_manager)
    }

    /// Get a blocking iterator over property change events
    ///
    /// Only emits events for properties that have been `watch()`ed.
    ///
    /// Each call returns an **independent** iterator, and every iterator
    /// receives every event. Two event loops — say a UI thread and a logger —
    /// therefore both see the whole stream instead of splitting it between them.
    ///
    /// An iterator only receives events emitted *after* it was created, so take
    /// it before the writes you want to observe. For current state rather than
    /// changes, use `speaker.volume.get()` and friends.
    ///
    /// Each iterator owns an unbounded queue: a slow consumer never loses an
    /// event and never blocks a fast one, but one that never drains will grow.
    /// Drop iterators you no longer read.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // First, watch some properties
    /// speaker.volume.watch()?;
    /// speaker.playback_state.watch()?;
    ///
    /// // Then iterate over changes (blocking). Each event carries the new
    /// // value, so draining a backlog shows every value the property passed
    /// // through rather than the latest one repeated.
    /// for event in system.iter() {
    ///     match &event.change {
    ///         PropertyChange::Volume(v) => println!("volume -> {}%", v.value()),
    ///         other => println!("{} changed on {}", other.key(), event.speaker_id),
    ///     }
    /// }
    /// ```
    pub fn iter(&self) -> sonos_state::ChangeIterator {
        self.state_manager.iter()
    }

    // ========================================================================
    // Topology Fetch
    // ========================================================================

    /// Apply a topology `ensure_topology` polled at `observed`: speaker IPs,
    /// groups, home theaters and each member's room name, software version and
    /// bonded set.
    ///
    /// The per-member values are stored as a fetch, so
    /// [`Self::speaker`] follows a rename from the first lookup and `get()`
    /// has a value without waiting for a watch, and any later NOTIFY outranks
    /// them.
    fn apply_polled_topology(&self, topology_state: &ZoneGroupTopologyState, observed: Instant) {
        let topology_changes = sonos_state::decode_topology_event(topology_state);

        // Apply IP updates from topology before initializing groups
        for (speaker_id, new_ip) in &topology_changes.speaker_ips {
            self.state_manager.update_speaker_ip(speaker_id, *new_ip);
        }

        // Build topology with existing speaker data and freshly fetched groups
        let topology = Topology::new(self.state_manager.speaker_infos(), topology_changes.groups);
        self.state_manager.initialize(topology);

        // Store each main speaker's satellites; their IDs drive the
        // speaker-map filtering in `construct`.
        self.state_manager
            .set_home_theaters(topology_changes.home_theaters);
        self.state_manager
            .set_invisible_members(topology_changes.invisible_members);

        let stamp = WriteStamp::observed_at(ChangeSource::Fetch, observed);
        for (speaker_id, name) in topology_changes.room_names {
            self.state_manager
                .set_property_stamped(&speaker_id, name, stamp);
        }
        for (speaker_id, version) in topology_changes.software_versions {
            self.state_manager
                .set_property_stamped(&speaker_id, version, stamp);
        }
        for (speaker_id, set) in topology_changes.bonded_sets {
            self.state_manager
                .set_property_stamped(&speaker_id, set, stamp);
        }
        for (coordinator_id, name) in topology_changes.group_names {
            if let Some(group) = self.state_manager.get_group_for_speaker(&coordinator_id) {
                self.state_manager
                    .set_group_property_stamped(&group.id, name, stamp);
            }
        }
    }

    /// Ensure group topology has been fetched.
    ///
    /// Asks the known speakers in the order [`topology_candidates`] gives
    /// (the IP that last answered first), [`TOPOLOGY_RACE_WIDTH`] at a time,
    /// until one responds. Topology data is identical from any speaker, so
    /// first success wins. Also refreshes speaker IPs and records satellite
    /// IDs from the topology. When the IP that answered is not the one the
    /// disk cache remembers, the cache is updated so the next run asks it first.
    ///
    /// When no speaker answers, calls return at once for the next
    /// [`TOPOLOGY_RETRY_BACKOFF`] instead of walking every IP again.
    ///
    /// No-op for offline systems (test constructors), which supply topology
    /// directly via `state_manager.initialize()` instead of polling speakers.
    fn ensure_topology(&self) {
        let client = self.api_client.clone();
        let probe: TopologyProbe =
            Arc::new(move |ip| sonos_api::services::zone_group_topology::state::poll(&client, ip));
        if let Some(ip) = self.ensure_topology_with(probe) {
            if let Err(e) = cache::save_topology_ip(ip) {
                tracing::debug!(error = %e, "could not remember the topology IP in the cache");
            }
        }
    }

    /// [`Self::ensure_topology`] with the per-speaker fetch passed in, so tests
    /// can count, delay and fail fetches without a network. Writes no cache:
    /// for a [`Discovery::Sdk`] system it returns the IP that answered when that
    /// differs from the remembered one, for the caller to persist.
    fn ensure_topology_with(&self, probe: TopologyProbe) -> Option<IpAddr> {
        if self.discovery == Discovery::Offline || self.state_manager.group_count() > 0 {
            return None;
        }
        if self
            .topology_failed_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|at| at.elapsed() < TOPOLOGY_RETRY_BACKOFF)
        {
            return None;
        }

        let last_answered = *self.topology_ip.lock().unwrap_or_else(|e| e.into_inner());
        let candidates = {
            let speakers = self.speakers.read().ok()?;
            topology_candidates(speakers.values().map(|s| s.ip), last_answered)
        };

        if let Some((ip, observed, state)) = race_topology(&candidates, &probe) {
            self.apply_polled_topology(&state, observed);
            tracing::debug!(
                %ip,
                groups = self.state_manager.group_count(),
                "fetched zone group topology"
            );
            let mut remembered = self.topology_ip.lock().unwrap_or_else(|e| e.into_inner());
            if *remembered == Some(ip) {
                return None;
            }
            *remembered = Some(ip);
            // Only `new()`'s cache records it.
            return (self.discovery == Discovery::Sdk).then_some(ip);
        }

        self.record_topology_failure(Instant::now());
        // Every speaker being unreachable (off the home network, say) is not
        // the SDK's to report: whatever the caller does next fails with its own
        // error, and a warn here would print on every such command.
        tracing::debug!(
            tried = candidates.len(),
            retry_in = ?TOPOLOGY_RETRY_BACKOFF,
            "no speaker returned zone group topology; groups are unknown"
        );
        None
    }

    fn record_topology_failure(&self, at: Instant) {
        *self
            .topology_failed_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(at);
    }

    // ========================================================================
    // Group Methods
    // ========================================================================

    /// Get all current groups (sync)
    ///
    /// Returns all groups in the system. Every speaker is always in a group,
    /// so a single speaker forms a group of one.
    ///
    /// The order is deterministic: largest group first (by member count), then
    /// by coordinator name, then by group ID. Groups are stored in a hash map,
    /// so without this the order would change between calls and processes.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// for group in system.groups() {
    ///     println!("Group: {} ({} members)", group.id, group.member_count());
    ///     if let Some(coordinator) = group.coordinator() {
    ///         println!("  Coordinator: {}", coordinator.name);
    ///     }
    /// }
    /// ```
    pub fn groups(&self) -> Vec<Group> {
        self.ensure_topology();
        let mut groups: Vec<Group> = self
            .state_manager
            .groups()
            .into_iter()
            .filter_map(|info| {
                Group::from_info(
                    info,
                    Arc::clone(&self.state_manager),
                    self.api_client.clone(),
                )
            })
            .collect();
        groups.sort_by_cached_key(|group| {
            let coordinator_name = self
                .state_manager
                .speaker_info(&group.coordinator_id())
                .map(|info| info.name);
            (
                std::cmp::Reverse(group.member_count()),
                coordinator_name,
                group.id.as_str().to_owned(),
            )
        });
        groups
    }

    /// Get a specific group by ID (sync)
    ///
    /// Returns `None` if no group with that ID exists.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if let Some(group) = system.group_by_id(&group_id) {
    ///     println!("Found group with {} members", group.member_count());
    /// }
    /// ```
    pub fn group_by_id(&self, group_id: &GroupId) -> Option<Group> {
        self.ensure_topology();
        let info = self.state_manager.get_group(group_id)?;
        Group::from_info(
            info,
            Arc::clone(&self.state_manager),
            self.api_client.clone(),
        )
    }

    /// Get the group a speaker belongs to (sync)
    ///
    /// Returns `None` if the speaker is not found or has no group.
    /// Since all speakers are always in a group, this typically only returns
    /// `None` if the speaker ID is invalid.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if let Some(speaker) = system.speaker("Living Room") {
    ///     if let Some(group) = system.group_for_speaker(&speaker.id) {
    ///         println!("{} is in a group with {} speakers",
    ///             speaker.name, group.member_count());
    ///     }
    /// }
    /// ```
    pub fn group_for_speaker(&self, speaker_id: &SpeakerId) -> Option<Group> {
        self.ensure_topology();
        let info = self.state_manager.get_group_for_speaker(speaker_id)?;
        Group::from_info(
            info,
            Arc::clone(&self.state_manager),
            self.api_client.clone(),
        )
    }

    /// Get a group by its coordinator speaker name (sync)
    ///
    /// Sonos groups don't have independent names — they are identified by the
    /// coordinator speaker's room name ([`Group::name`] is that name plus
    /// `+ N`). Like [`Self::speaker`], this first matches the coordinator's
    /// current room name (see [`Speaker::room_name`]) when exactly one
    /// coordinator has it, so it follows a rename. Otherwise it matches the
    /// name the coordinator was discovered under.
    ///
    /// Returns `None` if no group's coordinator matches the given name.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if let Some(group) = system.group("Living Room") {
    ///     println!("Found group with {} members", group.member_count());
    /// }
    /// ```
    pub fn group(&self, name: &str) -> Option<Group> {
        self.ensure_topology();
        let groups = self.state_manager.groups();
        let mut live = groups.iter().filter(|info| {
            self.state_manager
                .get_property::<RoomName>(&info.coordinator_id)
                .is_some_and(|room| room.as_str().eq_ignore_ascii_case(name))
        });
        let unique_live = match (live.next(), live.next()) {
            (Some(info), None) => Some(info),
            _ => None,
        };
        unique_live
            .or_else(|| {
                groups.iter().find(|info| {
                    self.state_manager
                        .speaker_info(&info.coordinator_id)
                        .is_some_and(|si| si.name.eq_ignore_ascii_case(name))
                })
            })
            .cloned()
            .and_then(|info| {
                Group::from_info(
                    info,
                    Arc::clone(&self.state_manager),
                    self.api_client.clone(),
                )
            })
    }

    /// Create a new group with the specified coordinator and members
    ///
    /// Adds each member speaker to the coordinator's current group.
    /// Attempts every speaker even if some fail, returning per-speaker results.
    /// After calling this, re-fetch groups via `groups()` to see the updated topology.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let living_room = system.speaker("Living Room").unwrap();
    /// let kitchen = system.speaker("Kitchen").unwrap();
    /// let bedroom = system.speaker("Bedroom").unwrap();
    ///
    /// let result = system.create_group(&living_room, &[&kitchen, &bedroom])?;
    /// if !result.is_success() {
    ///     for (id, err) in &result.failed {
    ///         eprintln!("Failed to add {}: {}", id, err);
    ///     }
    /// }
    /// ```
    pub fn create_group(
        &self,
        coordinator: &Speaker,
        members: &[&Speaker],
    ) -> Result<crate::group::GroupChangeResult, SdkError> {
        let coord_group = self
            .group_for_speaker(&coordinator.id)
            .ok_or_else(|| SdkError::SpeakerNotFound(coordinator.id.as_str().to_string()))?;

        let mut succeeded = Vec::new();
        let mut failed = Vec::new();

        for member in members {
            match coord_group.add_speaker(member) {
                Ok(()) => succeeded.push(member.id.clone()),
                Err(e) => failed.push((member.id.clone(), e)),
            }
        }

        Ok(crate::group::GroupChangeResult { succeeded, failed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_ips_without_a_speaker_fails() {
        assert!(matches!(
            SonosSystem::from_ips([]),
            Err(SdkError::DiscoveryFailed(_))
        ));
    }
    use sonos_state::GroupInfo;

    /// Create a test SonosSystem with the given devices.
    ///
    /// Uses the offline constructor: no topology SOAP poll, no SSDP
    /// rediscovery. Tests below supply topology explicitly via
    /// `state_manager.initialize()`, which is what the online path would have
    /// fetched anyway.
    fn create_test_system(devices: Vec<Device>) -> Result<SonosSystem, SdkError> {
        SonosSystem::from_devices_offline(devices)
    }

    fn device(id: &str, name: &str, ip: &str) -> Device {
        Device {
            id: id.to_string(),
            name: name.to_string(),
            room_name: name.to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }
    }

    #[test]
    fn test_alarms_read_through_the_lowest_id_speaker() {
        use sonos_state::{Alarm, Alarms};

        let system = create_test_system(vec![
            device("RINCON_222", "Office", "192.0.2.22"),
            device("RINCON_111", "Kitchen", "192.0.2.11"),
            device("RINCON_333", "Bedroom", "192.0.2.33"),
        ])
        .unwrap();
        let alarms = system.alarms().unwrap();
        assert_eq!(alarms.speaker_id(), &SpeakerId::new("RINCON_111"));

        // Whichever speaker reported the list, the household has one copy.
        let list = Alarms::new(vec![Alarm::new(4, SpeakerId::new("RINCON_333"))]);
        system
            .state_manager()
            .set_property(&SpeakerId::new("RINCON_333"), list.clone());
        assert_eq!(alarms.get(), Some(list));
    }

    #[test]
    fn test_favorites_read_through_the_lowest_id_speaker() {
        use sonos_state::{Favorite, Favorites};

        let system = create_test_system(vec![
            device("RINCON_222", "Office", "192.0.2.22"),
            device("RINCON_111", "Kitchen", "192.0.2.11"),
        ])
        .unwrap();
        let favorites = system.favorites().unwrap();
        assert_eq!(favorites.speaker_id(), &SpeakerId::new("RINCON_111"));

        let list = Favorites::new(vec![Favorite::new("FV:2/1", "Jazz 24")]);
        system
            .state_manager()
            .set_property(&SpeakerId::new("RINCON_222"), list.clone());
        assert_eq!(favorites.get(), Some(list));
    }

    #[test]
    fn test_playlists_read_through_the_lowest_id_speaker() {
        use sonos_state::{Playlist, Playlists};

        let system = create_test_system(vec![
            device("RINCON_222", "Office", "192.0.2.22"),
            device("RINCON_111", "Kitchen", "192.0.2.11"),
        ])
        .unwrap();
        let playlists = system.playlists().unwrap();
        assert_eq!(playlists.speaker_id(), &SpeakerId::new("RINCON_111"));

        let list = Playlists::new(vec![Playlist::new("SQ:0", "Road Trip")]);
        system
            .state_manager()
            .set_property(&SpeakerId::new("RINCON_222"), list.clone());
        assert_eq!(playlists.get(), Some(list));
    }

    #[test]
    fn test_software_update_reads_through_the_lowest_id_speaker() {
        use sonos_state::{SoftwareUpdate, UpdateItem};

        let system = create_test_system(vec![
            device("RINCON_222", "Office", "192.0.2.22"),
            device("RINCON_111", "Kitchen", "192.0.2.11"),
        ])
        .unwrap();
        let update = system.software_update().unwrap();
        assert_eq!(update.speaker_id(), &SpeakerId::new("RINCON_111"));

        let offered = SoftwareUpdate::new(UpdateItem::new("98.1-83231"));
        system
            .state_manager()
            .set_property(&SpeakerId::new("RINCON_222"), offered.clone());
        assert_eq!(update.get(), Some(offered));
    }

    fn weekday_alarm() -> sonos_state::Alarm {
        let mut alarm = sonos_state::Alarm::new(14, SpeakerId::new("RINCON_111"));
        alarm.start_time = "07:00:00".into();
        alarm.duration = "02:00:00".into();
        alarm.recurrence = sonos_state::Recurrence::Weekdays;
        alarm.program_uri = "x-rincon-buzzer:0".into();
        alarm.volume = 25;
        alarm
    }

    #[test]
    fn test_alarm_settings_carry_every_field_in_upnp_form() {
        let mut alarm = weekday_alarm();
        alarm.recurrence = sonos_state::Recurrence::On(vec![
            sonos_state::Weekday::Sunday,
            sonos_state::Weekday::Saturday,
        ]);
        alarm.enabled = true;
        alarm.program_metadata = "<DIDL-Lite/>".into();
        alarm.play_mode = Some(PlayMode::ShuffleNoRepeat);
        alarm.include_linked_zones = true;

        assert_eq!(
            alarm_settings(&alarm),
            AlarmSettings {
                start_local_time: "07:00:00".into(),
                duration: "02:00:00".into(),
                recurrence: "ON_06".into(),
                enabled: true,
                room_uuid: "RINCON_111".into(),
                program_uri: "x-rincon-buzzer:0".into(),
                program_metadata: "<DIDL-Lite/>".into(),
                play_mode: "SHUFFLE_NOREPEAT".into(),
                volume: 25,
                include_linked_zones: true,
            }
        );
    }

    #[test]
    fn test_alarm_settings_send_an_unknown_play_mode_as_normal() {
        assert_eq!(alarm_settings(&weekday_alarm()).play_mode, "NORMAL");
    }

    #[test]
    fn test_alarm_writes_refuse_a_bad_alarm_before_any_request() {
        // The speaker's address is unroutable: reaching the network would
        // fail with an ApiError, not a ValidationFailed.
        let system =
            create_test_system(vec![device("RINCON_111", "Kitchen", "192.0.2.11")]).unwrap();
        let mut loud = weekday_alarm();
        loud.volume = 101;
        let mut odd_days = weekday_alarm();
        odd_days.recurrence = sonos_state::Recurrence::Other("HOURLY".into());
        let mut no_seconds = weekday_alarm();
        no_seconds.start_time = "07:00".into();

        for alarm in [loud, odd_days, no_seconds] {
            assert!(matches!(
                system.create_alarm(&alarm),
                Err(SdkError::ValidationFailed(_))
            ));
            assert!(matches!(
                system.update_alarm(&alarm),
                Err(SdkError::ValidationFailed(_))
            ));
        }
    }

    #[test]
    fn test_alarm_writes_need_a_speaker() {
        let system = create_test_system(vec![]).unwrap();
        assert!(matches!(
            system.create_alarm(&weekday_alarm()),
            Err(SdkError::InvalidOperation(_))
        ));
        assert!(matches!(
            system.delete_alarm(14),
            Err(SdkError::InvalidOperation(_))
        ));
        assert!(matches!(
            system.set_alarm_enabled(14, true),
            Err(SdkError::InvalidOperation(_))
        ));
    }

    #[test]
    fn test_with_enabled_changes_only_the_named_alarm_s_switch() {
        let mut other = weekday_alarm();
        other.id = 15;
        let alarms = sonos_state::Alarms::new(vec![other, weekday_alarm()]);

        let mut expected = weekday_alarm();
        expected.enabled = true;
        assert_eq!(with_enabled(&alarms, 14, true).unwrap(), expected);
        assert!(matches!(
            with_enabled(&alarms, 99, true),
            Err(SdkError::InvalidOperation(_))
        ));
    }

    #[test]
    fn test_alarms_need_a_speaker() {
        let system = create_test_system(vec![]).unwrap();
        assert!(system.alarms().is_none());
    }

    #[test]
    fn test_groups_returns_all_groups() {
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

        let system = create_test_system(devices).unwrap();

        // Initialize with topology containing groups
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

        let topology = Topology::new(system.state_manager.speaker_infos(), vec![group1, group2]);
        system.state_manager.initialize(topology);

        // Verify groups() returns all groups
        let groups = system.groups();
        assert_eq!(groups.len(), 2);

        let group_ids: Vec<_> = groups.iter().map(|g| g.id.as_str().to_string()).collect();
        assert!(group_ids.contains(&"RINCON_111:1".to_string()));
        assert!(group_ids.contains(&"RINCON_222:1".to_string()));
    }

    #[test]
    fn test_groups_returns_empty_when_no_groups() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = create_test_system(devices).unwrap();

        // No topology initialized, so no groups
        let groups = system.groups();
        assert!(groups.is_empty());
    }

    #[test]
    fn test_group_by_id_returns_correct_group() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = create_test_system(devices).unwrap();

        // Initialize with topology
        let speaker = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");
        let group = GroupInfo::new(group_id.clone(), speaker.clone(), vec![speaker.clone()]);

        let topology = Topology::new(system.state_manager.speaker_infos(), vec![group]);
        system.state_manager.initialize(topology);

        // Verify group_by_id returns the correct group
        let found = system.group_by_id(&group_id);
        assert!(found.is_some());
        let found = found.unwrap();
        assert_eq!(found.id.as_str(), "RINCON_111:1");
        assert_eq!(found.coordinator_id().as_str(), "RINCON_111");
        assert_eq!(found.member_count(), 1);
    }

    #[test]
    fn test_group_by_id_returns_none_for_unknown() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = create_test_system(devices).unwrap();

        // No groups initialized
        let unknown_id = GroupId::new("RINCON_UNKNOWN:1");
        let found = system.group_by_id(&unknown_id);
        assert!(found.is_none());
    }

    #[test]
    fn test_group_for_speaker_returns_correct_group() {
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

        let system = create_test_system(devices).unwrap();

        // Initialize with a group containing both speakers
        let speaker1 = SpeakerId::new("RINCON_111");
        let speaker2 = SpeakerId::new("RINCON_222");
        let group = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            speaker1.clone(),
            vec![speaker1.clone(), speaker2.clone()],
        );

        let topology = Topology::new(system.state_manager.speaker_infos(), vec![group]);
        system.state_manager.initialize(topology);

        // Verify group_for_speaker returns the correct group for both speakers
        let found1 = system.group_for_speaker(&speaker1);
        assert!(found1.is_some());
        let found1 = found1.unwrap();
        assert_eq!(found1.id.as_str(), "RINCON_111:1");
        assert_eq!(found1.member_count(), 2);

        let found2 = system.group_for_speaker(&speaker2);
        assert!(found2.is_some());
        let found2 = found2.unwrap();
        assert_eq!(found2.id.as_str(), "RINCON_111:1");
        assert_eq!(found2.member_count(), 2);
    }

    #[test]
    fn test_group_for_speaker_returns_none_for_unknown() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = create_test_system(devices).unwrap();

        // No groups initialized
        let unknown_speaker = SpeakerId::new("RINCON_UNKNOWN");
        let found = system.group_for_speaker(&unknown_speaker);
        assert!(found.is_none());
    }

    #[test]
    fn test_group_methods_consistency() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = create_test_system(devices).unwrap();

        // Initialize with topology
        let speaker = SpeakerId::new("RINCON_111");
        let group_id = GroupId::new("RINCON_111:1");
        let group = GroupInfo::new(group_id.clone(), speaker.clone(), vec![speaker.clone()]);

        let topology = Topology::new(system.state_manager.speaker_infos(), vec![group]);
        system.state_manager.initialize(topology);

        // Verify all three methods return consistent data
        let groups = system.groups();
        assert_eq!(groups.len(), 1);

        let by_id = system.group_by_id(&group_id);
        assert!(by_id.is_some());

        let by_speaker = system.group_for_speaker(&speaker);
        assert!(by_speaker.is_some());

        // All should return the same group
        assert_eq!(groups[0].id.as_str(), by_id.as_ref().unwrap().id.as_str());
        assert_eq!(
            groups[0].id.as_str(),
            by_speaker.as_ref().unwrap().id.as_str()
        );
        assert_eq!(
            groups[0].coordinator_id().as_str(),
            by_id.as_ref().unwrap().coordinator_id().as_str()
        );
        assert_eq!(
            groups[0].coordinator_id().as_str(),
            by_speaker.as_ref().unwrap().coordinator_id().as_str()
        );
    }

    #[test]
    fn test_group_by_name_returns_correct_group() {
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

        let system = create_test_system(devices).unwrap();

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

        let topology = Topology::new(system.state_manager.speaker_infos(), vec![group1, group2]);
        system.state_manager.initialize(topology);

        // Find by coordinator name
        let found = system.group("Living Room");
        assert!(found.is_some());
        assert_eq!(found.unwrap().id.as_str(), "RINCON_111:1");

        let found = system.group("Kitchen");
        assert!(found.is_some());
        assert_eq!(found.unwrap().id.as_str(), "RINCON_222:1");

        // Unknown name returns None
        assert!(system.group("Nonexistent").is_none());
    }

    /// Compile-time assertion that `create_group`'s signature is correct.
    ///
    /// Never called: `create_group` forwards to `Group::add_speaker`, which
    /// would open a real TCP connection and wait out the SOAP client's 1.5 s
    /// connect timeout, yet the assertion is purely about types. Type-checking a
    /// never-called function still fails the build if the signature changes, at
    /// zero runtime cost.
    #[allow(dead_code)]
    fn _assert_create_group_signature(
        system: &SonosSystem,
        coordinator: &Speaker,
        member: &Speaker,
    ) {
        fn assert_change_result(_r: Result<crate::group::GroupChangeResult, SdkError>) {}

        assert_change_result(system.create_group(coordinator, &[member]));
    }

    /// Guards the whole point of `from_devices_offline`: no network I/O.
    ///
    /// The device IP is in RFC 5737 TEST-NET-3, which is guaranteed
    /// unroutable. If construction ever polls it again, the SOAP client's 1.5 s
    /// connect timeout exceeds the 500 ms bound; a lookup miss re-enabling SSDP
    /// costs 3s more. A wall-clock bound is the only way to assert absence of
    /// I/O without a mock transport.
    #[test]
    fn test_from_devices_offline_makes_no_network_calls() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "203.0.113.1".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let start = std::time::Instant::now();
        let system = SonosSystem::from_devices_offline(devices).unwrap();
        assert!(system.speaker("Living Room").is_some());
        assert!(system.speaker("Nonexistent").is_none());
        assert!(system.groups().is_empty());
        let elapsed = start.elapsed();

        assert!(
            elapsed < Duration::from_millis(500),
            "offline construction and lookups should not touch the network, took {elapsed:?}"
        );
    }

    /// Dropping a `SonosSystem` must actually free its `StateManager`.
    ///
    /// The init closure is stored *on* the manager, so capturing a strong
    /// `Arc<StateManager>` in it made the manager own a closure that owned the
    /// manager. The cycle was invisible from the outside — construction and
    /// teardown both "worked" — but every `SonosSystem::new()` permanently
    /// leaked the manager, its store, the event-worker thread, the event
    /// manager's tokio runtime, and the callback socket. Only a `Weak` that
    /// outlives the system can observe the difference.
    #[test]
    fn test_dropping_system_releases_state_manager() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "203.0.113.1".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = SonosSystem::from_devices_offline(devices).unwrap();
        let weak = system.state_manager_weak();

        // Alive: reachable. The live count is deliberately not asserted — each
        // Speaker handle legitimately holds its own Arc, so the number tracks
        // the device count rather than anything about the cycle.
        assert!(weak.upgrade().is_some());

        drop(system);

        // Dropped: the system owned the speakers too, so nothing legitimate is
        // left holding the manager. A surviving strong reference can only be the
        // init closure the manager itself stores.
        assert_eq!(
            weak.strong_count(),
            0,
            "StateManager outlived its SonosSystem — the event-init closure is \
             holding a strong Arc to the manager that stores it"
        );
        assert!(weak.upgrade().is_none());
    }

    /// The same, but after `watch()` has run the lazy event-manager init, which
    /// is the path that actually exercises the closure's capture.
    ///
    /// Speakers hold `Arc`s to the manager, so the strong count is >1 here; the
    /// assertion is the one that matters — once every handle is gone, nothing
    /// keeps the manager alive.
    #[test]
    fn test_dropping_system_after_watch_releases_state_manager() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "203.0.113.1".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = SonosSystem::from_devices_offline(devices).unwrap();
        let weak = system.state_manager_weak();

        {
            let speaker = system.speaker("Living Room").unwrap();
            // Runs the init closure. No event manager can bind here (offline
            // test host may or may not permit it), so the mode is whatever the
            // environment allows — the point is that the closure executed.
            let _watch = speaker.volume.watch().unwrap();
        }

        drop(system);

        assert!(
            weak.upgrade().is_none(),
            "StateManager outlived its SonosSystem after watch() ran the lazy \
             event-init closure"
        );
    }

    /// Watching a position starts the refresh thread, which must not keep the
    /// manager alive once the system is gone.
    ///
    /// The thread holds a `Weak` and upgrades it only for the length of a
    /// fetch, so after the (refused, loopback) fetch finishes nothing is left.
    #[test]
    fn test_dropping_system_after_position_watch_releases_state_manager() {
        let _port = crate::speaker_port();
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "127.0.0.1".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = SonosSystem::from_devices_offline(devices).unwrap();
        let weak = system.state_manager_weak();
        {
            let speaker = system.speaker("Living Room").unwrap();
            let _watch = speaker.position.watch().unwrap();
        }
        drop(system);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while weak.upgrade().is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            weak.upgrade().is_none(),
            "StateManager outlived its SonosSystem after a position watch \
             started the refresh thread"
        );
    }

    #[test]
    fn test_display_name_prefers_room_name() {
        let device = Device {
            id: "RINCON_111".to_string(),
            name: "192.168.1.100 - Sonos One - RINCON_111".to_string(),
            room_name: "Kitchen".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        assert_eq!(display_name(&device), "Kitchen");
    }

    #[test]
    fn test_display_name_falls_back_to_friendly_name() {
        let device = Device {
            id: "RINCON_111".to_string(),
            name: "192.168.1.100 - Sonos One - RINCON_111".to_string(),
            room_name: "Unknown".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        assert_eq!(
            display_name(&device),
            "192.168.1.100 - Sonos One - RINCON_111"
        );

        let device_empty = Device {
            id: "RINCON_222".to_string(),
            name: "192.168.1.101 - Sonos One".to_string(),
            room_name: "".to_string(),
            ip_address: "192.168.1.101".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        assert_eq!(display_name(&device_empty), "192.168.1.101 - Sonos One");
    }

    #[test]
    fn test_speaker_lookup_case_insensitive() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Kitchen".to_string(),
            room_name: "Kitchen".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        let system = create_test_system(devices).unwrap();
        assert!(system.speaker("Kitchen").is_some());
        assert!(system.speaker("kitchen").is_some());
        assert!(system.speaker("KITCHEN").is_some());
        assert!(system.speaker("Nonexistent").is_none());
    }

    #[test]
    fn test_speaker_uses_room_name() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "192.168.1.100 - Sonos One - RINCON_111".to_string(),
            room_name: "Kitchen".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = create_test_system(devices).unwrap();
        let spk = system.speaker("Kitchen");
        assert!(spk.is_some());
        assert_eq!(spk.unwrap().name, "Kitchen");

        // Verbose friendlyName should NOT match
        assert!(system
            .speaker("192.168.1.100 - Sonos One - RINCON_111")
            .is_none());
    }

    /// Kitchen and Den swap names in the Sonos app. Once the store has the
    /// new room names, each name finds the speaker that has it now; a name
    /// nobody took over still finds its old speaker.
    #[test]
    fn test_speaker_lookup_follows_a_rename() {
        let device = |id: &str, room: &str, ip: &str| Device {
            id: id.to_string(),
            name: room.to_string(),
            room_name: room.to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        let system = create_test_system(vec![
            device("RINCON_111", "Kitchen", "192.168.1.100"),
            device("RINCON_222", "Den", "192.168.1.101"),
        ])
        .unwrap();
        let id = |name: &str| system.speaker(name).map(|s| s.id.as_str().to_string());

        let rename = |speaker: &str, name: &str| {
            system
                .state_manager()
                .set_property(&SpeakerId::new(speaker), sonos_state::RoomName::new(name));
        };
        rename("RINCON_111", "Den");
        rename("RINCON_222", "Kitchen");

        assert_eq!(id("kitchen").as_deref(), Some("RINCON_222"));
        assert_eq!(id("Den").as_deref(), Some("RINCON_111"));

        rename("RINCON_222", "Office");
        assert_eq!(id("Office").as_deref(), Some("RINCON_222"));
        assert_eq!(id("Kitchen").as_deref(), Some("RINCON_111"));
    }

    /// The discovery cache still says "Kitchen", but the topology polled at
    /// startup says the speaker is now "Den": the first lookup by the new
    /// name finds it, with no watch or fetch.
    #[test]
    fn test_startup_topology_seeds_the_room_name() {
        use sonos_api::services::zone_group_topology::{ZoneGroupInfo, ZoneGroupMemberInfo};

        let cached = Device {
            id: "RINCON_111".to_string(),
            name: "Kitchen".to_string(),
            room_name: "Kitchen".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        let polled = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111",
            "RINCON_111:1",
            vec![ZoneGroupMemberInfo::new(
                "RINCON_111",
                "http://192.168.1.100:1400/xml/device_description.xml",
                "Den",
            )],
        )]);
        let system = SonosSystem::from_devices_offline_with_topology(vec![cached], |system| {
            system.apply_polled_topology(&polled, Instant::now());
        })
        .unwrap();

        assert_eq!(system.speaker("Den").unwrap().id.as_str(), "RINCON_111");
    }

    /// A system that would fetch topology, built without the fetch construction
    /// runs, so each test drives `ensure_topology_with` itself.
    fn online_system_at(ips: &[&str]) -> SonosSystem {
        let devices = ips
            .iter()
            .enumerate()
            .map(|(i, ip)| device(&format!("RINCON_{i:03}"), &format!("Room {i}"), ip))
            .collect();
        SonosSystem::assemble(devices, Discovery::Sdk).unwrap()
    }

    fn unreachable(_ip: &str) -> Result<ZoneGroupTopologyState, sonos_api::ApiError> {
        Err(sonos_api::ApiError::NetworkError("unreachable".into()))
    }

    /// After every speaker fails, group lookups do not walk the IPs again
    /// until the backoff has passed; then they try every IP once more.
    #[test]
    fn test_failed_topology_fetch_is_not_retried_within_the_backoff() {
        use std::sync::atomic::AtomicUsize;

        let system = online_system_at(&["192.0.2.1", "192.0.2.2"]);
        let probes = Arc::new(AtomicUsize::new(0));
        let probe: TopologyProbe = {
            let probes = Arc::clone(&probes);
            Arc::new(move |ip| {
                probes.fetch_add(1, Ordering::SeqCst);
                unreachable(ip)
            })
        };
        let probed = || probes.load(Ordering::SeqCst);

        system.ensure_topology_with(Arc::clone(&probe));
        assert_eq!(probed(), 2, "the first fetch tries every speaker");

        system.ensure_topology_with(Arc::clone(&probe));
        system.ensure_topology_with(Arc::clone(&probe));
        assert_eq!(probed(), 2, "lookups inside the backoff fetch nothing");

        // Backdate the failure past the backoff, as waiting 15 s would.
        let expired = Instant::now()
            .checked_sub(TOPOLOGY_RETRY_BACKOFF + Duration::from_secs(1))
            .unwrap();
        system.record_topology_failure(expired);
        system.ensure_topology_with(probe);
        assert_eq!(
            probed(),
            4,
            "after the backoff every speaker is tried again"
        );
    }

    /// How long a probe for an asleep or departed speaker takes to fail: far
    /// longer than a race that does not wait for it may take.
    const HANG: Duration = Duration::from_secs(3);

    /// A probe for which `answering` returns a one-group topology at once and
    /// every other IP fails after `fail_after`.
    fn probe_answered_by(answering: &'static str, fail_after: Duration) -> TopologyProbe {
        use sonos_api::services::zone_group_topology::{ZoneGroupInfo, ZoneGroupMemberInfo};

        Arc::new(move |ip| {
            if ip != answering {
                std::thread::sleep(fail_after);
                return unreachable(ip);
            }
            let member = ZoneGroupMemberInfo::new(
                "RINCON_000",
                format!("http://{ip}:1400/xml/device_description.xml"),
                "Room 0",
            );
            Ok(ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
                "RINCON_000",
                "RINCON_000:1",
                vec![member],
            )]))
        })
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn remember_topology_ip(system: &SonosSystem, s: &str) {
        *system.topology_ip.lock().unwrap() = Some(ip(s));
    }

    /// The IP that last answered goes first, and the rest by address.
    #[test]
    fn test_topology_candidates_put_the_last_answer_first() {
        let speakers = [ip("192.168.1.30"), ip("192.168.1.20"), ip("192.168.1.40")];

        assert_eq!(
            topology_candidates(speakers, Some(ip("192.168.1.40"))),
            [ip("192.168.1.40"), ip("192.168.1.20"), ip("192.168.1.30")]
        );
    }

    /// The remembered IP is in the first round even when it sorts last by
    /// address, so the speakers ahead of it hanging costs nothing.
    #[test]
    fn test_topology_fetch_asks_the_remembered_ip_first() {
        let system = online_system_at(&["192.0.2.1", "192.0.2.2", "192.0.2.3", "192.0.2.4"]);
        remember_topology_ip(&system, "192.0.2.4");

        let started = Instant::now();
        let answered = system.ensure_topology_with(probe_answered_by("192.0.2.4", HANG));

        assert!(started.elapsed() < HANG, "waited {:?}", started.elapsed());
        assert_eq!(
            answered, None,
            "the remembered IP answered, so nothing to save"
        );
        assert_eq!(system.state_manager.group_count(), 1);
    }

    /// A speaker that hangs does not hold up another in its round that
    /// answers, and the IP that answered is reported for the cache.
    #[test]
    fn test_topology_race_takes_the_first_answer() {
        let system = online_system_at(&["192.0.2.1", "192.0.2.2", "192.0.2.3"]);
        remember_topology_ip(&system, "192.0.2.1");

        let started = Instant::now();
        let answered = system.ensure_topology_with(probe_answered_by("192.0.2.2", HANG));

        assert!(started.elapsed() < HANG, "waited {:?}", started.elapsed());
        assert_eq!(answered, Some(ip("192.0.2.2")));
        assert_eq!(system.state_manager.group_count(), 1);
    }

    /// When a whole round fails, the speakers after it are still asked.
    #[test]
    fn test_topology_race_falls_through_to_the_next_round() {
        let system = online_system_at(&["192.0.2.1", "192.0.2.2", "192.0.2.3", "192.0.2.4"]);

        let answered = system.ensure_topology_with(probe_answered_by("192.0.2.4", Duration::ZERO));

        assert_eq!(answered, Some(ip("192.0.2.4")));
        assert_eq!(system.state_manager.group_count(), 1);
    }

    /// A household of `(uuid, ip, invisible)` members in one group, as every
    /// speaker reports it, and a device lookup that answers for `reachable`.
    fn household(
        members: &'static [(&'static str, &'static str, bool)],
        reachable: &'static [&'static str],
    ) -> (impl Fn(Vec<Ipv4Addr>) -> Vec<Device>, TopologyProbe) {
        use sonos_api::services::zone_group_topology::{ZoneGroupInfo, ZoneGroupMemberInfo};

        let lookup = move |ips: Vec<Ipv4Addr>| {
            ips.into_iter()
                .filter(|ip| reachable.contains(&ip.to_string().as_str()))
                .filter_map(|ip| {
                    let (uuid, ..) = members.iter().find(|m| m.1 == ip.to_string())?;
                    Some(device(uuid, uuid, &ip.to_string()))
                })
                .collect()
        };
        let probe: TopologyProbe = Arc::new(move |_ip| {
            let infos = members
                .iter()
                .map(|&(uuid, ip, invisible)| {
                    let mut member = ZoneGroupMemberInfo::new(
                        uuid,
                        format!("http://{ip}:1400/xml/device_description.xml"),
                        uuid,
                    );
                    if invisible {
                        member.invisible = "1".to_string();
                    }
                    member
                })
                .collect();
            let coordinator = members[0].0;
            Ok(ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
                coordinator,
                format!("{coordinator}:1"),
                infos,
            )]))
        });
        (lookup, probe)
    }

    /// One reachable IP is enough: the members its topology lists are looked
    /// up too.
    #[test]
    fn test_from_ips_finds_the_speakers_it_was_not_given() {
        let (lookup, probe) = household(
            &[
                ("RINCON_A", "192.0.2.1", false),
                ("RINCON_B", "192.0.2.2", false),
            ],
            &["192.0.2.1", "192.0.2.2"],
        );

        let system =
            SonosSystem::from_ips_with(vec![Ipv4Addr::new(192, 0, 2, 1)], lookup, probe).unwrap();

        assert!(system.speaker("RINCON_B").is_some());
        assert_eq!(system.speakers().len(), 2);
    }

    /// A speaker whose connect failed a moment ago, and that answers its
    /// device description now, is asked for topology rather than skipped by the
    /// SOAP client's unreachable memo.
    #[test]
    fn test_from_ips_reaches_a_speaker_the_memo_was_skipping() {
        // RFC 5737 TEST-NET-1, used by no other test: the memo is process-wide.
        let ip = Ipv4Addr::new(192, 0, 2, 70);
        let (lookup, household_probe) =
            household(&[("RINCON_A", "192.0.2.70", false)], &["192.0.2.70"]);
        // Fails at once for a skipped speaker, as the real topology fetch does.
        let probe: TopologyProbe = Arc::new(move |speaker| {
            let skipped = SonosClient::new().is_skipping(speaker.parse().unwrap());
            if skipped {
                Err(sonos_api::ApiError::NetworkError("skipped".into()))
            } else {
                household_probe(speaker)
            }
        });
        SonosClient::new().mark_unreachable(IpAddr::V4(ip));

        let system = SonosSystem::from_ips_with(vec![ip], lookup, probe).unwrap();

        assert_eq!(
            system.state_manager.group_count(),
            1,
            "topology was skipped"
        );
        assert!(!SonosClient::new().is_skipping(IpAddr::V4(ip)));
    }

    /// Finding only the hidden half of a stereo pair is finding no speaker.
    #[test]
    fn test_from_ips_with_only_a_hidden_speaker_fails() {
        let (lookup, probe) = household(
            &[
                ("RINCON_A", "192.0.2.1", false),
                ("RINCON_B", "192.0.2.2", true),
            ],
            &["192.0.2.2"],
        );

        let result = SonosSystem::from_ips_with(vec![Ipv4Addr::new(192, 0, 2, 2)], lookup, probe);

        assert!(matches!(result, Err(SdkError::DiscoveryFailed(_))));
    }

    /// A `from_ips()` system fetches topology but reports no IP for the cache,
    /// which belongs to `new()`.
    #[test]
    fn test_caller_discovery_saves_no_topology_ip() {
        let mut system = online_system_at(&["192.0.2.1", "192.0.2.2"]);
        system.discovery = Discovery::Caller;

        let answered = system.ensure_topology_with(probe_answered_by("192.0.2.2", Duration::ZERO));

        assert_eq!(answered, None);
        assert_eq!(system.state_manager.group_count(), 1);
    }

    /// A lookup miss on a `from_ips()` system does not rerun SSDP, which would
    /// replace the caller's speakers with whatever SSDP reaches.
    #[test]
    fn test_caller_discovery_never_rediscovers() {
        let mut system = online_system_at(&["192.0.2.1"]);
        system.discovery = Discovery::Caller;

        assert!(system.speaker("Nowhere").is_none());

        assert_eq!(system.last_rediscovery.load(Ordering::Relaxed), 0);
        assert!(system.speaker("Room 0").is_some());
    }

    /// The topology polled at startup fills `software_version.get()` with no
    /// watch or fetch.
    #[test]
    fn test_startup_topology_seeds_the_software_version() {
        use sonos_api::services::zone_group_topology::{ZoneGroupInfo, ZoneGroupMemberInfo};

        let device = Device {
            id: "RINCON_111".to_string(),
            name: "Kitchen".to_string(),
            room_name: "Kitchen".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        let mut member = ZoneGroupMemberInfo::new(
            "RINCON_111",
            "http://192.168.1.100:1400/xml/device_description.xml",
            "Kitchen",
        );
        member.software_version = "92.0-71170".to_string();
        let polled = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111",
            "RINCON_111:1",
            vec![member],
        )]);
        let system = SonosSystem::from_devices_offline_with_topology(vec![device], |system| {
            system.apply_polled_topology(&polled, Instant::now());
        })
        .unwrap();

        let kitchen = system.speaker("Kitchen").unwrap();
        assert_eq!(
            kitchen.software_version.get(),
            Some(sonos_state::SoftwareVersion::new("92.0-71170"))
        );
    }

    /// The topology polled at startup fills `bonded_set.get()` with no watch
    /// or fetch.
    #[test]
    fn test_startup_topology_seeds_the_bonded_set() {
        use sonos_api::services::zone_group_topology::{ZoneGroupInfo, ZoneGroupMemberInfo};

        let device = Device {
            id: "RINCON_111".to_string(),
            name: "Basement".to_string(),
            room_name: "Basement".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos Playbar".to_string(),
        };
        let map = "RINCON_111:LF,RF;RINCON_SUB:SW";
        let mut member = ZoneGroupMemberInfo::new(
            "RINCON_111",
            "http://192.168.1.100:1400/xml/device_description.xml",
            "Basement",
        );
        member.ht_sat_chan_map_set = map.to_string();
        let polled = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111",
            "RINCON_111:1",
            vec![member],
        )]);
        let system = SonosSystem::from_devices_offline_with_topology(vec![device], |system| {
            system.apply_polled_topology(&polled, Instant::now());
        })
        .unwrap();

        let basement = system.speaker("Basement").unwrap();
        assert_eq!(
            basement.bonded_set.get(),
            Some(sonos_state::BondedSet::from_channel_maps(map, ""))
        );
    }

    /// Two visible speakers reporting one room name (see `build_speakers`)
    /// match no live-name lookup, so the plain key keeps finding the first.
    #[test]
    fn test_shared_room_name_falls_back_to_the_key() {
        let device = |id: &str, ip: &str| Device {
            id: id.to_string(),
            name: "Basement".to_string(),
            room_name: "Basement".to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        let system = create_test_system(vec![
            device("RINCON_111", "192.168.1.100"),
            device("RINCON_222", "192.168.1.101"),
        ])
        .unwrap();
        let speakers = system.speakers();
        for speaker in &speakers {
            system
                .state_manager()
                .set_property(&speaker.id, sonos_state::RoomName::new("Basement"));
        }

        assert!(find_by_room_name(&speakers, "Basement").is_none());
        assert_eq!(
            system.speaker("Basement").unwrap().id.as_str(),
            "RINCON_111"
        );
    }

    /// Kitchen and Den, each coordinating a group of one, swap names in the
    /// Sonos app. Once the store has the new room names, each name finds the
    /// group its speaker coordinates now; a name nobody took over still finds
    /// its old coordinator's group.
    #[test]
    fn test_group_lookup_follows_a_coordinator_rename() {
        let device = |id: &str, room: &str, ip: &str| Device {
            id: id.to_string(),
            name: room.to_string(),
            room_name: room.to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        let system = create_test_system(vec![
            device("RINCON_111", "Kitchen", "192.168.1.100"),
            device("RINCON_222", "Den", "192.168.1.101"),
        ])
        .unwrap();
        let alone = |id: &str| {
            let id = SpeakerId::new(id);
            GroupInfo::new(
                GroupId::new(format!("{}:1", id.as_str())),
                id.clone(),
                vec![id],
            )
        };
        system.state_manager.initialize(Topology::new(
            system.state_manager.speaker_infos(),
            vec![alone("RINCON_111"), alone("RINCON_222")],
        ));
        let coordinator = |name: &str| {
            system
                .group(name)
                .map(|group| group.coordinator_id().as_str().to_string())
        };
        let rename = |speaker: &str, name: &str| {
            system
                .state_manager()
                .set_property(&SpeakerId::new(speaker), RoomName::new(name));
        };
        rename("RINCON_111", "Den");
        rename("RINCON_222", "Kitchen");

        assert_eq!(coordinator("kitchen").as_deref(), Some("RINCON_222"));
        assert_eq!(coordinator("Den").as_deref(), Some("RINCON_111"));

        rename("RINCON_222", "Office");
        assert_eq!(coordinator("Office").as_deref(), Some("RINCON_222"));
        assert_eq!(coordinator("Kitchen").as_deref(), Some("RINCON_111"));
    }

    /// The topology polled at startup fills each group's `name.get()` with no
    /// watch or fetch.
    #[test]
    fn test_startup_topology_seeds_the_group_name() {
        use sonos_api::services::zone_group_topology::{ZoneGroupInfo, ZoneGroupMemberInfo};

        let device = |id: &str, room: &str, ip: &str| Device {
            id: id.to_string(),
            name: room.to_string(),
            room_name: room.to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        let member = |id: &str, room: &str, ip: &str| {
            ZoneGroupMemberInfo::new(
                id,
                format!("http://{ip}:1400/xml/device_description.xml"),
                room,
            )
        };
        let polled = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111",
            "RINCON_222:5",
            vec![
                member("RINCON_111", "Bedroom", "192.168.1.100"),
                member("RINCON_222", "Kitchen", "192.168.1.101"),
            ],
        )]);
        let system = SonosSystem::from_devices_offline_with_topology(
            vec![
                device("RINCON_111", "Bedroom", "192.168.1.100"),
                device("RINCON_222", "Kitchen", "192.168.1.101"),
            ],
            |system| system.apply_polled_topology(&polled, Instant::now()),
        )
        .unwrap();

        let group = system.group("Bedroom").unwrap();
        assert_eq!(
            group.name.get(),
            Some(sonos_state::GroupName::new("Bedroom + 1"))
        );
    }

    // ========================================================================
    // Bonded home theater: satellite exclusion vs. name-key collision
    // ========================================================================

    /// The real hardware that exposed the bug: a Playbar with two Sonos One
    /// surrounds bonded as one home theater, all three reporting
    /// `room_name = "Basement"`.
    ///
    /// IPs are RFC 5737 TEST-NET-3 so nothing here can reach a real device.
    fn basement_home_theater() -> Vec<Device> {
        vec![
            Device {
                id: "RINCON_PLAYBAR".to_string(),
                name: "Basement".to_string(),
                room_name: "Basement".to_string(),
                ip_address: "203.0.113.10".to_string(),
                port: 1400,
                model_name: "Sonos Playbar".to_string(),
            },
            Device {
                id: "RINCON_SURROUND_L".to_string(),
                name: "Basement".to_string(),
                room_name: "Basement".to_string(),
                ip_address: "203.0.113.11".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
            Device {
                id: "RINCON_SURROUND_R".to_string(),
                name: "Basement".to_string(),
                room_name: "Basement".to_string(),
                ip_address: "203.0.113.12".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
        ]
    }

    /// Every permutation of a device list, to stand in for arbitrary SSDP
    /// response order. Device counts here are 2-3, so the factorial is fine.
    fn all_orderings(devices: &[Device]) -> Vec<Vec<Device>> {
        if devices.len() <= 1 {
            return vec![devices.to_vec()];
        }
        let mut out = Vec::new();
        for i in 0..devices.len() {
            let mut rest = devices.to_vec();
            let head = rest.remove(i);
            for mut tail in all_orderings(&rest) {
                let mut one = vec![head.clone()];
                one.append(&mut tail);
                out.push(one);
            }
        }
        out
    }

    /// Build a system through the real construction sequence, with the topology
    /// that `ensure_topology` would have polled injected instead.
    ///
    /// Deliberately does *not* re-key the map itself: ordering is the bug, so
    /// the test must let production decide when filtering happens.
    ///
    /// The satellites are bonded to the Basement Playbar, which is the only
    /// home theater these fixtures have. Their roles do not matter here: only
    /// their IDs drive the speaker-map filtering.
    fn system_with_satellites(devices: &[Device], satellites: &[&str]) -> SonosSystem {
        let home_theaters = if satellites.is_empty() {
            vec![]
        } else {
            let bonded = satellites
                .iter()
                .map(|id| {
                    sonos_state::SatelliteMember::new(
                        SpeakerId::new(*id),
                        sonos_state::SatelliteRole::Other(String::new()),
                    )
                })
                .collect();
            vec![(SpeakerId::new("RINCON_PLAYBAR"), bonded)]
        };
        SonosSystem::from_devices_offline_with_topology(devices.to_vec(), |system| {
            system.state_manager.set_home_theaters(home_theaters);
        })
        .unwrap()
    }

    /// Basement as a home theater: the Playbar with its two surrounds bonded.
    fn basement_system(devices: Vec<Device>) -> SonosSystem {
        let main = SpeakerId::new("RINCON_PLAYBAR");
        SonosSystem::from_devices_offline_with_home_theaters(
            devices,
            vec![(
                sonos_state::GroupId::new("RINCON_PLAYBAR:1"),
                main.clone(),
                vec![main.clone()],
            )],
            vec![(
                main,
                vec![
                    (
                        SpeakerId::new("RINCON_SURROUND_L"),
                        sonos_state::SatelliteRole::LeftSurround,
                    ),
                    (
                        SpeakerId::new("RINCON_SURROUND_R"),
                        sonos_state::SatelliteRole::RightSurround,
                    ),
                ],
            )],
        )
        .unwrap()
    }

    /// Warnings logged while `build` runs on this thread.
    fn warnings_during(build: impl FnOnce()) -> Vec<String> {
        use std::io::Write;
        use std::sync::Mutex;

        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);
        impl Write for Buffer {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, build);
        let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        text.lines().map(str::to_string).collect()
    }

    /// A home theater's satellites share its room name, so the provisional
    /// pass collides on every start; that must not reach the user as a
    /// warning when the rebuild resolves it.
    #[test]
    fn test_home_theater_name_collisions_do_not_warn() {
        let warnings = warnings_during(|| {
            basement_system(basement_home_theater());
        });
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    /// Two visible speakers with one name are still reported, once.
    #[test]
    fn test_visible_name_collision_warns_once() {
        let kitchen = |id: &str, ip: &str| Device {
            id: id.to_string(),
            name: "Kitchen".to_string(),
            room_name: "Kitchen".to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        let warnings = warnings_during(|| {
            SonosSystem::from_devices_offline(vec![
                kitchen("RINCON_K1", "203.0.113.30"),
                kitchen("RINCON_K2", "203.0.113.31"),
            ])
            .unwrap();
        });
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("two visible speakers"), "{warnings:?}");
    }

    #[test]
    fn test_satellites_reports_roles_models_and_ips() {
        for order in all_orderings(&basement_home_theater()) {
            let system = basement_system(order);

            assert_eq!(system.speakers().len(), 1, "satellites are not speakers");
            let basement = system.speaker("Basement").unwrap();
            assert_eq!(basement.id, SpeakerId::new("RINCON_PLAYBAR"));
            assert_eq!(
                basement.satellites(),
                vec![
                    crate::Satellite {
                        id: SpeakerId::new("RINCON_SURROUND_L"),
                        role: sonos_state::SatelliteRole::LeftSurround,
                        model_name: Some("Sonos One".to_string()),
                        ip: Some("203.0.113.11".parse().unwrap()),
                    },
                    crate::Satellite {
                        id: SpeakerId::new("RINCON_SURROUND_R"),
                        role: sonos_state::SatelliteRole::RightSurround,
                        model_name: Some("Sonos One".to_string()),
                        ip: Some("203.0.113.12".parse().unwrap()),
                    },
                ]
            );
        }
    }

    /// A satellite in the topology that discovery never answered for still
    /// shows up, without a model or IP.
    #[test]
    fn test_satellites_without_a_discovered_device() {
        let devices = basement_home_theater()
            .into_iter()
            .filter(|d| d.id != "RINCON_SURROUND_R")
            .collect();
        let system = basement_system(devices);

        let sats = system.speaker("Basement").unwrap().satellites();
        assert_eq!(sats.len(), 2);
        assert_eq!(sats[1].id, SpeakerId::new("RINCON_SURROUND_R"));
        assert_eq!(sats[1].model_name, None);
        assert_eq!(sats[1].ip, None);
    }

    #[test]
    fn test_speaker_without_satellites_has_none() {
        let system = SonosSystem::from_devices_offline(vec![Device {
            id: "RINCON_KITCHEN".to_string(),
            name: "Kitchen".to_string(),
            room_name: "Kitchen".to_string(),
            ip_address: "203.0.113.20".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }])
        .unwrap();
        assert!(system.speaker("Kitchen").unwrap().satellites().is_empty());
    }

    /// `from_devices_offline_with_groups` must produce real multi-member groups.
    ///
    /// This is the capability a downstream crate was missing: `with_groups` only
    /// builds single-member groups, and the `seed` closure of
    /// `from_devices_offline_with_topology` cannot be used outside this crate
    /// because it hands back a `&SonosSystem` whose `state_manager` is private.
    /// sonos-cli hit exactly this when trying to test that its default speaker
    /// selection prefers the largest group.
    #[test]
    fn test_offline_with_groups_builds_multi_member_groups() {
        let devices: Vec<Device> = ["Bedroom", "Living Room", "Kitchen"]
            .iter()
            .enumerate()
            .map(|(i, name)| Device {
                id: format!("RINCON_{i:03}"),
                name: name.to_string(),
                room_name: name.to_string(),
                ip_address: format!("192.0.2.{}", 10 + i),
                port: 1400,
                model_name: "Sonos One".to_string(),
            })
            .collect();

        let system = SonosSystem::from_devices_offline_with_groups(
            devices,
            vec![
                // Bedroom + Living Room grouped, Bedroom coordinating.
                (
                    GroupId::new("RINCON_000:1"),
                    SpeakerId::new("RINCON_000"),
                    vec![SpeakerId::new("RINCON_000"), SpeakerId::new("RINCON_001")],
                ),
                // Kitchen standalone.
                (
                    GroupId::new("RINCON_002:1"),
                    SpeakerId::new("RINCON_002"),
                    vec![SpeakerId::new("RINCON_002")],
                ),
            ],
        )
        .unwrap();

        let groups = system.groups();
        assert_eq!(groups.len(), 2, "expected two groups, got {}", groups.len());

        let multi = groups
            .iter()
            .find(|g| g.member_count() == 2)
            .expect("a two-member group must exist — this is what with_groups cannot express");
        assert_eq!(multi.coordinator_id(), SpeakerId::new("RINCON_000"));
        assert_eq!(
            multi.coordinator().map(|c| c.name),
            Some("Bedroom".to_string())
        );

        assert!(
            groups.iter().any(|g| g.member_count() == 1),
            "the standalone group must survive alongside the multi-member one"
        );
    }

    /// `groups()` must not inherit the hash map's iteration order: largest
    /// first, then coordinator name, then group ID.
    #[test]
    fn test_groups_returned_in_stable_order() {
        let names = ["Office", "Kitchen", "Bedroom", "Den"];
        let devices: Vec<Device> = names
            .iter()
            .enumerate()
            .map(|(i, name)| Device {
                id: format!("RINCON_{i:03}"),
                name: name.to_string(),
                room_name: name.to_string(),
                ip_address: format!("192.0.2.{}", 10 + i),
                port: 1400,
                model_name: "Sonos One".to_string(),
            })
            .collect();
        let group = |coordinator: usize, members: &[usize]| {
            (
                GroupId::new(format!("RINCON_{coordinator:03}:1")),
                SpeakerId::new(format!("RINCON_{coordinator:03}")),
                members
                    .iter()
                    .map(|m| SpeakerId::new(format!("RINCON_{m:03}")))
                    .collect(),
            )
        };

        let system = SonosSystem::from_devices_offline_with_groups(
            devices,
            vec![group(0, &[0]), group(1, &[1]), group(3, &[3, 2])],
        )
        .unwrap();

        let order: Vec<String> = system
            .groups()
            .iter()
            .filter_map(|g| g.coordinator().map(|c| c.name))
            .collect();
        assert_eq!(order, ["Den", "Kitchen", "Office"]);
    }

    /// A bonded home theater must appear as exactly one controllable speaker.
    ///
    /// Hardware symptom this pins down: `sonos speakers` logged two "duplicate
    /// speaker name" warnings and then listed no Basement at all, while `sonos
    /// groups` showed Basement with a live volume. The name-keyed map collapsed
    /// all three devices onto one key, and satellite filtering — which ran
    /// afterwards — deleted whichever one had won, taking the room with it.
    #[test]
    fn test_bonded_home_theater_keeps_visible_coordinator() {
        // SSDP response order is arbitrary — on the real system a surround
        // answered before the Playbar — and which device wins the name key
        // depends entirely on it. Assert over every permutation: a fix that only
        // holds when the coordinator happens to arrive first is not a fix.
        for order in all_orderings(&basement_home_theater()) {
            let ids: Vec<&str> = order.iter().map(|d| d.id.as_str()).collect();
            let system =
                system_with_satellites(&order, &["RINCON_SURROUND_L", "RINCON_SURROUND_R"]);

            // The room survives, exactly once.
            assert_eq!(
                system.speaker_names(),
                vec!["Basement".to_string()],
                "bonded home theater should be exactly one speaker named after its room \
                 (discovery order {ids:?})"
            );

            // And it is the Playbar — the visible coordinator that accepts
            // commands — not a surround. This is what `sonos -s Basement volume
            // 30` reaches.
            let basement = system
                .speaker("Basement")
                .unwrap_or_else(|| panic!("Basement must be reachable by name (order {ids:?})"));
            assert_eq!(
                basement.id,
                SpeakerId::new("RINCON_PLAYBAR"),
                "survivor must be the visible coordinator, not a satellite (order {ids:?})"
            );
            assert_eq!(basement.model_name, "Sonos Playbar");
            assert_eq!(basement.ip.to_string(), "203.0.113.10");

            // Satellites are not addressable as speakers in their own right.
            assert!(system
                .speaker_by_id(&SpeakerId::new("RINCON_SURROUND_L"))
                .is_none());
            assert!(system
                .speaker_by_id(&SpeakerId::new("RINCON_SURROUND_R"))
                .is_none());
        }
    }

    /// No regression for the ordinary case: a room with one visible speaker and
    /// no satellites anywhere is untouched.
    #[test]
    fn test_single_visible_speaker_room_unaffected() {
        let devices = vec![
            Device {
                id: "RINCON_KITCHEN".to_string(),
                name: "Kitchen".to_string(),
                room_name: "Kitchen".to_string(),
                ip_address: "203.0.113.20".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
            Device {
                id: "RINCON_OFFICE".to_string(),
                name: "Office".to_string(),
                room_name: "Office".to_string(),
                ip_address: "203.0.113.21".to_string(),
                port: 1400,
                model_name: "Sonos Roam".to_string(),
            },
        ];

        // No satellites: the rebuild is a no-op and both rooms stand.
        let system = system_with_satellites(&devices, &[]);

        assert_eq!(system.speakers().len(), 2);
        assert_eq!(
            system.speaker("Kitchen").unwrap().id,
            SpeakerId::new("RINCON_KITCHEN")
        );
        assert_eq!(
            system.speaker("Office").unwrap().id,
            SpeakerId::new("RINCON_OFFICE")
        );
    }

    /// A visible speaker sharing a room with satellites keeps its plain name.
    ///
    /// Guards against over-correcting: satellite exclusion must not push the
    /// coordinator onto a disambiguated key, which would break `sonos -s
    /// Basement`.
    #[test]
    fn test_coordinator_keeps_plain_room_name_not_disambiguated() {
        let devices = basement_home_theater();
        let system = system_with_satellites(&devices, &["RINCON_SURROUND_L", "RINCON_SURROUND_R"]);

        assert!(
            system.speaker("Basement").is_some(),
            "coordinator must hold the plain room name"
        );
        for name in system.speaker_names() {
            assert!(
                !name.contains('('),
                "coordinator should not be disambiguated when the collision was satellites: {name}"
            );
        }
    }

    /// Two *genuinely visible* speakers sharing a room name: both are kept, the
    /// first under the plain name and the second suffixed with its ID.
    ///
    /// The old behavior silently dropped one — real data loss with only a log
    /// line to show for it. Sonos prevents duplicate room names in the app, so
    /// this state means something unusual (a rename mid-discovery, a stale cache
    /// entry for a replaced unit); dropping a controllable speaker is the worse
    /// answer in every such case.
    #[test]
    fn test_two_visible_speakers_same_room_are_both_kept() {
        let devices = vec![
            Device {
                id: "RINCON_DUPE_1".to_string(),
                name: "Basement".to_string(),
                room_name: "Basement".to_string(),
                ip_address: "203.0.113.30".to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            },
            Device {
                id: "RINCON_DUPE_2".to_string(),
                name: "Basement".to_string(),
                room_name: "Basement".to_string(),
                ip_address: "203.0.113.31".to_string(),
                port: 1400,
                model_name: "Sonos Five".to_string(),
            },
        ];

        // Neither is a satellite.
        let system = system_with_satellites(&devices, &[]);

        // Nothing is lost.
        assert_eq!(
            system.speakers().len(),
            2,
            "both visible speakers must be retained, not silently overwritten"
        );

        // The first-seen keeps the plain name, so existing scripts keep working.
        assert_eq!(
            system.speaker("Basement").unwrap().id,
            SpeakerId::new("RINCON_DUPE_1")
        );

        // The second is reachable under an ID-suffixed name.
        let second = system
            .speaker("Basement (RINCON_DUPE_2)")
            .expect("second visible speaker must be reachable by disambiguated name");
        assert_eq!(second.id, SpeakerId::new("RINCON_DUPE_2"));
        assert_eq!(second.model_name, "Sonos Five");

        // Both remain addressable by ID.
        assert!(system
            .speaker_by_id(&SpeakerId::new("RINCON_DUPE_1"))
            .is_some());
        assert!(system
            .speaker_by_id(&SpeakerId::new("RINCON_DUPE_2"))
            .is_some());
    }

    #[test]
    fn test_group_lookup_case_insensitive() {
        let devices = vec![Device {
            id: "RINCON_111".to_string(),
            name: "Living Room".to_string(),
            room_name: "Living Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];

        let system = create_test_system(devices).unwrap();

        let speaker = SpeakerId::new("RINCON_111");
        let group = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            speaker.clone(),
            vec![speaker.clone()],
        );

        let topology = Topology::new(system.state_manager.speaker_infos(), vec![group]);
        system.state_manager.initialize(topology);

        assert!(system.group("Living Room").is_some());
        assert!(system.group("living room").is_some());
        assert!(system.group("LIVING ROOM").is_some());
        assert!(system.group("Nonexistent").is_none());
    }

    // ========================================================================
    // Stereo pair: the second speaker is hidden
    // ========================================================================

    /// A stereo pair (Den: RINCON_LEFT plus RINCON_RIGHT, which topology marks
    /// `Invisible="1"`) grouped with Kitchen, as `GetZoneGroupState` reports
    /// it. Both pair speakers answer SSDP with the room name Den.
    const STEREO_PAIR_ZGT: &str = r#"<ZoneGroupState><ZoneGroups>
        <ZoneGroup Coordinator="RINCON_KITCHEN" ID="RINCON_KITCHEN:7">
            <ZoneGroupMember UUID="RINCON_KITCHEN" Location="http://203.0.113.20:1400/xml/device_description.xml" ZoneName="Kitchen"/>
            <ZoneGroupMember UUID="RINCON_LEFT" Location="http://203.0.113.21:1400/xml/device_description.xml" ZoneName="Den" ChannelMapSet="RINCON_LEFT:LF,LF;RINCON_RIGHT:RF,RF"/>
            <ZoneGroupMember UUID="RINCON_RIGHT" Location="http://203.0.113.22:1400/xml/device_description.xml" ZoneName="Den" Invisible="1" ChannelMapSet="RINCON_LEFT:LF,LF;RINCON_RIGHT:RF,RF"/>
        </ZoneGroup>
    </ZoneGroups></ZoneGroupState>"#;

    fn stereo_pair_devices() -> Vec<Device> {
        let device = |id: &str, room: &str, ip: &str| Device {
            id: id.to_string(),
            name: room.to_string(),
            room_name: room.to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        vec![
            device("RINCON_KITCHEN", "Kitchen", "203.0.113.20"),
            device("RINCON_LEFT", "Den", "203.0.113.21"),
            device("RINCON_RIGHT", "Den", "203.0.113.22"),
        ]
    }

    fn stereo_pair_system(devices: Vec<Device>) -> SonosSystem {
        let groups =
            sonos_api::services::zone_group_topology::parse_zone_group_state_xml(STEREO_PAIR_ZGT)
                .unwrap();
        let polled = ZoneGroupTopologyState::new(groups);
        SonosSystem::from_devices_offline_with_topology(devices, |system| {
            system.apply_polled_topology(&polled, Instant::now());
        })
        .unwrap()
    }

    /// The pair is one speaker, its visible one, whatever order SSDP answers
    /// in: the hidden speaker gets no handle and no disambiguated name.
    #[test]
    fn test_stereo_pair_is_one_speaker() {
        for devices in all_orderings(&stereo_pair_devices()) {
            let system = stereo_pair_system(devices);

            let mut names = system.speaker_names();
            names.sort();
            assert_eq!(names, ["Den", "Kitchen"]);
            assert_eq!(system.speaker("Den").unwrap().id.as_str(), "RINCON_LEFT");
            assert!(system
                .speaker_by_id(&SpeakerId::new("RINCON_RIGHT"))
                .is_none());
        }
    }

    /// The group counts the pair once, as the Sonos app does, and the pair's
    /// bonded set still names both speakers.
    #[test]
    fn test_stereo_pair_is_one_group_member() {
        let system = stereo_pair_system(stereo_pair_devices());

        let group = system.group("Kitchen").unwrap();
        let members: Vec<String> = group
            .members()
            .iter()
            .map(|m| m.id.as_str().to_string())
            .collect();
        assert_eq!(members, ["RINCON_KITCHEN", "RINCON_LEFT"]);
        assert_eq!(group.member_count(), 2);
        assert!(group.speaker("Den").is_some());
        assert_eq!(
            group.name.get(),
            Some(sonos_state::GroupName::new("Kitchen + 1"))
        );

        let bonded = system.speaker("Den").unwrap().bonded_set.get().unwrap();
        assert_eq!(bonded.kind, sonos_state::BondKind::StereoPair);
        let ids: Vec<&str> = bonded.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["RINCON_LEFT", "RINCON_RIGHT"]);
    }
}
