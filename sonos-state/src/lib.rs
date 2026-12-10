//! Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Not intended for direct use.
//!
//! Sonos State Management
//!
//! A sync-first state management system for Sonos devices.
//!
//! # Features
//!
//! - **Sync API**: All operations are synchronous - no async/await required
//! - **Type-safe State**: Strongly typed properties with automatic change detection
//! - **Change Events**: Blocking iterator over property changes
//! - **Watch Pattern**: Register for property changes, iterate to receive them
//!
//! # Quick Start
//!
//! ```rust,ignore
//! use sonos_state::{StateManager, Volume, SpeakerId};
//! use sonos_discovery;
//!
//! // Create state manager (sync - no .await!)
//! let manager = StateManager::new();
//!
//! // Add discovered devices
//! let devices = sonos_discovery::get();
//! manager.add_devices(devices)?;
//!
//! // Get current property value
//! let speaker_id = SpeakerId::new("RINCON_123");
//! if let Some(vol) = manager.get_property::<Volume>(&speaker_id) {
//!     println!("Current volume: {}%", vol.0);
//! }
//!
//! // Watch for changes
//! manager.register_watch(&speaker_id, "volume");
//!
//! // Blocking iteration over changes
//! for event in manager.iter() {
//!     println!("{} changed on {}", event.property_key, event.speaker_id);
//!     if let Some(vol) = manager.get_property::<Volume>(&event.speaker_id) {
//!         println!("New volume: {}%", vol.0);
//!     }
//! }
//! ```
//!
//! # Non-blocking Iteration
//!
//! ```rust,ignore
//! // Check for events without blocking
//! for event in manager.iter().try_iter() {
//!     println!("Event: {:?}", event);
//! }
//!
//! // Wait with timeout
//! if let Some(event) = manager.iter().recv_timeout(Duration::from_secs(1)) {
//!     println!("Got event: {:?}", event);
//! }
//! ```

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

// Core modules
pub mod model;
pub mod property;

// Event decoding
pub mod decoder;
mod diagnostic;
mod replication_filter;

// Event processing
mod coordinator_watch;
pub(crate) mod event_worker;

// Sync-first API
pub mod iter;
pub mod state;

// Error types
pub mod error;

// ============================================================================
// Re-exports - Main API
// ============================================================================

// State manager
pub use state::{
    ChangeEvent, ChangeSource, EventInitFn, RefreshFn, StateManager, WriteOutcome, WriteStamp,
};

// Change iterator
pub use iter::ChangeIterator;

// Properties
pub use property::{
    Alarm, AlarmRunning, Alarms, AudioDelay, Balance, Bass, Battery, BondKind, BondedMember,
    BondedSet, ButtonLock, ChannelRole, ChargingState, CrossfadeMode, CurrentTrack, Favorite,
    FavoriteKind, Favorites, GroupInfo, GroupMembership, GroupMute, GroupName, GroupVolume,
    GroupVolumeChangeable, HeightChannelLevel, IrRepeater, LedFeedback, LineInConnected,
    LineInLevel, Loudness, MediaSource, MicEnabled, MusicSurroundLevel, Mute, NextTrack, NightMode,
    OpticalConnected, OutputFixed, PlayMode, PlaybackSource, PlaybackState, Playlist, Playlists,
    Position, Property, Queue, QueueItem, QueuePosition, Recurrence, RoomName, SleepTimer,
    SnoozeRunning, SoftwareUpdate, SoftwareVersion, SonosProperty, SpeechEnhanceEnabled,
    SpeechEnhancement, StatusLight, SubEnabled, SubLevel, SurroundEnabled, SurroundLevel,
    SurroundMode, Topology, TransportActions, TransportStatus, Treble, Trueplay, TrueplayAvailable,
    UpdateItem, ValidPlayModes, Volume, Weekday,
};

// Model types
pub use model::{GroupId, SatelliteMember, SatelliteRole, SpeakerId};

// Event decoder
pub use decoder::{decode_topology_event, parse_track_metadata, PropertyChange, TopologyChanges};
pub use diagnostic::RawVariable;

// Error types
pub use error::StateError;

/// Held by a `watch()` for as long as its UPnP subscription should stay open.
pub use sonos_events::WatchGuard;

pub use coordinator_watch::CoordinatorWatch;
