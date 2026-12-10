//! # Sonos SDK - Sync-First API for Sonos Control
//!
//! Provides a clean, property-centric API for controlling Sonos devices.
//! All operations are **synchronous** - no async/await required.
//!
//! ## Quick Start
//!
//! ```rust,ignore
//! use sonos_sdk::prelude::*;
//!
//! fn main() -> Result<(), SdkError> {
//!     let sonos = SonosSystem::new()?;
//!
//!     // Direct SOAP calls — no event infrastructure created
//!     let kitchen = sonos.speaker("Kitchen").unwrap();
//!     kitchen.play()?;
//!     let vol = kitchen.volume.fetch()?;
//!
//!     // Fluent navigation
//!     let group = kitchen.group().unwrap();
//!     println!("Kitchen is in group {}", group.id);
//!
//!     // ONLY NOW does the event manager lazily initialize
//!     let _vol = kitchen.volume.watch()?;
//!     for event in sonos.iter() {
//!         // The new value arrives with the event — no cache re-read needed
//!         match &event.change {
//!             PropertyChange::Volume(v) => println!("volume -> {}%", v.value()),
//!             other => println!("{} changed on {}", other.key(), event.speaker_id),
//!         }
//!     }
//!
//!     Ok(())
//! }
//! ```
//!
//! ## Key Features
//!
//! - **Sync-First API**: All methods are synchronous - no async/await required
//! - **Cheap constructor**: `SonosSystem::new()` does discovery only — event infrastructure is lazy
//! - **DOM-like API**: Access properties directly on speaker objects
//! - **Three access patterns**: `get()` for cached, `fetch()` for fresh, `watch()` for reactive,
//!   plus `set()` on writable properties (`speaker.bass.set(Bass::new(3))?`). `watch()` returns
//!   before the first value arrives; `watch_or_fetch()` fetches one if the cache is empty
//! - **Fluent navigation**: `speaker.group()`, `group.speaker("name")`
//! - **Type safety**: All properties are strongly typed
//! - **Resource efficiency**: Shared state management and HTTP connections
//!
//! ## Available Properties
//!
//! Currently implemented:
//! - `volume` - Speaker volume (0-100)
//! - `playback_state` - Current playback state (Playing/Paused/Stopped/Transitioning)
//! - `mute` - Mute state
//! - `bass`, `treble`, `loudness` - EQ settings
//! - `balance` - Left/right balance (the LF and RF channel volumes)
//! - `output_fixed` - Whether the line-out is fixed (volume changes ignored)
//! - `trueplay`, `trueplay_available` - Whether Trueplay room calibration is on,
//!   and whether the speaker has a calibration
//! - `sub_enabled`, `sub_level`, `surround_enabled`, `surround_level`,
//!   `music_surround_level`, `surround_mode`, `night_mode`,
//!   `speech_enhancement` (level 0-4), `speech_enhance_enabled`,
//!   `audio_delay`, `height_channel_level` - Home theater settings
//! - `position` - Current track position
//! - `current_track` - Track metadata
//! - `play_mode` - Repeat / shuffle mode
//! - `crossfade_mode` - Crossfade between tracks
//! - `sleep_timer` - Sleep timer state (fetched when an event says it changed)
//! - `transport_actions` - Which transport actions (play, pause, next...) the source allows
//! - `transport_status` - Whether the transport is OK or the last playback attempt failed
//! - `alarm_running` - Whether an alarm is playing on the group (event-only, no fetch)
//! - `snooze_running` - Whether the running alarm is snoozed (event-only, no fetch)
//! - `valid_play_modes` - Which play modes (shuffle, repeat, crossfade) the source allows
//! - `media_source` - What the group plays from (queue, TV, line-in, Spotify Connect...) and its name
//! - `next_track` - The track that plays after the current one (event-only, no fetch)
//! - `queue_position` - The current track's number and the track count ("3 of 224")
//! - `queue` - The group's queue, every track in play order (read again after
//!   every edit)
//! - `group_membership` - Group id and whether this speaker coordinates it
//! - `battery` - Battery level, charging state and temperature (Roam, Move)
//! - `room_name` - Room name, following a rename in the Sonos app
//! - `software_version` - Firmware version, following a firmware update
//! - `bonded_set` - The stereo pair or home theater the speaker belongs to, and each member's channels
//! - `status_light` - Whether the status light is on
//! - `button_lock` - Whether the physical buttons are locked
//! - `mic_enabled` - Whether the microphone is on (read-only, event-only)
//! - `optical_connected` - Whether an optical cable is plugged in (home-theater
//!   speakers only, read-only, event-only)
//! - `ir_repeater` - IR repeater mode (home-theater speakers only)
//! - `led_feedback` - Whether the status light acknowledges remote commands
//!   (home-theater speakers only; not evented, so `fetch()` to see another
//!   app's change)
//! - `line_in_connected` - Whether a cable is plugged into the line-in jack
//!   (line-in speakers only, read-only, event-only)
//! - `line_in_level` - Line-in input level, left and right (line-in speakers
//!   only, read-only)
//!
//! On the system, for the whole household:
//! - `alarms()` - Every alarm (time, days, room, what it plays), fetched again
//!   whenever one is created, changed or deleted
//! - `favorites()` - Every Sonos favorite (title, what it plays, artwork),
//!   read again whenever one is added, changed or removed
//! - `playlists()` - Every Sonos playlist (title, URI, artwork), read again
//!   whenever one is saved, edited or deleted
//! - `software_update()` - The firmware update Sonos offers the household
//!   (read-only, event-only)
//!
//! ## Architecture
//!
//! ```text
//! sonos-sdk (Sync-First DOM-like API)
//!     ↓
//! sonos-state (State Management)
//!     ↓                    ↓
//! sonos-api           sonos-events (Subscriptions, Callback Server, Polling)
//! (UPnP Operations)        ↓
//!                     sonos-api
//! ```

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

// Main exports
pub use error::SdkError;
pub use group::{Group, GroupChangeResult};
pub use speaker::{PlayMode, Satellite, SeekTarget, Speaker};
pub use system::SonosSystem;

// Re-export the generic PropertyHandle, SpeakerContext, and watch types
pub use property::{
    AlarmsHandle, DiagnosticsHandle, FavoritesHandle, PlaylistsHandle, PropertyHandle, Settable,
    SoftwareUpdateHandle, SpeakerContext, WatchHandle, WatchMode,
};

// Re-export group property handle types
pub use property::{
    GroupContext, GroupFetchable, GroupMuteHandle, GroupNameHandle, GroupPropertyHandle,
    GroupSettable, GroupVolumeChangeableHandle, GroupVolumeHandle,
};

// Re-export response types for action methods
pub use sonos_api::services::av_transport::{
    AddURIToQueueResponse, BecomeCoordinatorOfStandaloneGroupResponse, CreateSavedQueueResponse,
    GetDeviceCapabilitiesResponse, GetRunningAlarmPropertiesResponse,
    RemoveTrackRangeFromQueueResponse, SaveQueueResponse,
};
pub use sonos_api::services::group_rendering_control::SetRelativeGroupVolumeResponse;
pub use sonos_api::services::rendering_control::SetRelativeVolumeResponse;

/// The discovered-device type that the offline test constructors take.
///
/// Discovery itself is internal: consumers get speakers from
/// `SonosSystem::new()`. Only `Device` is exposed, and only under
/// `test-support`, so tests can build the `Vec<Device>` that
/// `SonosSystem::from_devices_offline` and its siblings accept.
#[cfg(feature = "test-support")]
pub mod sonos_discovery {
    pub use ::sonos_discovery::Device;
}

// Re-export commonly used types from sonos-state
pub use sonos_state::{
    Alarm, AlarmRunning, Alarms, AudioDelay, Balance, Bass, Battery, BondKind, BondedMember,
    BondedSet, ButtonLock, ChangeEvent, ChangeIterator, ChangeSource, ChannelRole, ChargingState,
    CrossfadeMode, CurrentTrack, Favorite, FavoriteKind, Favorites, GroupId, GroupMute, GroupName,
    GroupVolume, GroupVolumeChangeable, HeightChannelLevel, IrRepeater, LedFeedback,
    LineInConnected, LineInLevel, Loudness, MediaSource, MicEnabled, MusicSurroundLevel, Mute,
    NextTrack, NightMode, OpticalConnected, OutputFixed, PlaybackSource, PlaybackState, Playlist,
    Playlists, PropertyChange, Queue, QueueItem, QueuePosition, RawVariable, Recurrence, RoomName,
    SatelliteRole, SleepTimer, SnoozeRunning, SoftwareUpdate, SoftwareVersion, SpeakerId,
    SpeechEnhanceEnabled, SpeechEnhancement, StatusLight, SubEnabled, SubLevel, SurroundEnabled,
    SurroundLevel, SurroundMode, TransportActions, TransportStatus, Treble, Trueplay,
    TrueplayAvailable, UpdateItem, ValidPlayModes, Volume, Weekday, WriteOutcome, WriteStamp,
};

/// The property trait, re-exported so downstream crates can write code that is
/// generic over properties.
///
/// Without this a consumer needing `P::KEY` — a UI caching watch handles by
/// `(speaker, property)`, say — has to depend on `sonos-sdk-state` directly and
/// reach past this facade into a crate documented as an implementation detail.
/// That also puts the trait's breaking changes outside this crate's version
/// contract, since `sonos-sdk-state` is not covered by its semver gate.
pub use sonos_state::{Property, SonosProperty};

// Public modules
pub mod prelude;

// Internal modules
mod cache;
mod error;
mod group;
pub mod property;
mod refresh;
mod speaker;
mod system;

/// Locks `127.0.0.1:1400` for the life of the returned file, for a test that
/// sends a request there. The same file as sonos-events' `speaker_port`, whose
/// fake speakers listen on that port: a request from here, sent while another
/// checkout's sonos-events tests run, would land on one of them and break it.
#[cfg(test)]
fn speaker_port() -> std::fs::File {
    let path = std::env::temp_dir().join("sonos-sdk-port-1400.lock");
    let file = std::fs::File::create(&path).expect("create the port lock file");
    file.lock().expect("lock the port lock file");
    file
}
