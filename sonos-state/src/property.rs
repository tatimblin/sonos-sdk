//! Property trait and built-in properties for Sonos state management
//!
//! Properties are the fundamental unit of state in sonos-state. Each property:
//! - Has a unique key for identification (`Property::KEY`)
//! - Belongs to a scope (Speaker, Group, or System)
//! - Is associated with a UPnP service (for subscription hints)
//! - Can be watched for changes

use serde::{Deserialize, Serialize};
use sonos_api::services::content_directory::DidlObject;
use sonos_api::services::zone_group_topology::ZoneGroupInfo;
use sonos_api::Service;
use std::sync::Arc;

use crate::model::{channel_map_entries, GroupId, SatelliteRole, SpeakerId, SpeakerInfo};

// ============================================================================
// Base Property trait
// ============================================================================

/// Marker trait for values that can be stored and watched
///
/// Properties must be:
/// - `Clone`: for copying values to watchers
/// - `Send + Sync`: for thread-safe access
/// - `PartialEq`: for change detection (only emit when the value actually changes)
/// - `'static`: for type-erased storage keyed by `TypeId`
pub trait Property: Clone + Send + Sync + PartialEq + 'static {
    /// Unique key identifying this property type
    ///
    /// Used for debugging, logging, and filtering change events. Must be unique
    /// across the properties registered in one store — e.g. `"volume"`, `"mute"`.
    const KEY: &'static str;
}

// ============================================================================
// Sonos-specific Extensions
// ============================================================================

/// Scope of a property - determines where it's stored and how it's queried
///
/// `#[non_exhaustive]`, so a scope (such as household-wide) can be added
/// without a breaking change. A `match` outside this crate needs a wildcard arm:
///
/// ```compile_fail
/// use sonos_state::property::Scope;
///
/// fn label(scope: Scope) -> &'static str {
///     match scope {
///         Scope::Speaker => "speaker",
///         Scope::Group => "group",
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Scope {
    /// Property belongs to individual speakers (e.g., volume, mute)
    Speaker,
    /// Property belongs to groups/zones (e.g., group playback state)
    Group,
    /// Property belongs to the whole household and every speaker reports the
    /// same value (e.g., the alarm list). Stored once: reading it through any
    /// speaker gives the same value.
    System,
}

/// Extension trait for Sonos-specific property metadata
///
/// Extends the base [`Property`] trait with Sonos-specific
/// information about scope and UPnP service.
///
/// # Example
///
/// ```rust,ignore
/// #[derive(Clone, PartialEq, Debug)]
/// pub struct Volume(pub u8);
///
/// impl Property for Volume {
///     const KEY: &'static str = "volume";
/// }
///
/// impl SonosProperty for Volume {
///     const SCOPE: Scope = Scope::Speaker;
///     const SERVICE: Service = Service::RenderingControl;
/// }
/// ```
pub trait SonosProperty: Property {
    /// Scope of this property
    const SCOPE: Scope;

    /// UPnP service this property comes from
    ///
    /// Used for subscription hints - to know which services need subscriptions
    /// when this property is being watched.
    const SERVICE: Service;

    /// Wrap this value in its [`PropertyChange`] variant, for the change event
    /// payload.
    ///
    /// Returns `None` for a property that has no variant. Every built-in
    /// property has one. Such a property would still update the store; it just
    /// could not be carried in a `ChangeEvent`, so no event is emitted for it.
    ///
    /// Defaulted to `None` so adding a property does not silently gain a wrong
    /// payload — a new watchable property must opt in explicitly, and the
    /// missing-variant path logs.
    ///
    /// [`PropertyChange`]: crate::decoder::PropertyChange
    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        None
    }
}

// ============================================================================
// Speaker-scoped Properties (from RenderingControl)
// ============================================================================

/// Master volume level (0-100)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Volume(pub u8);

impl Property for Volume {
    const KEY: &'static str = "volume";
}

impl SonosProperty for Volume {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Volume(self.clone()))
    }
}

impl Volume {
    pub fn new(value: u8) -> Self {
        Self(value.min(100))
    }

    pub fn value(&self) -> u8 {
        self.0
    }
}

/// Master mute state
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mute(pub bool);

impl Property for Mute {
    const KEY: &'static str = "mute";
}

impl SonosProperty for Mute {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Mute(self.clone()))
    }
}

impl Mute {
    pub fn new(muted: bool) -> Self {
        Self(muted)
    }

    pub fn is_muted(&self) -> bool {
        self.0
    }
}

/// Bass EQ setting (-10 to +10)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bass(pub i8);

impl Property for Bass {
    const KEY: &'static str = "bass";
}

impl SonosProperty for Bass {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Bass(self.clone()))
    }
}

impl Bass {
    pub fn new(value: i8) -> Self {
        Self(value.clamp(-10, 10))
    }

    pub fn value(&self) -> i8 {
        self.0
    }
}

/// Treble EQ setting (-10 to +10)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Treble(pub i8);

impl Property for Treble {
    const KEY: &'static str = "treble";
}

impl SonosProperty for Treble {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Treble(self.clone()))
    }
}

impl Treble {
    pub fn new(value: i8) -> Self {
        Self(value.clamp(-10, 10))
    }

    pub fn value(&self) -> i8 {
        self.0
    }
}

/// Loudness compensation setting
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Loudness(pub bool);

impl Property for Loudness {
    const KEY: &'static str = "loudness";
}

impl SonosProperty for Loudness {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Loudness(self.clone()))
    }
}

impl Loudness {
    pub fn new(enabled: bool) -> Self {
        Self(enabled)
    }

    pub fn is_enabled(&self) -> bool {
        self.0
    }
}

/// Whether the speaker's line-out is fixed.
///
/// While `true`, the speaker sends its line-out at full level and ignores
/// volume changes, leaving volume to the amplifier it feeds. Only line-out
/// devices (Connect, Port) can turn it on; every other speaker reports `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputFixed(pub bool);

impl Property for OutputFixed {
    const KEY: &'static str = "output_fixed";
}

impl SonosProperty for OutputFixed {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::OutputFixed(*self))
    }
}

impl OutputFixed {
    pub fn new(fixed: bool) -> Self {
        Self(fixed)
    }

    pub fn is_fixed(&self) -> bool {
        self.0
    }
}

/// Whether the speaker applies its Trueplay tuning (`SonarEnabled`).
///
/// Trueplay is Sonos's room calibration. It can only be on when the speaker
/// holds a calibration ([`TrueplayAvailable`]); a speaker that was never
/// tuned reports `false` for both. Switching it changes other settings the
/// tuning owns: on a Playbar with surrounds, turning it off also moved the
/// rear audio delays (`AudioDelayLeftRear`/`AudioDelayRightRear`) from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trueplay(pub bool);

impl Property for Trueplay {
    const KEY: &'static str = "trueplay";
}

impl SonosProperty for Trueplay {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Trueplay(*self))
    }
}

impl Trueplay {
    pub fn new(enabled: bool) -> Self {
        Self(enabled)
    }

    pub fn is_enabled(&self) -> bool {
        self.0
    }
}

/// Whether the speaker holds a Trueplay calibration
/// (`SonarCalibrationAvailable`).
///
/// It becomes `true` once the room has been tuned from the Sonos app, and
/// stays `true` while [`Trueplay`] is switched off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrueplayAvailable(pub bool);

impl Property for TrueplayAvailable {
    const KEY: &'static str = "trueplay_available";
}

impl SonosProperty for TrueplayAvailable {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::TrueplayAvailable(*self))
    }
}

impl TrueplayAvailable {
    pub fn new(available: bool) -> Self {
        Self(available)
    }

    pub fn is_available(&self) -> bool {
        self.0
    }
}

/// Left/right balance: the volume of the left (`LF`) and right (`RF`) channels,
/// 0-100 each.
///
/// Sonos keeps the app's balance slider here, apart from the Master volume.
/// Centred is 100 on both sides; moving the slider lowers the far side, so
/// `left: 0, right: 100` plays only the right channel. A bonded satellite
/// reports its Master volume on both sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Balance {
    pub left: u8,
    pub right: u8,
}

impl Property for Balance {
    const KEY: &'static str = "balance";
}

impl SonosProperty for Balance {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Balance(*self))
    }
}

impl Balance {
    /// Both channels at full volume.
    pub const CENTER: Self = Self {
        left: 100,
        right: 100,
    };

    /// Each channel is clamped to 0-100.
    pub fn new(left: u8, right: u8) -> Self {
        Self {
            left: left.min(100),
            right: right.min(100),
        }
    }

    /// The slider position from -100 (fully left) through 0 (centred) to 100
    /// (fully right): one side at 100 and the other lowered by `position`.
    pub fn from_position(position: i8) -> Self {
        let offset = position.unsigned_abs().min(100);
        if position < 0 {
            Self::new(100, 100 - offset)
        } else {
            Self::new(100 - offset, 100)
        }
    }

    /// The slider position, `right - left`: -100 fully left, 0 centred, 100
    /// fully right.
    pub fn position(&self) -> i8 {
        // Clamped to 100, so the difference fits in an i8.
        (i16::from(self.right.min(100)) - i16::from(self.left.min(100))) as i8
    }
}

// ============================================================================
// Speaker-scoped home theater settings (from RenderingControl GetEQ/SetEQ)
// ============================================================================
//
// Settings on a soundbar, or on a speaker with a bonded sub. A soundbar reports
// every one of them, sub settings included, whether or not that hardware is
// bonded: check `Speaker::satellites()` before showing one.

/// An on/off home theater setting.
macro_rules! home_theater_switch {
    ($(#[$doc:meta])* $name:ident, $key:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub struct $name(pub bool);

        impl Property for $name {
            const KEY: &'static str = $key;
        }

        impl SonosProperty for $name {
            const SCOPE: Scope = Scope::Speaker;
            const SERVICE: Service = Service::RenderingControl;

            fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
                Some(crate::decoder::PropertyChange::$name(*self))
            }
        }

        impl $name {
            pub fn new(enabled: bool) -> Self {
                Self(enabled)
            }

            pub fn is_enabled(&self) -> bool {
                self.0
            }
        }
    };
}

/// A home theater level, clamped to `$min..=$max`.
macro_rules! home_theater_level {
    ($(#[$doc:meta])* $name:ident, $ty:ty, $key:literal, $min:literal, $max:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub struct $name(pub $ty);

        impl Property for $name {
            const KEY: &'static str = $key;
        }

        impl SonosProperty for $name {
            const SCOPE: Scope = Scope::Speaker;
            const SERVICE: Service = Service::RenderingControl;

            fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
                Some(crate::decoder::PropertyChange::$name(*self))
            }
        }

        impl $name {
            /// Lowest accepted value.
            pub const MIN: $ty = $min;
            /// Highest accepted value.
            pub const MAX: $ty = $max;

            pub fn new(value: $ty) -> Self {
                Self(value.clamp(Self::MIN, Self::MAX))
            }

            pub fn value(&self) -> $ty {
                self.0
            }
        }
    };
}

home_theater_switch!(
    /// Whether the bonded sub plays.
    SubEnabled,
    "sub_enabled"
);
home_theater_level!(
    /// Sub level (-15 to +15).
    SubLevel,
    i8,
    "sub_level",
    -15,
    15
);
home_theater_switch!(
    /// Whether the bonded surrounds play.
    SurroundEnabled,
    "surround_enabled"
);
home_theater_level!(
    /// Surround level while playing TV (-15 to +15).
    SurroundLevel,
    i8,
    "surround_level",
    -15,
    15
);
home_theater_level!(
    /// Surround level while playing music (-15 to +15).
    MusicSurroundLevel,
    i8,
    "music_surround_level",
    -15,
    15
);
home_theater_switch!(
    /// Night mode: quieter loud passages and louder quiet ones.
    NightMode,
    "night_mode"
);
home_theater_level!(
    /// Speech enhancement level from `DialogLevel`, 0 (off) to 4.
    ///
    /// Most soundbars report only 0 and 1 (on). Newer ones (Arc Ultra) report
    /// 1 to 4 for low to max. Read it with [`is_on`](Self::is_on) to treat
    /// every non-zero level as on.
    SpeechEnhancement,
    u8,
    "speech_enhancement",
    0,
    4
);

impl SpeechEnhancement {
    /// Whether speech enhancement is on at any level.
    pub fn is_on(&self) -> bool {
        self.0 != 0
    }
}

home_theater_switch!(
    /// The separate speech enhancement switch (`SpeechEnhanceEnabled`) that
    /// newer soundbars report beside their [`SpeechEnhancement`] level. Older
    /// soundbars (Playbar, Amp) always report `false`.
    SpeechEnhanceEnabled,
    "speech_enhance_enabled"
);
home_theater_level!(
    /// Audio delay (lip sync), 0 to 5.
    AudioDelay,
    u8,
    "audio_delay",
    0,
    5
);
home_theater_level!(
    /// Height (Atmos) channel level (-10 to +10). Meaningful on Atmos
    /// soundbars and the Era 300, but other players report it too.
    HeightChannelLevel,
    i8,
    "height_channel_level",
    -10,
    10
);

/// How the surrounds play music.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SurroundMode {
    /// Surrounds add ambience at a lower level (`0`).
    Ambient,
    /// Surrounds play at full volume (`1`).
    Full,
}

impl Property for SurroundMode {
    const KEY: &'static str = "surround_mode";
}

impl SonosProperty for SurroundMode {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::RenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::SurroundMode(*self))
    }
}

impl SurroundMode {
    /// Parse the device value: `0` is ambient, `1` full; anything else `None`.
    pub fn from_value(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Ambient),
            1 => Some(Self::Full),
            _ => None,
        }
    }

    /// The device value.
    pub fn value(self) -> i32 {
        match self {
            Self::Ambient => 0,
            Self::Full => 1,
        }
    }
}

// ============================================================================
// Group-scoped Properties (from GroupRenderingControl)
// ============================================================================

/// Group master volume level (0-100)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupVolume(pub u16);

impl Property for GroupVolume {
    const KEY: &'static str = "group_volume";
}

impl SonosProperty for GroupVolume {
    const SCOPE: Scope = Scope::Group;
    const SERVICE: Service = Service::GroupRenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::GroupVolume(self.clone()))
    }
}

impl GroupVolume {
    pub fn new(value: u16) -> Self {
        Self(value.min(100))
    }

    pub fn value(&self) -> u16 {
        self.0
    }
}

/// Group master mute state
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupMute(pub bool);

impl Property for GroupMute {
    const KEY: &'static str = "group_mute";
}

impl SonosProperty for GroupMute {
    const SCOPE: Scope = Scope::Group;
    const SERVICE: Service = Service::GroupRenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::GroupMute(self.clone()))
    }
}

impl GroupMute {
    pub fn new(muted: bool) -> Self {
        Self(muted)
    }

    pub fn is_muted(&self) -> bool {
        self.0
    }
}

/// Whether the group volume can be changed
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupVolumeChangeable(pub bool);

impl Property for GroupVolumeChangeable {
    const KEY: &'static str = "group_volume_changeable";
}

impl SonosProperty for GroupVolumeChangeable {
    const SCOPE: Scope = Scope::Group;
    const SERVICE: Service = Service::GroupRenderingControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::GroupVolumeChangeable(
            self.clone(),
        ))
    }
}

impl GroupVolumeChangeable {
    pub fn new(changeable: bool) -> Self {
        Self(changeable)
    }

    pub fn is_changeable(&self) -> bool {
        self.0
    }
}

/// The group's name, as the Sonos app shows it: the coordinator's room name,
/// followed by `+ N` when N other rooms are grouped with it (`"Bedroom + 3"`)
///
/// This is the `ZoneGroupName` the coordinator reports. It is built from the
/// ZoneGroupTopology state rather than read from that variable, because only
/// the coordinator sends it while every speaker sends the state. A speaker
/// that is not a room of its own (the second speaker of a stereo pair) is not
/// counted. The name follows a rename of the coordinator's room and every
/// regroup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupName(pub String);

impl Property for GroupName {
    const KEY: &'static str = "group_name";
}

impl SonosProperty for GroupName {
    const SCOPE: Scope = Scope::Group;
    const SERVICE: Service = Service::ZoneGroupTopology;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::GroupName(self.clone()))
    }
}

impl GroupName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// The name of `group`, or `None` when its coordinator is not one of its
    /// members.
    pub fn from_zone_group(group: &ZoneGroupInfo) -> Option<Self> {
        let coordinator = group
            .members
            .iter()
            .find(|member| member.uuid == group.coordinator)?;
        let others = group
            .members
            .iter()
            .filter(|member| member.uuid != group.coordinator && member.invisible != "1")
            .count();
        Some(match others {
            0 => Self::new(&coordinator.zone_name),
            n => Self(format!("{} + {n}", coordinator.zone_name)),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for GroupName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

// ============================================================================
// Speaker-scoped Properties (from AVTransport)
// ============================================================================

/// Current playback state
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PlaybackState {
    Playing,
    Paused,
    Stopped,
    Transitioning,
}

impl Property for PlaybackState {
    const KEY: &'static str = "playback_state";
}

impl SonosProperty for PlaybackState {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::PlaybackState(self.clone()))
    }
}

impl PlaybackState {
    /// Parse a UPnP `TransportState` value, case-insensitively.
    ///
    /// The one mapping used for both events and `GetTransportInfo` responses.
    /// Anything unrecognised, `TRANSITIONING` included, maps to
    /// `Transitioning`: a state we cannot read is not evidence that playback
    /// stopped.
    pub fn from_transport_state(state: &str) -> Self {
        match state.to_uppercase().as_str() {
            "PLAYING" => PlaybackState::Playing,
            "PAUSED_PLAYBACK" | "PAUSED" => PlaybackState::Paused,
            "STOPPED" => PlaybackState::Stopped,
            _ => PlaybackState::Transitioning,
        }
    }

    pub fn is_playing(&self) -> bool {
        matches!(self, PlaybackState::Playing)
    }

    pub fn is_paused(&self) -> bool {
        matches!(self, PlaybackState::Paused)
    }

    pub fn is_stopped(&self) -> bool {
        matches!(self, PlaybackState::Stopped)
    }
}

/// Whether the transport is healthy or the last playback attempt failed
///
/// Carried as `TransportStatus` in AVTransport `LastChange` events and read as
/// `CurrentTransportStatus` by `GetTransportInfo`, the call that also gives
/// [`PlaybackState`]. A healthy transport reports `OK`; UPnP defines
/// `ERROR_OCCURRED` for a failure, and any other value is kept verbatim.
///
/// Like [`PlaybackState`] it is the group coordinator's: a member reads the
/// coordinator's copy.
///
/// ```
/// # use sonos_state::TransportStatus;
/// assert_eq!(TransportStatus::from_upnp("OK"), TransportStatus::Ok);
/// assert!(!TransportStatus::from_upnp("ERROR_OCCURRED").is_ok());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TransportStatus {
    /// `OK`
    Ok,
    /// `ERROR_OCCURRED`
    ErrorOccurred,
    /// A status this version doesn't recognise, kept verbatim.
    Other(String),
}

impl Property for TransportStatus {
    const KEY: &'static str = "transport_status";
}

impl SonosProperty for TransportStatus {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::TransportStatus(
            self.clone(),
        ))
    }
}

impl TransportStatus {
    /// Parse a UPnP `TransportStatus` value, case-insensitively. Used for both
    /// events and `GetTransportInfo` responses.
    pub fn from_upnp(status: &str) -> Self {
        let status = status.trim();
        if status.eq_ignore_ascii_case("OK") {
            Self::Ok
        } else if status.eq_ignore_ascii_case("ERROR_OCCURRED") {
            Self::ErrorOccurred
        } else {
            Self::Other(status.to_string())
        }
    }

    /// Whether the status is `OK`. Anything else, including a status this
    /// version doesn't recognise, is not.
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }
}

impl std::fmt::Display for TransportStatus {
    /// The status as Sonos writes it
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ok => "OK",
            Self::ErrorOccurred => "ERROR_OCCURRED",
            Self::Other(status) => status,
        })
    }
}

/// Whether an alarm is playing on the group (`AlarmRunning`)
///
/// Every AVTransport `LastChange` NOTIFY carries it as `r:AlarmRunning`
/// (`0`/`1`), so the subscription's first NOTIFY fills it. Event-only: no
/// action returns it. `GetRunningAlarmProperties` gives the running alarm's id
/// and fails with UPnP error 800 when none is running.
///
/// The group coordinator's, like [`PlaybackState`]: a member reads the
/// coordinator's copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmRunning(pub bool);

impl Property for AlarmRunning {
    const KEY: &'static str = "alarm_running";
}

impl SonosProperty for AlarmRunning {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::AlarmRunning(*self))
    }
}

impl AlarmRunning {
    pub fn new(running: bool) -> Self {
        Self(running)
    }

    pub fn is_running(&self) -> bool {
        self.0
    }
}

/// Whether the running alarm is snoozed (`SnoozeRunning`)
///
/// Carried as `r:SnoozeRunning` (`0`/`1`) in every AVTransport `LastChange`
/// NOTIFY. Event-only and the group coordinator's, like [`AlarmRunning`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnoozeRunning(pub bool);

impl Property for SnoozeRunning {
    const KEY: &'static str = "snooze_running";
}

impl SonosProperty for SnoozeRunning {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::SnoozeRunning(*self))
    }
}

impl SnoozeRunning {
    pub fn new(snoozed: bool) -> Self {
        Self(snoozed)
    }

    pub fn is_running(&self) -> bool {
        self.0
    }
}

/// Playback position and duration, as of the last time it was read
///
/// Not evented in practice: Sonos AVTransport events do not carry `RelTime`,
/// so the value comes from `GetPositionInfo` (a fetch). While a position is
/// watched, the SDK fetches it again when the watch starts and whenever the
/// coordinator's track or transport state changes — the moments it jumps.
/// Between those, `position_ms` is a snapshot and does not advance in the
/// cache; a UI that shows progress should interpolate from it while playing.
///
/// `#[non_exhaustive]`, so a new field is not a breaking change. Outside this
/// crate, build one with [`Position::new`]; a struct literal does not compile:
///
/// ```compile_fail
/// use sonos_state::Position;
///
/// let position = Position { position_ms: 0, duration_ms: 1_000 };
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Position {
    /// Current position in milliseconds
    pub position_ms: u64,
    /// Total duration in milliseconds
    pub duration_ms: u64,
}

impl Property for Position {
    const KEY: &'static str = "position";
}

impl SonosProperty for Position {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Position(self.clone()))
    }
}

impl Position {
    pub fn new(position_ms: u64, duration_ms: u64) -> Self {
        Self {
            position_ms,
            duration_ms,
        }
    }

    /// Get position as a fraction (0.0 to 1.0)
    pub fn progress(&self) -> f64 {
        if self.duration_ms == 0 {
            0.0
        } else {
            (self.position_ms as f64) / (self.duration_ms as f64)
        }
    }

    /// Parse time string (HH:MM:SS or HH:MM:SS.mmm) to milliseconds
    pub fn parse_time_to_ms(time_str: &str) -> Option<u64> {
        if !time_str.contains(':') {
            return None;
        }

        let parts: Vec<&str> = time_str.split(':').collect();
        if parts.len() != 3 {
            return None;
        }

        let hours: u64 = parts[0].parse().ok()?;
        let minutes: u64 = parts[1].parse().ok()?;

        let seconds_parts: Vec<&str> = parts[2].split('.').collect();
        let seconds: u64 = seconds_parts[0].parse().ok()?;
        let millis: u64 = seconds_parts
            .get(1)
            .and_then(|m| m.parse().ok())
            .unwrap_or(0);

        Some((hours * 3600 + minutes * 60 + seconds) * 1000 + millis)
    }
}

/// Information about the currently playing track
///
/// `#[non_exhaustive]` so fields can be added without a breaking change.
/// Outside this crate a struct literal does not compile, and neither does
/// struct-update syntax (`CurrentTrack { title: .., ..CurrentTrack::new() }`).
/// Start from [`CurrentTrack::new`] and chain a `with_*` setter for each field
/// you need; the text setters take anything that converts into a `String`:
///
/// ```
/// # use sonos_state::CurrentTrack;
/// let track = CurrentTrack::new()
///     .with_title("Song")
///     .with_artist("Artist")
///     .with_album("Album")
///     .with_album_art_uri("/getaa?s=1&u=x-sonos-spotify")
///     .with_uri(String::from("x-sonos-spotify:track"))
///     .with_duration_ms(164_000);
/// assert_eq!(track.display(), "Artist - Song");
/// assert_eq!(track.title.as_deref(), Some("Song"));
/// assert_eq!(track.artist.as_deref(), Some("Artist"));
/// assert_eq!(track.album.as_deref(), Some("Album"));
/// assert_eq!(track.album_art_uri.as_deref(), Some("/getaa?s=1&u=x-sonos-spotify"));
/// assert_eq!(track.uri.as_deref(), Some("x-sonos-spotify:track"));
/// assert_eq!(track.duration_ms, Some(164_000));
/// ```
///
/// Assigning the public fields of a `mut` binding also works.
///
/// ```compile_fail
/// use sonos_state::CurrentTrack;
///
/// let track = CurrentTrack {
///     title: Some("Song".to_string()),
///     ..CurrentTrack::new()
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CurrentTrack {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_art_uri: Option<String>,
    pub uri: Option<String>,
    /// The track's length in milliseconds (`CurrentTrackDuration`).
    ///
    /// `None` when the source has no length to report: a radio stream,
    /// Spotify Connect, TV or line-in (`""` or `NOT_IMPLEMENTED`), and
    /// nothing loaded (`0:00:00`). Unlike [`Position`], it arrives on every
    /// track change event, so it is current without a fetch.
    pub duration_ms: Option<u64>,
}

impl Property for CurrentTrack {
    const KEY: &'static str = "current_track";
}

impl SonosProperty for CurrentTrack {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::CurrentTrack(self.clone()))
    }
}

impl CurrentTrack {
    /// An empty track: every field `None`.
    pub fn new() -> Self {
        Self {
            title: None,
            artist: None,
            album: None,
            album_art_uri: None,
            uri: None,
            duration_ms: None,
        }
    }

    /// Set [`title`](Self::title).
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Set [`artist`](Self::artist).
    pub fn with_artist(mut self, artist: impl Into<String>) -> Self {
        self.artist = Some(artist.into());
        self
    }

    /// Set [`album`](Self::album).
    pub fn with_album(mut self, album: impl Into<String>) -> Self {
        self.album = Some(album.into());
        self
    }

    /// Set [`album_art_uri`](Self::album_art_uri).
    pub fn with_album_art_uri(mut self, album_art_uri: impl Into<String>) -> Self {
        self.album_art_uri = Some(album_art_uri.into());
        self
    }

    /// Set [`uri`](Self::uri).
    pub fn with_uri(mut self, uri: impl Into<String>) -> Self {
        self.uri = Some(uri.into());
        self
    }

    /// Set [`duration_ms`](Self::duration_ms).
    pub fn with_duration_ms(mut self, duration_ms: u64) -> Self {
        self.duration_ms = Some(duration_ms);
        self
    }

    /// Check if the track has any meaningful content
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.artist.is_none() && self.uri.is_none()
    }

    /// Classify where this track is coming from, based on its URI.
    ///
    /// Returns `None` when the track has no URI. See [`PlaybackSource`].
    pub fn source(&self) -> Option<PlaybackSource> {
        PlaybackSource::from_uri(self.uri.as_deref()?)
    }

    /// Get a display string for the track
    pub fn display(&self) -> String {
        track_display(self.artist.as_deref(), self.title.as_deref())
    }

    /// Album art as an absolute URL, resolved against the speaker that
    /// reported the track.
    ///
    /// Speakers report `album_art_uri` either as an absolute URL (typically
    /// from a streaming service) or as a path on the speaker itself, such as
    /// `/getaa?s=1&u=...`. A path is joined to `http://{speaker_ip}:1400`;
    /// an absolute URL is returned unchanged. IPv6 addresses are bracketed.
    ///
    /// ```
    /// # use sonos_state::CurrentTrack;
    /// let track = CurrentTrack::new().with_album_art_uri("/getaa?s=1&u=x-sonos-spotify");
    /// assert_eq!(
    ///     track.album_art_url("192.168.1.20".parse().unwrap()).as_deref(),
    ///     Some("http://192.168.1.20:1400/getaa?s=1&u=x-sonos-spotify"),
    /// );
    /// ```
    pub fn album_art_url(&self, speaker_ip: std::net::IpAddr) -> Option<String> {
        absolute_album_art_url(self.album_art_uri.as_deref()?, speaker_ip)
    }
}

impl Default for CurrentTrack {
    fn default() -> Self {
        Self::new()
    }
}

/// `"{artist} - {title}"`, or whichever of the two is known, or `"Unknown"`.
fn track_display(artist: Option<&str>, title: Option<&str>) -> String {
    match (artist, title) {
        (Some(artist), Some(title)) => format!("{artist} - {title}"),
        (None, Some(title)) => title.to_string(),
        (Some(artist), None) => artist.to_string(),
        (None, None) => "Unknown".to_string(),
    }
}

/// Resolve an `albumArtURI` against the speaker that reported it: a path is
/// joined to `http://{speaker_ip}:1400`, an absolute URL is kept as it is.
fn absolute_album_art_url(uri: &str, speaker_ip: std::net::IpAddr) -> Option<String> {
    let uri = uri.trim();
    if uri.is_empty() {
        return None;
    }
    if uri.contains("://") {
        return Some(uri.to_string());
    }
    let origin = std::net::SocketAddr::new(speaker_ip, 1400);
    let separator = if uri.starts_with('/') { "" } else { "/" };
    Some(format!("http://{origin}{separator}{uri}"))
}

/// The track that plays after the current one ("up next")
///
/// Carried as `NextTrackURI` and `NextTrackMetaData` (DIDL-Lite) in
/// AVTransport `LastChange` events. Every AVTransport NOTIFY carries both, so
/// the value follows a track change, a seek to another track and a queue
/// edit. On a source with no next track (the last track of the queue,
/// Spotify Connect, line-in, TV) both are empty and the value
/// [`is_empty`](Self::is_empty).
///
/// No action returns it: `GetPositionInfo` reports only the current track,
/// and `GetMediaInfo`'s `NextURI` is a different variable
/// (`NextAVTransportURI`). So it only ever arrives on an event: the first
/// NOTIFY of an AVTransport subscription carries it. Polling never fills it.
///
/// The next track is the group coordinator's. A group member reports an empty
/// one for itself, so a member reads the coordinator's copy, as it does for
/// [`CurrentTrack`].
///
/// It has the same fields as [`CurrentTrack`] except `duration_ms`, and is its
/// own type because the store keeps one value per property type.
///
/// `#[non_exhaustive]`: build one with [`NextTrack::new`] and the `with_*`
/// setters, or parse the device's values with [`NextTrack::from_upnp`].
///
/// ```
/// # use sonos_state::NextTrack;
/// let next = NextTrack::from_upnp(
///     "x-sonos-spotify:spotify%3atrack%3a1oEq?sid=12",
///     r#"<DIDL-Lite><item><dc:title>Silver Lining</dc:title><dc:creator>Henriette</dc:creator></item></DIDL-Lite>"#,
/// );
/// assert_eq!(next.display(), "Henriette - Silver Lining");
///
/// let none = NextTrack::from_upnp("", "");
/// assert!(none.is_empty() && none.uri.is_none());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct NextTrack {
    /// Track title (`dc:title`)
    pub title: Option<String>,
    /// Artist (`dc:creator`, else `r:albumArtist`)
    pub artist: Option<String>,
    /// Album (`upnp:album`)
    pub album: Option<String>,
    /// Album art as the device reports it, often a path on the speaker; see
    /// [`NextTrack::album_art_url`]
    pub album_art_uri: Option<String>,
    /// The track URI; `None` when there is no next track
    pub uri: Option<String>,
}

impl Property for NextTrack {
    const KEY: &'static str = "next_track";
}

impl SonosProperty for NextTrack {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::NextTrack(self.clone()))
    }
}

impl NextTrack {
    /// No next track: every field `None`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse `NextTrackURI` and `NextTrackMetaData` as the device sends them.
    /// Never fails: an empty URI reads as `None`, and metadata that is empty,
    /// `NOT_IMPLEMENTED` or will not parse leaves the other fields `None`.
    pub fn from_upnp(uri: &str, metadata: &str) -> Self {
        let (title, artist, album, album_art_uri) =
            crate::decoder::parse_track_metadata(Some(metadata));
        let uri = uri.trim();
        Self {
            title,
            artist,
            album,
            album_art_uri,
            uri: (!uri.is_empty()).then(|| uri.to_string()),
        }
    }

    /// Set [`title`](Self::title).
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Set [`artist`](Self::artist).
    pub fn with_artist(mut self, artist: impl Into<String>) -> Self {
        self.artist = Some(artist.into());
        self
    }

    /// Set [`album`](Self::album).
    pub fn with_album(mut self, album: impl Into<String>) -> Self {
        self.album = Some(album.into());
        self
    }

    /// Set [`album_art_uri`](Self::album_art_uri).
    pub fn with_album_art_uri(mut self, album_art_uri: impl Into<String>) -> Self {
        self.album_art_uri = Some(album_art_uri.into());
        self
    }

    /// Set [`uri`](Self::uri).
    pub fn with_uri(mut self, uri: impl Into<String>) -> Self {
        self.uri = Some(uri.into());
        self
    }

    /// Whether there is no next track (no URI and no title)
    pub fn is_empty(&self) -> bool {
        self.uri.is_none() && self.title.is_none()
    }

    /// `"{artist} - {title}"`, as [`CurrentTrack::display`]
    pub fn display(&self) -> String {
        track_display(self.artist.as_deref(), self.title.as_deref())
    }

    /// Album art as an absolute URL, as [`CurrentTrack::album_art_url`]
    pub fn album_art_url(&self, speaker_ip: std::net::IpAddr) -> Option<String> {
        absolute_album_art_url(self.album_art_uri.as_deref()?, speaker_ip)
    }
}

/// Where a speaker's audio is coming from, classified from a transport URI
///
/// Sonos encodes the source in the URI scheme: a grouped follower reports
/// `x-rincon:{coordinator}`, a TV input `x-sonos-htastream:`, and so on.
/// [`CurrentTrack::source`] classifies the current track's URI;
/// [`MediaSource::source`] classifies the transport URI, which also shows
/// queue playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PlaybackSource {
    /// Following a group coordinator (`x-rincon:`). The coordinator holds the
    /// real track, so read playback state from it instead.
    GroupFollower,
    /// Playing the queue (`x-rincon-queue:`). Only appears in transport URIs.
    Queue,
    /// Home theater input: TV, HDMI ARC or optical (`x-sonos-htastream:`).
    Tv,
    /// Analog line-in, local or from another speaker (`x-rincon-stream:`).
    LineIn,
    /// Pushed by an external app, such as AirPlay or Spotify Connect
    /// (`x-sonos-vli:`).
    VirtualLineIn,
    /// Live radio or a continuous stream (`x-sonosapi-stream:`,
    /// `x-sonosapi-radio:`, `x-sonosapi-hls:`, `x-rincon-mp3radio:`,
    /// `hls-radio:`, `aac:`).
    Stream,
    /// A single track from a music service or library (`x-sonos-spotify:`,
    /// `x-sonos-http:`, `x-sonosapi-hls-static:`, `x-file-cifs:`).
    Track,
    /// A scheme not listed above, including plain `http(s)://` URLs, which
    /// can be either a file or a stream.
    Other,
}

impl PlaybackSource {
    /// Classify a transport or track URI by its scheme.
    ///
    /// Returns `None` for an empty URI, which is what a speaker with nothing
    /// loaded reports.
    ///
    /// ```
    /// # use sonos_state::PlaybackSource;
    /// assert_eq!(
    ///     PlaybackSource::from_uri("x-rincon:RINCON_000E58A0123401400"),
    ///     Some(PlaybackSource::GroupFollower),
    /// );
    /// assert_eq!(PlaybackSource::from_uri(""), None);
    /// ```
    pub fn from_uri(uri: &str) -> Option<Self> {
        let uri = uri.trim();
        if uri.is_empty() {
            return None;
        }
        let scheme = uri.split_once(':').map_or("", |(scheme, _)| scheme);
        let source = match scheme.to_ascii_lowercase().as_str() {
            "x-rincon" => Self::GroupFollower,
            "x-rincon-queue" => Self::Queue,
            "x-sonos-htastream" => Self::Tv,
            "x-rincon-stream" => Self::LineIn,
            "x-sonos-vli" => Self::VirtualLineIn,
            "x-sonosapi-stream" | "x-sonosapi-radio" | "x-sonosapi-hls" | "x-rincon-mp3radio"
            | "hls-radio" | "aac" => Self::Stream,
            "x-sonos-spotify" | "x-sonos-http" | "x-sonosapi-hls-static" | "x-file-cifs" => {
                Self::Track
            }
            _ => Self::Other,
        };
        Some(source)
    }
}

/// Repeat and shuffle mode of the speaker's queue
///
/// Carried as `CurrentPlayMode` in AVTransport `LastChange` events and read by
/// `GetTransportSettings`. `Display` produces the UPnP string that
/// `SetPlayMode` expects, and [`PlayMode::from_upnp`] parses it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlayMode {
    /// Normal sequential playback
    Normal,
    /// Repeat all tracks
    RepeatAll,
    /// Repeat current track
    RepeatOne,
    /// Shuffle without repeat
    ShuffleNoRepeat,
    /// Shuffle with repeat
    Shuffle,
    /// Shuffle and repeat current track
    ShuffleRepeatOne,
}

impl Property for PlayMode {
    const KEY: &'static str = "play_mode";
}

impl SonosProperty for PlayMode {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::PlayMode(*self))
    }
}

impl PlayMode {
    /// Parse a UPnP play mode string (`"SHUFFLE_NOREPEAT"`, ...)
    ///
    /// Returns `None` for a value outside the six modes Sonos documents, so a
    /// caller can skip it rather than guess.
    pub fn from_upnp(mode: &str) -> Option<Self> {
        match mode.to_ascii_uppercase().as_str() {
            "NORMAL" => Some(PlayMode::Normal),
            "REPEAT_ALL" => Some(PlayMode::RepeatAll),
            "REPEAT_ONE" => Some(PlayMode::RepeatOne),
            "SHUFFLE_NOREPEAT" => Some(PlayMode::ShuffleNoRepeat),
            "SHUFFLE" => Some(PlayMode::Shuffle),
            "SHUFFLE_REPEAT_ONE" => Some(PlayMode::ShuffleRepeatOne),
            _ => None,
        }
    }

    /// Whether tracks play in shuffled order
    pub fn is_shuffle(&self) -> bool {
        matches!(
            self,
            PlayMode::ShuffleNoRepeat | PlayMode::Shuffle | PlayMode::ShuffleRepeatOne
        )
    }

    /// Whether the queue or the current track repeats
    pub fn is_repeat(&self) -> bool {
        !matches!(self, PlayMode::Normal | PlayMode::ShuffleNoRepeat)
    }
}

impl std::fmt::Display for PlayMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlayMode::Normal => write!(f, "NORMAL"),
            PlayMode::RepeatAll => write!(f, "REPEAT_ALL"),
            PlayMode::RepeatOne => write!(f, "REPEAT_ONE"),
            PlayMode::ShuffleNoRepeat => write!(f, "SHUFFLE_NOREPEAT"),
            PlayMode::Shuffle => write!(f, "SHUFFLE"),
            PlayMode::ShuffleRepeatOne => write!(f, "SHUFFLE_REPEAT_ONE"),
        }
    }
}

/// Whether crossfade between tracks is enabled
///
/// Carried as `CurrentCrossfadeMode` (`"0"` / `"1"`) in AVTransport `LastChange`
/// events and read by `GetCrossfadeMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossfadeMode(pub bool);

impl Property for CrossfadeMode {
    const KEY: &'static str = "crossfade_mode";
}

impl SonosProperty for CrossfadeMode {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::CrossfadeMode(*self))
    }
}

impl CrossfadeMode {
    pub fn new(enabled: bool) -> Self {
        Self(enabled)
    }

    /// Parse the UPnP boolean Sonos uses (`"1"` / `"0"`, or `"true"` / `"false"`)
    ///
    /// Returns `None` for anything else.
    pub fn from_upnp(value: &str) -> Option<Self> {
        match value.trim() {
            "1" => Some(Self(true)),
            "0" => Some(Self(false)),
            v if v.eq_ignore_ascii_case("true") => Some(Self(true)),
            v if v.eq_ignore_ascii_case("false") => Some(Self(false)),
            _ => None,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.0
    }
}

/// Which transport actions the current source allows
///
/// Carried as `CurrentTransportActions` in AVTransport `LastChange` events and
/// read by `GetCurrentTransportActions`. Sonos sends a comma list such as
/// `"Set, Stop, Pause, Play, X_DLNA_SeekTime, Next, X_DLNA_SeekTrackNr"`, and
/// sends it only when it changes: switching source, moving off the first track
/// or turning repeat on (both add `Previous`). Use it to enable or disable
/// transport buttons.
///
/// The actions are the group coordinator's. A group member reports
/// `"Stop, Play"` for itself, so a member reads the coordinator's copy, as it
/// does for [`PlaybackState`].
///
/// Parsing never fails. Tokens the accessors do not name are kept, so
/// [`TransportActions::contains`] and [`TransportActions::iter`] still see them.
///
/// ```
/// # use sonos_state::TransportActions;
/// let actions = TransportActions::from_upnp("Set, Stop, Pause, Play, X_DLNA_SeekTime, Next");
/// assert!(actions.can_pause() && actions.can_seek_time() && actions.can_next());
/// assert!(!actions.can_previous());
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportActions {
    /// Each action as the device named it, in the device's order
    actions: Vec<String>,
}

impl Property for TransportActions {
    const KEY: &'static str = "transport_actions";
}

impl SonosProperty for TransportActions {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::TransportActions(
            self.clone(),
        ))
    }
}

impl TransportActions {
    /// Parse the comma list Sonos sends. Blank entries are dropped, so an
    /// empty string means no action is allowed.
    pub fn from_upnp(list: &str) -> Self {
        let actions = list
            .split(',')
            .map(str::trim)
            .filter(|action| !action.is_empty())
            .map(str::to_string)
            .collect();
        Self { actions }
    }

    /// Whether the list names `action`, ignoring ASCII case. Use it for an
    /// action without its own accessor.
    pub fn contains(&self, action: &str) -> bool {
        self.actions.iter().any(|a| a.eq_ignore_ascii_case(action))
    }

    /// Each action as the device named it, in the device's order
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.actions.iter().map(String::as_str)
    }

    /// `Play`
    pub fn can_play(&self) -> bool {
        self.contains("Play")
    }

    /// `Pause`. A live stream or a TV input often allows only `Stop`.
    pub fn can_pause(&self) -> bool {
        self.contains("Pause")
    }

    /// `Stop`
    pub fn can_stop(&self) -> bool {
        self.contains("Stop")
    }

    /// `Next`
    pub fn can_next(&self) -> bool {
        self.contains("Next")
    }

    /// `Previous`. Absent on the first track of a queue unless repeat is on.
    pub fn can_previous(&self) -> bool {
        self.contains("Previous")
    }

    /// `X_DLNA_SeekTime`: seeking within the current track
    pub fn can_seek_time(&self) -> bool {
        self.contains("X_DLNA_SeekTime")
    }

    /// `X_DLNA_SeekTrackNr`: jumping to a track number in the queue
    pub fn can_seek_track(&self) -> bool {
        self.contains("X_DLNA_SeekTrackNr")
    }

    /// `Set`: whether a new source can be set (`SetAVTransportURI`)
    pub fn can_set(&self) -> bool {
        self.contains("Set")
    }
}

impl std::fmt::Display for TransportActions {
    /// The comma list as Sonos writes it
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.actions.join(", "))
    }
}

/// Which play modes the current source allows
///
/// Carried as `CurrentValidPlayModes` in AVTransport `LastChange` events.
/// Sonos sends a comma list of `SHUFFLE`, `REPEAT`, `REPEATONE` and
/// `CROSSFADE`: all four for the queue, and an empty list for Spotify
/// Connect, where `SetPlayMode` reports success and changes nothing. Use it to
/// enable or disable shuffle, repeat and crossfade controls.
///
/// No action returns it, so it only ever arrives on an event: the first
/// NOTIFY of an AVTransport subscription carries it, and later ones when the
/// source changes. Polling never fills it.
///
/// The modes are the group coordinator's. A group member reports
/// `"CROSSFADE"` for itself, so a member reads the coordinator's copy, as it
/// does for [`PlayMode`].
///
/// Parsing never fails. Tokens the accessors do not name are kept, so
/// [`ValidPlayModes::contains`] and [`ValidPlayModes::iter`] still see them.
///
/// ```
/// # use sonos_state::{PlayMode, ValidPlayModes};
/// let modes = ValidPlayModes::from_upnp("REPEAT,CROSSFADE");
/// assert!(modes.allows(PlayMode::RepeatAll) && modes.can_crossfade());
/// assert!(!modes.allows(PlayMode::Shuffle));
/// assert!(ValidPlayModes::from_upnp("").allows(PlayMode::Normal));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidPlayModes {
    /// Each mode as the device named it, in the device's order
    modes: Vec<String>,
}

impl Property for ValidPlayModes {
    const KEY: &'static str = "valid_play_modes";
}

impl SonosProperty for ValidPlayModes {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::ValidPlayModes(self.clone()))
    }
}

impl ValidPlayModes {
    /// Parse the comma list Sonos sends. Blank entries are dropped, so an
    /// empty string means no mode is allowed.
    pub fn from_upnp(list: &str) -> Self {
        let modes = list
            .split(',')
            .map(str::trim)
            .filter(|mode| !mode.is_empty())
            .map(str::to_string)
            .collect();
        Self { modes }
    }

    /// Whether the list names `mode`, ignoring ASCII case
    pub fn contains(&self, mode: &str) -> bool {
        self.modes.iter().any(|m| m.eq_ignore_ascii_case(mode))
    }

    /// Each mode as the device named it, in the device's order
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.modes.iter().map(String::as_str)
    }

    /// `SHUFFLE`
    pub fn can_shuffle(&self) -> bool {
        self.contains("SHUFFLE")
    }

    /// `REPEAT`: repeating the whole queue
    pub fn can_repeat(&self) -> bool {
        self.contains("REPEAT")
    }

    /// `REPEATONE`: repeating the current track
    pub fn can_repeat_one(&self) -> bool {
        self.contains("REPEATONE")
    }

    /// `CROSSFADE`
    pub fn can_crossfade(&self) -> bool {
        self.contains("CROSSFADE")
    }

    /// Whether the source allows `mode`: its shuffle and its repeat must each
    /// be allowed. [`PlayMode::Normal`] turns both off, so it always is.
    pub fn allows(&self, mode: PlayMode) -> bool {
        let shuffle = !mode.is_shuffle() || self.can_shuffle();
        let repeat = match mode {
            PlayMode::Normal | PlayMode::ShuffleNoRepeat => true,
            PlayMode::RepeatAll | PlayMode::Shuffle => self.can_repeat(),
            PlayMode::RepeatOne | PlayMode::ShuffleRepeatOne => self.can_repeat_one(),
        };
        shuffle && repeat
    }
}

impl std::fmt::Display for ValidPlayModes {
    /// The comma list as Sonos writes it
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.modes.join(","))
    }
}

/// What the group is playing from: the transport URI and the source's name
///
/// Carried as `AVTransportURI` and `AVTransportURIMetaData` in AVTransport
/// `LastChange` events, which send both together when the source changes, and
/// read by `GetMediaInfo` (`CurrentURI`, `CurrentURIMetaData`). Unlike the
/// track URI, the transport URI shows queue playback; [`MediaSource::source`]
/// classifies it.
///
/// The source is the group coordinator's. A group member reports
/// `x-rincon:{coordinator}` for itself, so a member reads the coordinator's
/// copy, as it does for [`PlaybackState`].
///
/// `#[non_exhaustive]`: build one with [`MediaSource::new`] and
/// [`MediaSource::with_title`], or parse the device's values with
/// [`MediaSource::from_upnp`].
///
/// ```
/// # use sonos_state::{MediaSource, PlaybackSource};
/// let queue = MediaSource::new("x-rincon-queue:RINCON_000E58A0123401400#0");
/// assert_eq!(queue.source(), Some(PlaybackSource::Queue));
///
/// let nothing = MediaSource::new("");
/// assert!(nothing.is_empty() && nothing.source().is_none());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MediaSource {
    /// The transport URI as the device reports it, such as
    /// `x-rincon-queue:RINCON_...#0`; `""` when nothing is loaded
    pub uri: String,
    /// The source's name from the URI's metadata (`dc:title`), such as a radio
    /// station or `"Spotify"`; `None` when the metadata names none, as for the
    /// queue
    pub title: Option<String>,
}

impl Property for MediaSource {
    const KEY: &'static str = "media_source";
}

impl SonosProperty for MediaSource {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::MediaSource(self.clone()))
    }
}

impl MediaSource {
    /// A source with this transport URI and no title.
    pub fn new(uri: impl Into<String>) -> Self {
        Self {
            uri: uri.into(),
            title: None,
        }
    }

    /// Set [`title`](Self::title).
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Parse the transport URI and its DIDL-Lite metadata as the device sends
    /// them. Never fails: metadata that is empty, `NOT_IMPLEMENTED` or will
    /// not parse gives no title.
    ///
    /// ```
    /// # use sonos_state::MediaSource;
    /// let source = MediaSource::from_upnp(
    ///     "x-sonosapi-stream:s1?sid=254",
    ///     r#"<DIDL-Lite><item id="R:0"><dc:title>KEXP</dc:title></item></DIDL-Lite>"#,
    /// );
    /// assert_eq!(source.title.as_deref(), Some("KEXP"));
    /// ```
    pub fn from_upnp(uri: &str, metadata: &str) -> Self {
        let (title, ..) = crate::decoder::parse_track_metadata(Some(metadata));
        Self {
            uri: uri.to_string(),
            title,
        }
    }

    /// Classify the transport URI. `None` when nothing is loaded. See
    /// [`PlaybackSource`].
    pub fn source(&self) -> Option<PlaybackSource> {
        PlaybackSource::from_uri(&self.uri)
    }

    /// Whether nothing is loaded (the transport URI is empty)
    pub fn is_empty(&self) -> bool {
        self.uri.trim().is_empty()
    }
}

/// Where playback is in the queue: the current track's number and the track
/// count
///
/// Carried as `CurrentTrack` and `NumberOfTracks` in every AVTransport
/// `LastChange` event, and read by `GetPositionInfo` (`Track`) and
/// `GetMediaInfo` (`NrTracks`). Both count the tracks of the transport's
/// media, so they are the queue's only while the group plays the queue
/// ([`MediaSource::source`] is [`PlaybackSource::Queue`]). Spotify Connect
/// and a single stream report track 1 of 1; with nothing loaded both are 0.
///
/// The position is the group coordinator's. A group member reports track 1
/// of 1 (its `x-rincon:` link to the coordinator), so a member reads the
/// coordinator's copy, as it does for [`MediaSource`].
///
/// `#[non_exhaustive]`: build one with [`QueuePosition::new`].
///
/// ```
/// # use sonos_state::QueuePosition;
/// let position = QueuePosition::new(3, 224);
/// assert_eq!((position.track, position.total), (3, 224));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub struct QueuePosition {
    /// The current track's 1-based number; `0` when there is none
    pub track: u32,
    /// How many tracks there are; `0` when nothing is loaded
    pub total: u32,
}

impl Property for QueuePosition {
    const KEY: &'static str = "queue_position";
}

impl SonosProperty for QueuePosition {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::QueuePosition(*self))
    }
}

impl QueuePosition {
    /// Track number `track` (1-based, `0` for none) of `total`.
    pub fn new(track: u32, total: u32) -> Self {
        Self { track, total }
    }
}

/// Sleep timer state, as of the last time it was read or set
///
/// AVTransport events never carry the remaining time, only
/// `SleepTimerGeneration`: `0` when no timer is set, otherwise a counter the
/// coordinator moves each time a timer is set or changed. A `0` is stored as
/// [`SleepTimer::off`] straight from the event; a new non-zero generation makes
/// a watched timer stale, and `sonos-sdk` fetches it again with
/// `GetRemainingSleepTimerDuration`. Group members get no events: the timer is
/// the coordinator's, and a member reads the coordinator's copy.
///
/// `remaining_ms` is a snapshot from that fetch (or from the SDK's own
/// `configure_sleep_timer()`); it does not count down in the cache. A timer
/// that runs out sends no event, so the cache keeps reporting the last
/// snapshot until the next `fetch()` or the next set, change or cancel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SleepTimer {
    /// Remaining time in milliseconds when read, or `None` if no timer is set
    pub remaining_ms: Option<u64>,
}

impl Property for SleepTimer {
    const KEY: &'static str = "sleep_timer";
}

impl SonosProperty for SleepTimer {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AVTransport;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::SleepTimer(self.clone()))
    }
}

impl SleepTimer {
    /// No sleep timer set
    pub fn off() -> Self {
        Self { remaining_ms: None }
    }

    /// A timer with `remaining_ms` left
    pub fn remaining(remaining_ms: u64) -> Self {
        Self {
            remaining_ms: Some(remaining_ms),
        }
    }

    /// Parse the `HH:MM:SS` duration Sonos uses for sleep timers
    ///
    /// An empty or unparseable string means no timer, which is how
    /// `GetRemainingSleepTimerDuration` reports one that is not set.
    pub fn from_duration_str(duration: &str) -> Self {
        Self {
            remaining_ms: Position::parse_time_to_ms(duration),
        }
    }

    /// Whether a sleep timer is set
    pub fn is_active(&self) -> bool {
        self.remaining_ms.is_some()
    }
}

/// Battery state of a portable speaker (Roam, Move)
///
/// Read from the speaker's `MoreInfo` attribute in the ZoneGroupTopology
/// state, which a battery speaker fills with
/// `RawBattPct:89,BattPct:99,BattChg:CHARGING,BattTmp:35`. Speakers without a
/// battery never have this property: their `MoreInfo` is empty, or on a
/// Connect:Amp `TargetRoomName:<room>`.
///
/// Every speaker's topology view lists every battery, and the views can
/// disagree. While the speaker's own view is subscribed, the value comes from
/// it alone.
///
/// `#[non_exhaustive]` so a new battery attribute is not a breaking change.
/// Build one with [`Battery::new`] or [`Battery::from_more_info`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Battery {
    /// Charge level, 0-100 (`BattPct`)
    pub level: u8,
    /// Whether the battery is charging (`BattChg`)
    pub charging: ChargingState,
    /// Battery temperature in degrees Celsius (`BattTmp`), if reported
    pub temperature_c: Option<i16>,
}

/// Charging state of a [`Battery`], from its `BattChg` value
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ChargingState {
    /// `CHARGING`: on the charger and taking charge
    Charging,
    /// `NOT_CHARGING`: off the charger, or on it with the battery full
    NotCharging,
    /// `BattChg` was absent or held a value this SDK does not know
    Unknown,
}

impl Property for Battery {
    const KEY: &'static str = "battery";
}

impl SonosProperty for Battery {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::ZoneGroupTopology;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Battery(self.clone()))
    }
}

impl Battery {
    pub fn new(level: u8, charging: ChargingState, temperature_c: Option<i16>) -> Self {
        Self {
            level,
            charging,
            temperature_c,
        }
    }

    /// Parse a topology member's `MoreInfo` attribute
    ///
    /// Returns `None` unless it carries a numeric `BattPct`, so speakers
    /// without a battery have no `Battery`.
    pub fn from_more_info(more_info: &str) -> Option<Self> {
        let value = |key: &str| {
            more_info
                .split(',')
                .filter_map(|pair| pair.split_once(':'))
                .find(|(k, _)| k.trim() == key)
                .map(|(_, v)| v.trim())
        };
        let level: u8 = value("BattPct")?.parse().ok()?;
        let charging = match value("BattChg") {
            Some("CHARGING") => ChargingState::Charging,
            Some("NOT_CHARGING") => ChargingState::NotCharging,
            _ => ChargingState::Unknown,
        };
        let temperature_c = value("BattTmp").and_then(|t| t.parse().ok());
        Some(Self::new(level, charging, temperature_c))
    }
}

/// The speaker's room name, as the Sonos app shows it
///
/// Read from the speaker's `ZoneName` attribute in the ZoneGroupTopology
/// state, so it follows a rename made in the Sonos app. Satellites (surrounds,
/// subs) carry their main speaker's room name and have no value of their own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomName(pub String);

impl Property for RoomName {
    const KEY: &'static str = "room_name";
}

impl SonosProperty for RoomName {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::ZoneGroupTopology;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::RoomName(self.clone()))
    }
}

impl RoomName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RoomName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The firmware version the speaker runs, e.g. `"92.0-71170"`
///
/// Read from the speaker's `SoftwareVersion` attribute in the
/// ZoneGroupTopology state, so it changes after a firmware update. This is
/// the internal build number, not the version the Sonos app shows (such as
/// "17.7"). Satellites (surrounds, subs) are not tracked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftwareVersion(pub String);

impl Property for SoftwareVersion {
    const KEY: &'static str = "software_version";
}

impl SonosProperty for SoftwareVersion {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::ZoneGroupTopology;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::SoftwareVersion(
            self.clone(),
        ))
    }
}

impl SoftwareVersion {
    pub fn new(version: impl Into<String>) -> Self {
        Self(version.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SoftwareVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The newest firmware the household can install
///
/// Read from ZoneGroupTopology's `AvailableSoftwareUpdate` variable. It
/// belongs to the household: every speaker reports the same update, so it is
/// stored once ([`Scope::System`]). Whether a speaker needs it depends on the
/// version it runs: see [`SoftwareUpdate::is_newer_than`].
///
/// It is only evented. The one action that returns it, `CheckForUpdate`,
/// asks Sonos to check for updates, so nothing reads it on demand; a value
/// arrives with any speaker's ZoneGroupTopology NOTIFY.
///
/// ```
/// # use sonos_state::{SoftwareUpdate, SoftwareVersion};
/// let update = SoftwareUpdate::from_upnp(
///     r#"<UpdateItem Type="Software" Version="98.1-83231" UpdateURL="http://update.example/fw"/>"#,
/// );
/// assert_eq!(update.available.as_ref().unwrap().version, "98.1-83231");
/// assert!(update.is_newer_than(&SoftwareVersion::new("92.0-71170")));
/// assert!(!SoftwareUpdate::none().is_newer_than(&SoftwareVersion::new("92.0-71170")));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SoftwareUpdate {
    /// The update Sonos offers, `None` when it offers none
    pub available: Option<UpdateItem>,
}

/// A firmware update Sonos offers, from the `UpdateItem` element
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct UpdateItem {
    /// The firmware version, in [`SoftwareVersion`]'s format (`"98.1-83231"`)
    pub version: String,
    /// What is updated: the `Type` attribute, `"Software"` for firmware
    pub kind: String,
    /// Where the firmware is downloaded from, if Sonos says
    pub url: Option<String>,
}

impl UpdateItem {
    /// An update to `version` of kind `"Software"`, with no URL
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            kind: "Software".to_string(),
            url: None,
        }
    }
}

impl Property for SoftwareUpdate {
    const KEY: &'static str = "software_update";
}

impl SonosProperty for SoftwareUpdate {
    const SCOPE: Scope = Scope::System;
    const SERVICE: Service = Service::ZoneGroupTopology;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::SoftwareUpdate(self.clone()))
    }
}

/// `AvailableSoftwareUpdate`'s `<UpdateItem .../>`
#[derive(Deserialize)]
struct UpdateItemXml {
    #[serde(rename = "@Type", default)]
    kind: String,
    #[serde(rename = "@Version", default)]
    version: String,
    #[serde(rename = "@UpdateURL")]
    url: Option<String>,
}

impl SoftwareUpdate {
    /// No update offered
    pub fn none() -> Self {
        Self::default()
    }

    /// `item` is offered
    pub fn new(item: UpdateItem) -> Self {
        Self {
            available: Some(item),
        }
    }

    /// Parse the `AvailableSoftwareUpdate` variable: an `UpdateItem` element,
    /// or `""` for no update. An item without a `Version`, or a value the
    /// parser cannot read, reads as no update, with a warning.
    pub fn from_upnp(xml: &str) -> Self {
        if xml.trim().is_empty() {
            return Self::none();
        }
        match quick_xml::de::from_str::<UpdateItemXml>(xml) {
            Ok(item) if !item.version.is_empty() => Self::new(UpdateItem {
                version: item.version,
                kind: item.kind,
                url: item.url.filter(|url| !url.is_empty()),
            }),
            Ok(_) => {
                tracing::warn!(%xml, "available software update has no version; reading it as none");
                Self::none()
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not read the available software update; reading it as none");
                Self::none()
            }
        }
    }

    /// Whether an update is offered whose version is newer than `current`
    ///
    /// Versions compare by their numbers (`98.1-83231` > `92.0-71170`). If
    /// either is not all numbers, any different version counts as newer.
    pub fn is_newer_than(&self, current: &SoftwareVersion) -> bool {
        let Some(item) = &self.available else {
            return false;
        };
        match (
            version_numbers(&item.version),
            version_numbers(current.as_str()),
        ) {
            (Some(offered), Some(running)) => offered > running,
            _ => item.version != current.as_str(),
        }
    }
}

/// `"98.1-83231"` as `[98, 1, 83231]`; `None` if any part is not a number.
fn version_numbers(version: &str) -> Option<Vec<u64>> {
    version
        .split(['.', '-'])
        .map(|part| part.parse().ok())
        .collect()
}

/// What kind of bonded set a speaker belongs to
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum BondKind {
    /// Not bonded: the speaker plays every channel itself.
    Standalone,
    /// Two speakers playing left and right (`ChannelMapSet`), perhaps with a
    /// sub.
    StereoPair,
    /// A soundbar or Amp with surrounds or a sub (`HTSatChanMapSet`).
    HomeTheater,
    /// One speaker bonded only to a sub (a `ChannelMapSet` with no left and
    /// right pair).
    WithSub,
}

/// The channels one speaker of a bonded set plays
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ChannelRole {
    /// Left and right (`LF,RF`): the main speaker of a home theater, or a
    /// speaker bonded only to a sub.
    Main,
    /// Left of a stereo pair (`LF,LF`).
    Left,
    /// Right of a stereo pair (`RF,RF`).
    Right,
    /// Left rear surround (`LR`).
    LeftSurround,
    /// Right rear surround (`RR`).
    RightSurround,
    /// Subwoofer (`SW`, or `SW,SW` in a `ChannelMapSet`).
    Sub,
    /// A channel list this version doesn't recognise, kept verbatim.
    Other(String),
}

impl ChannelRole {
    /// Map a channel list such as `LF,LF` or `LR` to a role.
    pub fn from_channels(channels: &str) -> Self {
        let channels = channels.trim();
        let mut codes = channels.split(',').map(str::trim);
        let first = codes.next().unwrap_or_default();
        let repeated = codes.all(|code| code == first);
        match (first, repeated) {
            ("LF", true) => Self::Left,
            ("RF", true) => Self::Right,
            ("LR", true) => Self::LeftSurround,
            ("RR", true) => Self::RightSurround,
            ("SW", true) => Self::Sub,
            _ if channels == "LF,RF" => Self::Main,
            _ => Self::Other(channels.to_string()),
        }
    }

    /// A short human-readable label, such as "Left surround". Surround and
    /// sub roles use [`SatelliteRole::label`]'s wording.
    pub fn label(&self) -> &str {
        match self {
            Self::Main => "Main",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::LeftSurround => SatelliteRole::LeftSurround.label(),
            Self::RightSurround => SatelliteRole::RightSurround.label(),
            Self::Sub => SatelliteRole::Sub.label(),
            Self::Other(_) => "Other",
        }
    }

    /// The role as `Speaker::satellites()` reports it, or `None` for a main,
    /// left or right speaker, which is never a satellite.
    pub fn satellite_role(&self) -> Option<SatelliteRole> {
        match self {
            Self::LeftSurround => Some(SatelliteRole::LeftSurround),
            Self::RightSurround => Some(SatelliteRole::RightSurround),
            Self::Sub => Some(SatelliteRole::Sub),
            Self::Other(channels) => Some(SatelliteRole::Other(channels.clone())),
            Self::Main | Self::Left | Self::Right => None,
        }
    }
}

impl From<SatelliteRole> for ChannelRole {
    fn from(role: SatelliteRole) -> Self {
        match role {
            SatelliteRole::LeftSurround => Self::LeftSurround,
            SatelliteRole::RightSurround => Self::RightSurround,
            SatelliteRole::Sub => Self::Sub,
            SatelliteRole::Other(channels) => Self::Other(channels),
        }
    }
}

/// One speaker of a bonded set and the channels it plays
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BondedMember {
    /// The speaker's ID, which may be an invisible satellite or the hidden
    /// right speaker of a stereo pair.
    pub id: SpeakerId,
    /// Its channel list as Sonos sends it, e.g. `"LF,RF"` or `"RR"`.
    pub channels: String,
}

impl BondedMember {
    pub fn new(id: SpeakerId, channels: impl Into<String>) -> Self {
        Self {
            id,
            channels: channels.into(),
        }
    }

    /// The role its channels give it.
    pub fn role(&self) -> ChannelRole {
        ChannelRole::from_channels(&self.channels)
    }
}

/// The bonded set (stereo pair or home theater) a speaker belongs to
///
/// Read from the speaker's `HTSatChanMapSet` and `ChannelMapSet` attributes in
/// the ZoneGroupTopology state, so it changes when speakers are bonded or
/// unbonded in the Sonos app. Every speaker in the topology has one: an
/// unbonded speaker's is [`BondKind::Standalone`] with no members. Both
/// speakers of a stereo pair carry the same set; of a home theater, only the
/// main speaker does (satellites are not tracked).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BondedSet {
    /// What kind of set this is.
    pub kind: BondKind,
    /// Every speaker in the set with its channels, in the order Sonos lists
    /// them (the main or left speaker first). Empty when standalone.
    pub members: Vec<BondedMember>,
}

impl Property for BondedSet {
    const KEY: &'static str = "bonded_set";
}

impl SonosProperty for BondedSet {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::ZoneGroupTopology;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::BondedSet(self.clone()))
    }
}

impl BondedSet {
    pub fn new(kind: BondKind, members: Vec<BondedMember>) -> Self {
        Self { kind, members }
    }

    /// An unbonded speaker's set: [`BondKind::Standalone`], no members.
    pub fn standalone() -> Self {
        Self::new(BondKind::Standalone, Vec::new())
    }

    /// Build the set from a topology member's `HTSatChanMapSet` and
    /// `ChannelMapSet` values.
    ///
    /// Each is `;`-separated `UUID:CHANNELS` entries, for example
    /// `RINCON_A:LF,RF;RINCON_B:LR;RINCON_C:RR` (home theater) or
    /// `RINCON_A:LF,LF;RINCON_B:RF,RF` (stereo pair). A non-empty
    /// `HTSatChanMapSet` wins. Both empty is [`Self::standalone`].
    pub fn from_channel_maps(ht_sat_chan_map_set: &str, channel_map_set: &str) -> Self {
        let members = |map: &str| -> Vec<BondedMember> {
            channel_map_entries(map)
                .map(|(id, channels)| BondedMember::new(SpeakerId::new(id), channels))
                .collect()
        };

        let home_theater = members(ht_sat_chan_map_set);
        if !home_theater.is_empty() {
            return Self::new(BondKind::HomeTheater, home_theater);
        }
        let bonded = members(channel_map_set);
        if bonded.is_empty() {
            return Self::standalone();
        }
        let has = |role: ChannelRole| bonded.iter().any(|m| m.role() == role);
        let kind = if has(ChannelRole::Left) && has(ChannelRole::Right) {
            BondKind::StereoPair
        } else {
            BondKind::WithSub
        };
        Self::new(kind, bonded)
    }

    /// Whether the speaker is bonded with any other.
    pub fn is_bonded(&self) -> bool {
        self.kind != BondKind::Standalone
    }

    /// The role `id` plays in this set, or `None` when it is not a member.
    pub fn role_of(&self, id: &SpeakerId) -> Option<ChannelRole> {
        self.members
            .iter()
            .find(|member| &member.id == id)
            .map(BondedMember::role)
    }

    /// The members playing `role`, in set order.
    pub fn members_with(&self, role: ChannelRole) -> impl Iterator<Item = &BondedMember> {
        self.members
            .iter()
            .filter(move |member| member.role() == role)
    }
}

/// Whether the speaker's status light is on
///
/// Not evented: changing it sends a DeviceProperties NOTIFY in which no
/// variable changed, so the SDK fetches it again (`GetLEDState`) after every
/// DeviceProperties event while it is watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusLight(pub bool);

impl Property for StatusLight {
    const KEY: &'static str = "status_light";
}

impl SonosProperty for StatusLight {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::DeviceProperties;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::StatusLight(*self))
    }
}

impl StatusLight {
    pub fn new(on: bool) -> Self {
        Self(on)
    }

    pub fn is_on(&self) -> bool {
        self.0
    }
}

/// Whether the speaker's physical buttons are locked
///
/// Not evented: changing it sends a DeviceProperties NOTIFY in which no
/// variable changed, so the SDK fetches it again (`GetButtonLockState`) after
/// every DeviceProperties event while it is watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButtonLock(pub bool);

impl Property for ButtonLock {
    const KEY: &'static str = "button_lock";
}

impl SonosProperty for ButtonLock {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::DeviceProperties;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::ButtonLock(*self))
    }
}

impl ButtonLock {
    pub fn new(locked: bool) -> Self {
        Self(locked)
    }

    pub fn is_locked(&self) -> bool {
        self.0
    }
}

/// Whether the speaker's microphone is on (`MicEnabled`)
///
/// Read-only: on most models the microphone is switched by a physical
/// button. Event-only: no DeviceProperties action returns it, so only a
/// DeviceProperties NOTIFY fills it. Only speakers with a microphone (Roam,
/// One, Era, Move, Arc, Beam...) send the variable. A speaker without one
/// never does, so its value stays unknown (`None` from `get()`) rather than
/// `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicEnabled(pub bool);

impl Property for MicEnabled {
    const KEY: &'static str = "mic_enabled";
}

impl SonosProperty for MicEnabled {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::DeviceProperties;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::MicEnabled(*self))
    }
}

impl MicEnabled {
    pub fn new(enabled: bool) -> Self {
        Self(enabled)
    }

    pub fn is_enabled(&self) -> bool {
        self.0
    }
}

// ============================================================================
// HTControl (home-theater speakers only)
// ============================================================================

/// Whether an optical (TOSLINK) cable is plugged into the speaker's optical
/// input (`TOSLinkConnected`)
///
/// Only home-theater speakers serve HTControl. Event-only: no action returns
/// it, so only an HTControl NOTIFY fills it. It reports the optical input
/// only: a TV on an HDMI (ARC/eARC) input leaves it `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpticalConnected(pub bool);

impl Property for OpticalConnected {
    const KEY: &'static str = "optical_connected";
}

impl SonosProperty for OpticalConnected {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::HTControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::OpticalConnected(*self))
    }
}

impl OpticalConnected {
    pub fn new(connected: bool) -> Self {
        Self(connected)
    }

    pub fn is_connected(&self) -> bool {
        self.0
    }
}

/// The IR repeater mode of a home-theater speaker (`IRRepeaterState`)
///
/// Evented; `GetIRRepeaterState` returns it too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum IrRepeater {
    /// The speaker repeats IR remote commands (`On`).
    On,
    /// It does not (`Off`).
    Off,
    /// The repeater is unavailable (`Disabled`).
    Disabled,
}

impl Property for IrRepeater {
    const KEY: &'static str = "ir_repeater";
}

impl SonosProperty for IrRepeater {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::HTControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::IrRepeater(*self))
    }
}

impl IrRepeater {
    /// Parse the device value. The service allows only `On`, `Off` and
    /// `Disabled`; anything else reads as `Disabled`, since a mode we cannot
    /// read is not one that repeats.
    pub fn from_value(value: &str) -> Self {
        match value.trim() {
            "On" => Self::On,
            "Off" => Self::Off,
            _ => Self::Disabled,
        }
    }

    /// The device value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "On",
            Self::Off => "Off",
            Self::Disabled => "Disabled",
        }
    }
}

/// Whether a home-theater speaker's status light flashes to acknowledge a
/// remote control command (`LEDFeedbackState`)
///
/// Not evented: changing it sends no NOTIFY at all, so nothing tells the SDK
/// when another app changes it. `watch()` fetches it once when the watch
/// starts (`GetLEDFeedbackState`), and a `set()` through the SDK updates it,
/// but a change made elsewhere is seen only by the next `fetch()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedFeedback(pub bool);

impl Property for LedFeedback {
    const KEY: &'static str = "led_feedback";
}

impl SonosProperty for LedFeedback {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::HTControl;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::LedFeedback(*self))
    }
}

impl LedFeedback {
    pub fn new(on: bool) -> Self {
        Self(on)
    }

    pub fn is_on(&self) -> bool {
        self.0
    }
}

// ============================================================================
// AudioIn (speakers with a line-in jack only)
// ============================================================================

/// Whether a cable is plugged into the speaker's analog line-in jack
/// (`LineInConnected`)
///
/// Only speakers with a line-in jack serve AudioIn. Event-only: no action
/// returns it, so only an AudioIn NOTIFY fills it. It says a cable is there,
/// not that the line-in is playing: that is
/// [`PlaybackSource::LineIn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineInConnected(pub bool);

impl Property for LineInConnected {
    const KEY: &'static str = "line_in_connected";
}

impl SonosProperty for LineInConnected {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AudioIn;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::LineInConnected(*self))
    }
}

impl LineInConnected {
    pub fn new(connected: bool) -> Self {
        Self(connected)
    }

    pub fn is_connected(&self) -> bool {
        self.0
    }
}

/// The input level of the line-in, per channel (`LeftLineInLevel`,
/// `RightLineInLevel`)
///
/// The gain Sonos applies to the analog source, which the app sets with its
/// "Line-In Source Level" choice. Every speaker seen reports 1 on both sides by
/// default, and the app offers 1 to 10. Both values always arrive in the same
/// NOTIFY.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineInLevel {
    pub left: i32,
    pub right: i32,
}

impl Property for LineInLevel {
    const KEY: &'static str = "line_in_level";
}

impl SonosProperty for LineInLevel {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::AudioIn;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::LineInLevel(*self))
    }
}

impl LineInLevel {
    pub fn new(left: i32, right: i32) -> Self {
        Self { left, right }
    }
}

/// Speaker's group membership
///
/// Every speaker is always in a group - a single speaker forms a group of one.
/// The group_id is always present and valid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupMembership {
    /// ID of the group this speaker belongs to (always present)
    pub group_id: GroupId,
    /// Whether this speaker is the coordinator (master) of its group
    pub is_coordinator: bool,
}

impl Property for GroupMembership {
    const KEY: &'static str = "group_membership";
}

impl SonosProperty for GroupMembership {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::ZoneGroupTopology;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::GroupMembership(
            self.clone(),
        ))
    }
}

impl GroupMembership {
    /// Create a new GroupMembership with the given group ID and coordinator status
    pub fn new(group_id: GroupId, is_coordinator: bool) -> Self {
        Self {
            group_id,
            is_coordinator,
        }
    }
}

// ============================================================================
// System-scoped Properties (household-wide)
// ============================================================================

/// Every alarm in the household
///
/// Sonos keeps one alarm list per household, and every speaker serves the same
/// copy. AlarmClock events never carry the list: each create, change or delete
/// on any speaker bumps the household's `AlarmListVersion`, and `sonos-sdk`
/// fetches the list again with `ListAlarms`. A new watch fetches it too.
///
/// Parsing never fails: an alarm whose `ID` is not a number is skipped, and a
/// list the parser cannot read at all reads as empty, with a warning.
///
/// ```
/// # use sonos_state::{Alarms, Recurrence};
/// let alarms = Alarms::from_list_xml(
///     r#"<Alarms><Alarm ID="4" StartTime="07:00:00" Recurrence="WEEKDAYS" Enabled="1"/></Alarms>"#,
/// );
/// let alarm = alarms.iter().next().unwrap();
/// assert_eq!(alarm.start_time, "07:00:00");
/// assert_eq!(alarm.recurrence, Recurrence::Weekdays);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alarms {
    /// In the device's order
    alarms: Arc<[Alarm]>,
}

impl Property for Alarms {
    const KEY: &'static str = "alarms";
}

impl SonosProperty for Alarms {
    const SCOPE: Scope = Scope::System;
    const SERVICE: Service = Service::AlarmClock;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Alarms(self.clone()))
    }
}

impl Alarms {
    /// A list of these alarms
    pub fn new(alarms: Vec<Alarm>) -> Self {
        Self {
            alarms: alarms.into(),
        }
    }

    /// Parse `ListAlarms`' `CurrentAlarmList`:
    /// `<Alarms><Alarm ID="4" StartTime="07:00:00" .../></Alarms>`.
    pub fn from_list_xml(xml: &str) -> Self {
        let list: AlarmListXml = match quick_xml::de::from_str(xml) {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(error = %e, "could not read the alarm list; reading it as empty");
                return Self::default();
            }
        };
        let alarms = list
            .alarms
            .into_iter()
            .filter_map(|raw| {
                let Ok(id) = raw.id.trim().parse() else {
                    tracing::warn!(id = %raw.id, "skipping an alarm whose ID is not a number");
                    return None;
                };
                let flag = |value: &str| value.trim() == "1";
                Some(Alarm {
                    id,
                    start_time: raw.start_time,
                    duration: raw.duration,
                    recurrence: Recurrence::from_upnp(&raw.recurrence),
                    enabled: flag(&raw.enabled),
                    room: SpeakerId::new(&raw.room_uuid),
                    program_uri: raw.program_uri,
                    program_metadata: raw.program_metadata,
                    play_mode: PlayMode::from_upnp(&raw.play_mode),
                    volume: raw.volume.trim().parse().unwrap_or(0),
                    include_linked_zones: flag(&raw.include_linked_zones),
                })
            })
            .collect();
        Self { alarms }
    }

    /// Each alarm, in the device's order
    pub fn iter(&self) -> impl Iterator<Item = &Alarm> {
        self.alarms.iter()
    }

    /// How many alarms there are
    pub fn len(&self) -> usize {
        self.alarms.len()
    }

    /// Whether the household has no alarms
    pub fn is_empty(&self) -> bool {
        self.alarms.is_empty()
    }
}

/// `CurrentAlarmList` as the device sends it, every attribute as text.
#[derive(Deserialize)]
struct AlarmListXml {
    #[serde(rename = "Alarm", default)]
    alarms: Vec<AlarmXml>,
}

#[derive(Deserialize)]
struct AlarmXml {
    #[serde(rename = "@ID", default)]
    id: String,
    #[serde(rename = "@StartTime", default)]
    start_time: String,
    #[serde(rename = "@Duration", default)]
    duration: String,
    #[serde(rename = "@Recurrence", default)]
    recurrence: String,
    #[serde(rename = "@Enabled", default)]
    enabled: String,
    #[serde(rename = "@RoomUUID", default)]
    room_uuid: String,
    #[serde(rename = "@ProgramURI", default)]
    program_uri: String,
    #[serde(rename = "@ProgramMetaData", default)]
    program_metadata: String,
    #[serde(rename = "@PlayMode", default)]
    play_mode: String,
    #[serde(rename = "@Volume", default)]
    volume: String,
    #[serde(rename = "@IncludeLinkedZones", default)]
    include_linked_zones: String,
}

/// One alarm, as `ListAlarms` reports it
///
/// `#[non_exhaustive]`: build one with [`Alarm::new`] and set the fields you
/// need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Alarm {
    /// The household's id for this alarm (`ID`)
    pub id: u32,
    /// When it starts, household local time, `hh:mm:ss` (`StartTime`)
    pub start_time: String,
    /// How long it plays, `hh:mm:ss` (`Duration`)
    pub duration: String,
    /// Which days it rings (`Recurrence`)
    pub recurrence: Recurrence,
    /// Whether it is switched on (`Enabled`)
    pub enabled: bool,
    /// The speaker it plays on (`RoomUUID`)
    pub room: SpeakerId,
    /// What it plays (`ProgramURI`). `x-rincon-buzzer:0` is the Sonos chime.
    pub program_uri: String,
    /// DIDL-Lite metadata of what it plays (`ProgramMetaData`), empty for the
    /// chime
    pub program_metadata: String,
    /// Repeat and shuffle mode (`PlayMode`); `None` for a value outside the
    /// six [`PlayMode`]s
    pub play_mode: Option<PlayMode>,
    /// Volume it plays at, 0-100 (`Volume`)
    pub volume: u8,
    /// Whether the speakers grouped with the room play it too
    /// (`IncludeLinkedZones`)
    pub include_linked_zones: bool,
}

impl Alarm {
    /// An alarm with this id on `room`: disabled, ringing once, every other
    /// field empty or zero.
    pub fn new(id: u32, room: SpeakerId) -> Self {
        Self {
            id,
            start_time: String::new(),
            duration: String::new(),
            recurrence: Recurrence::Once,
            enabled: false,
            room,
            program_uri: String::new(),
            program_metadata: String::new(),
            play_mode: None,
            volume: 0,
            include_linked_zones: false,
        }
    }
}

/// Which days an alarm rings
///
/// `Display` gives the UPnP string (`ONCE`, `WEEKDAYS`, `ON_135`...), which
/// [`Recurrence::from_upnp`] parses back.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Recurrence {
    /// Once, then it switches itself off (`ONCE`)
    Once,
    /// Monday to Friday (`WEEKDAYS`)
    Weekdays,
    /// Saturday and Sunday (`WEEKENDS`)
    Weekends,
    /// Every day (`DAILY`)
    Daily,
    /// These days, Sunday first (`ON_<digits>`, `0` for Sunday to `6` for
    /// Saturday)
    On(Vec<Weekday>),
    /// A value this crate does not recognise, kept as sent
    Other(String),
}

impl Recurrence {
    /// Parse the UPnP string. Never fails: an unrecognised value is
    /// [`Recurrence::Other`].
    pub fn from_upnp(value: &str) -> Self {
        let value = value.trim();
        match value.to_ascii_uppercase().as_str() {
            "ONCE" => return Self::Once,
            "WEEKDAYS" => return Self::Weekdays,
            "WEEKENDS" => return Self::Weekends,
            "DAILY" => return Self::Daily,
            _ => {}
        }
        let days = value
            .get(..3)
            .filter(|prefix| prefix.eq_ignore_ascii_case("ON_"))
            .map(|_| &value[3..])
            .filter(|digits| !digits.is_empty())
            .and_then(|digits| {
                digits
                    .chars()
                    .map(Weekday::from_digit)
                    .collect::<Option<Vec<_>>>()
            });
        match days {
            Some(mut days) => {
                days.sort();
                days.dedup();
                Self::On(days)
            }
            None => Self::Other(value.to_string()),
        }
    }
}

impl std::fmt::Display for Recurrence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Once => f.write_str("ONCE"),
            Self::Weekdays => f.write_str("WEEKDAYS"),
            Self::Weekends => f.write_str("WEEKENDS"),
            Self::Daily => f.write_str("DAILY"),
            Self::On(days) => {
                f.write_str("ON_")?;
                days.iter().try_for_each(|day| write!(f, "{}", *day as u8))
            }
            Self::Other(value) => f.write_str(value),
        }
    }
}

/// A day of the week, in Sonos' order: Sunday is `0`
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Weekday {
    Sunday = 0,
    Monday = 1,
    Tuesday = 2,
    Wednesday = 3,
    Thursday = 4,
    Friday = 5,
    Saturday = 6,
}

impl Weekday {
    /// `'0'` (Sunday) to `'6'` (Saturday)
    fn from_digit(digit: char) -> Option<Self> {
        Some(match digit {
            '0' => Self::Sunday,
            '1' => Self::Monday,
            '2' => Self::Tuesday,
            '3' => Self::Wednesday,
            '4' => Self::Thursday,
            '5' => Self::Friday,
            '6' => Self::Saturday,
            _ => return None,
        })
    }
}

/// The household's Sonos favorites
///
/// Sonos keeps one favorites list per household (the `FV:2` container), and
/// every speaker serves the same copy. ContentDirectory events never carry
/// the list: each favorite added, changed or removed, on any speaker or in
/// the Sonos app, bumps the household's `FavoritesUpdateID`, and `sonos-sdk`
/// reads the list again with `Browse`. A new watch reads it too.
///
/// ```
/// # use sonos_api::services::content_directory::DidlObject;
/// # use sonos_state::{FavoriteKind, Favorites};
/// let objects = DidlObject::parse_list(
///     r#"<DIDL-Lite><item id="FV:2/1" parentID="FV:2"><dc:title>Morning Jazz</dc:title><r:type>instantPlay</r:type></item></DIDL-Lite>"#,
/// )
/// .unwrap();
/// let favorites = Favorites::from_didl(&objects);
/// let favorite = favorites.iter().next().unwrap();
/// assert_eq!(favorite.title, "Morning Jazz");
/// assert_eq!(favorite.kind, Some(FavoriteKind::InstantPlay));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Favorites {
    /// In the order the Sonos app shows them
    favorites: Arc<[Favorite]>,
}

impl Property for Favorites {
    const KEY: &'static str = "favorites";
}

impl SonosProperty for Favorites {
    const SCOPE: Scope = Scope::System;
    const SERVICE: Service = Service::ContentDirectory;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Favorites(self.clone()))
    }
}

impl Favorites {
    /// The ContentDirectory container that holds them, for `Browse`
    pub const CONTAINER: &'static str = "FV:2";

    /// A list of these favorites
    pub fn new(favorites: Vec<Favorite>) -> Self {
        Self {
            favorites: favorites.into(),
        }
    }

    /// The favorites among `objects`, the children `Browse` of `FV:2`
    /// returns. Containers are skipped: every favorite is an item.
    pub fn from_didl(objects: &[DidlObject]) -> Self {
        let favorites = objects
            .iter()
            .filter(|object| !object.is_container)
            .map(Favorite::from_didl)
            .collect();
        Self { favorites }
    }

    /// Each favorite, in the order the Sonos app shows them
    pub fn iter(&self) -> impl Iterator<Item = &Favorite> {
        self.favorites.iter()
    }

    /// How many favorites there are
    pub fn len(&self) -> usize {
        self.favorites.len()
    }

    /// Whether the household has no favorites
    pub fn is_empty(&self) -> bool {
        self.favorites.is_empty()
    }
}

/// One Sonos favorite: a station, playlist, album, track or show saved in
/// the Sonos app
///
/// `#[non_exhaustive]`: build one with [`Favorite::new`] and set the fields
/// you need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Favorite {
    /// The favorite's object id, e.g. `FV:2/12`
    pub id: String,
    /// Its name in the Sonos app (`dc:title`)
    pub title: String,
    /// The URI to play (`res`). `None` for a shortcut that opens the music
    /// service rather than playing a fixed URI.
    pub uri: Option<String>,
    /// The DIDL-Lite metadata to play it with (`r:resMD`)
    pub metadata: Option<String>,
    /// Its artwork (`upnp:albumArtURI`). It may be a path relative to the
    /// speaker's `http://<ip>:1400`.
    pub album_art_uri: Option<String>,
    /// What the Sonos app shows under the title, usually the music service
    /// (`r:description`), e.g. `Sonos Radio`
    pub description: Option<String>,
    /// How the Sonos app opens it (`r:type`); `None` when the device does not
    /// say
    pub kind: Option<FavoriteKind>,
}

impl Favorite {
    /// A favorite with this id and title, every other field empty
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            uri: None,
            metadata: None,
            album_art_uri: None,
            description: None,
            kind: None,
        }
    }

    fn from_didl(object: &DidlObject) -> Self {
        Self {
            id: object.id.clone(),
            title: object.title.clone().unwrap_or_default(),
            uri: object.uri.clone(),
            metadata: object.resource_metadata.clone(),
            album_art_uri: object.album_art_uri.clone(),
            description: object.description.clone(),
            kind: object.item_type.as_deref().map(FavoriteKind::from_upnp),
        }
    }
}

/// How the Sonos app opens a favorite (`r:type`)
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum FavoriteKind {
    /// It plays at once (`instantPlay`): a station, track or playlist
    InstantPlay,
    /// It opens a view to browse (`shortcut`), such as a Sonos Radio
    /// collection
    Shortcut,
    /// A value this crate does not recognise, kept as sent
    Other(String),
}

impl FavoriteKind {
    /// Parse `r:type`. Never fails: an unrecognised value is
    /// [`FavoriteKind::Other`].
    pub fn from_upnp(value: &str) -> Self {
        match value.trim() {
            "instantPlay" => Self::InstantPlay,
            "shortcut" => Self::Shortcut,
            other => Self::Other(other.to_string()),
        }
    }
}

/// The household's Sonos playlists
///
/// Sonos keeps one list of saved playlists per household (the `SQ:`
/// container), and every speaker serves the same copy. ContentDirectory
/// events never carry the list: each playlist saved, renamed, edited or
/// deleted, on any speaker or in the Sonos app, bumps the household's
/// `SavedQueuesUpdateID`, and `sonos-sdk` reads the list again with
/// `Browse`. A new watch reads it too.
///
/// ```
/// # use sonos_api::services::content_directory::DidlObject;
/// # use sonos_state::Playlists;
/// let objects = DidlObject::parse_list(
///     r#"<DIDL-Lite><container id="SQ:0" parentID="SQ:"><dc:title>Road Trip</dc:title><res>file:///jffs/settings/savedqueues.rsq#0</res></container></DIDL-Lite>"#,
/// )
/// .unwrap();
/// let playlists = Playlists::from_didl(&objects);
/// let playlist = playlists.iter().next().unwrap();
/// assert_eq!(playlist.id, "SQ:0");
/// assert_eq!(playlist.title, "Road Trip");
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlists {
    /// In the order the Sonos app shows them
    playlists: Arc<[Playlist]>,
}

impl Property for Playlists {
    const KEY: &'static str = "playlists";
}

impl SonosProperty for Playlists {
    const SCOPE: Scope = Scope::System;
    const SERVICE: Service = Service::ContentDirectory;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Playlists(self.clone()))
    }
}

impl Playlists {
    /// The ContentDirectory container that holds them, for `Browse`
    pub const CONTAINER: &'static str = "SQ:";

    /// A list of these playlists
    pub fn new(playlists: Vec<Playlist>) -> Self {
        Self {
            playlists: playlists.into(),
        }
    }

    /// The playlists among `objects`, the children `Browse` of `SQ:`
    /// returns. Items are skipped: every playlist is a container.
    pub fn from_didl(objects: &[DidlObject]) -> Self {
        let playlists = objects
            .iter()
            .filter(|object| object.is_container)
            .map(Playlist::from_didl)
            .collect();
        Self { playlists }
    }

    /// Each playlist, in the order the Sonos app shows them
    pub fn iter(&self) -> impl Iterator<Item = &Playlist> {
        self.playlists.iter()
    }

    /// How many playlists there are
    pub fn len(&self) -> usize {
        self.playlists.len()
    }

    /// Whether the household has no playlists
    pub fn is_empty(&self) -> bool {
        self.playlists.is_empty()
    }
}

/// One Sonos playlist: a queue saved in the Sonos app
///
/// It carries no track count: `Browse` of `SQ:` does not say, and counting
/// would cost one more request per playlist (`Browse` of its id).
///
/// `#[non_exhaustive]`: build one with [`Playlist::new`] and set the fields
/// you need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Playlist {
    /// The playlist's object id, e.g. `SQ:3`. `Browse` of it lists the
    /// tracks.
    pub id: String,
    /// Its name in the Sonos app (`dc:title`). Names need not be unique.
    pub title: String,
    /// The URI that plays it (`res`), e.g.
    /// `file:///jffs/settings/savedqueues.rsq#3`
    pub uri: Option<String>,
    /// Its artwork (`upnp:albumArtURI`, the first of up to four). It may be a
    /// path relative to the speaker's `http://<ip>:1400`.
    pub album_art_uri: Option<String>,
}

impl Playlist {
    /// A playlist with this id and title, every other field empty
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            uri: None,
            album_art_uri: None,
        }
    }

    fn from_didl(object: &DidlObject) -> Self {
        Self {
            id: object.id.clone(),
            title: object.title.clone().unwrap_or_default(),
            uri: object.uri.clone(),
            album_art_uri: object.album_art_uri.clone(),
        }
    }
}

/// The group's queue: every track in it, in play order
///
/// A group plays its coordinator's queue (`Q:0`), so a group member reads
/// the coordinator's copy, as it does for [`QueuePosition`]. A member's own
/// `Q:0` is not the group's: live, members of a 224-track group held 0
/// tracks, or a stale copy.
///
/// Queue events never carry the tracks: each track added, removed or moved
/// bumps the coordinator's queue version, and `sonos-sdk` reads the queue
/// again with `Browse`. A new watch reads it too. Every change carries the
/// whole list, which can run to hundreds of tracks. Its clones share the
/// tracks rather than copying them, so every watcher's event and the
/// store hold one copy between them.
///
/// ```
/// # use sonos_api::services::content_directory::DidlObject;
/// # use sonos_state::Queue;
/// let objects = DidlObject::parse_list(
///     r#"<DIDL-Lite><item id="Q:0/1" parentID="Q:0"><dc:title>Always almost there</dc:title><dc:creator>Tom Stills Quartet</dc:creator></item></DIDL-Lite>"#,
/// )
/// .unwrap();
/// let queue = Queue::from_didl(&objects, 4);
/// let track = queue.iter().next().unwrap();
/// assert_eq!(track.position, 1);
/// assert_eq!(track.display(), "Tom Stills Quartet - Always almost there");
/// assert_eq!(queue.update_id(), 4);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    /// In play order
    items: Arc<[QueueItem]>,
    update_id: u32,
}

impl Property for Queue {
    const KEY: &'static str = "queue";
}

impl SonosProperty for Queue {
    const SCOPE: Scope = Scope::Speaker;
    const SERVICE: Service = Service::Queue;

    fn to_change(&self) -> Option<crate::decoder::PropertyChange> {
        Some(crate::decoder::PropertyChange::Queue(self.clone()))
    }
}

impl Queue {
    /// The ContentDirectory container that holds it, for `Browse`
    pub const CONTAINER: &'static str = "Q:0";

    /// A queue of these tracks, at version `update_id`
    pub fn new(items: Vec<QueueItem>, update_id: u32) -> Self {
        Self {
            items: items.into(),
            update_id,
        }
    }

    /// The tracks among `objects`, the children `Browse` of `Q:0` returns,
    /// numbered from 1 in that order. `update_id` is the `UpdateID` it
    /// returned. Containers are skipped: every track is an item.
    pub fn from_didl(objects: &[DidlObject], update_id: u32) -> Self {
        let items = objects
            .iter()
            .filter(|object| !object.is_container)
            .zip(1..)
            .map(|(object, position)| QueueItem::from_didl(object, position))
            .collect();
        Self { items, update_id }
    }

    /// The queue's version (`UpdateID`), on the speaker it was read from. It
    /// rises on every track added, removed or moved.
    pub fn update_id(&self) -> u32 {
        self.update_id
    }

    /// Each track, in play order
    pub fn iter(&self) -> impl Iterator<Item = &QueueItem> {
        self.items.iter()
    }

    /// How many tracks there are
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the queue has no tracks
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// One track in the [`Queue`]
///
/// `#[non_exhaustive]`: build one with [`QueueItem::new`] and set the fields
/// you need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct QueueItem {
    /// Its 1-based place in the queue, the number
    /// [`QueuePosition::track`] uses while the group plays the queue
    pub position: u32,
    /// `dc:title`
    pub title: Option<String>,
    /// `dc:creator`
    pub artist: Option<String>,
    /// `upnp:album`
    pub album: Option<String>,
    /// `upnp:albumArtURI`, usually a path relative to the speaker
    /// (`/getaa?...`): see [`QueueItem::album_art_url`]
    pub album_art_uri: Option<String>,
    /// The URI it plays (`res`)
    pub uri: Option<String>,
    /// Its length in milliseconds (`res@duration`), when the device says
    pub duration_ms: Option<u64>,
}

impl QueueItem {
    /// The track at `position` (1-based), every other field empty
    pub fn new(position: u32) -> Self {
        Self {
            position,
            title: None,
            artist: None,
            album: None,
            album_art_uri: None,
            uri: None,
            duration_ms: None,
        }
    }

    fn from_didl(object: &DidlObject, position: u32) -> Self {
        Self {
            position,
            title: object.title.clone(),
            artist: object.creator.clone(),
            album: object.album.clone(),
            album_art_uri: object.album_art_uri.clone(),
            uri: object.uri.clone(),
            duration_ms: crate::decoder::parse_duration_ms(object.duration.as_deref()),
        }
    }

    /// `"{artist} - {title}"`, as [`CurrentTrack::display`]
    pub fn display(&self) -> String {
        track_display(self.artist.as_deref(), self.title.as_deref())
    }

    /// Album art as an absolute URL, as [`CurrentTrack::album_art_url`].
    /// `speaker_ip` is the speaker the queue was read from, the group
    /// coordinator.
    pub fn album_art_url(&self, speaker_ip: std::net::IpAddr) -> Option<String> {
        absolute_album_art_url(self.album_art_uri.as_deref()?, speaker_ip)
    }
}

// ============================================================================
// Topology
// ============================================================================

/// System-wide topology of all speakers and groups, as handed to
/// [`StateManager::initialize`](crate::StateManager::initialize).
///
/// A plain data type rather than a property: `initialize()` unpacks it into the
/// speaker and group maps, and nothing stores or watches it whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Topology {
    pub speakers: Vec<SpeakerInfo>,
    pub groups: Vec<GroupInfo>,
}

impl Topology {
    pub fn new(speakers: Vec<SpeakerInfo>, groups: Vec<GroupInfo>) -> Self {
        Self { speakers, groups }
    }

    pub fn empty() -> Self {
        Self {
            speakers: vec![],
            groups: vec![],
        }
    }

    pub fn speaker_count(&self) -> usize {
        self.speakers.len()
    }

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }
}

impl Default for Topology {
    fn default() -> Self {
        Self::empty()
    }
}

/// Group information for topology
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub id: GroupId,
    pub coordinator_id: crate::model::SpeakerId,
    pub member_ids: Vec<crate::model::SpeakerId>,
}

impl GroupInfo {
    pub fn new(
        id: GroupId,
        coordinator_id: crate::model::SpeakerId,
        member_ids: Vec<crate::model::SpeakerId>,
    ) -> Self {
        Self {
            id,
            coordinator_id,
            member_ids,
        }
    }

    pub fn is_standalone(&self) -> bool {
        self.member_ids.len() == 1
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// `(id, role)` of each member, in set order.
    fn roles(set: &BondedSet) -> Vec<(&str, ChannelRole)> {
        set.members
            .iter()
            .map(|member| (member.id.as_str(), member.role()))
            .collect()
    }

    /// Basement's live map: a Playbar with two Sonos One surrounds.
    #[test]
    fn test_bonded_set_reads_a_home_theater() {
        let set = BondedSet::from_channel_maps(
            "RINCON_5CAAFDAE58BD01400:LF,RF;RINCON_7828CA128F0001400:LR;RINCON_7828CAFB9D9C01400:RR",
            "",
        );

        assert_eq!(set.kind, BondKind::HomeTheater);
        assert_eq!(
            roles(&set),
            [
                ("RINCON_5CAAFDAE58BD01400", ChannelRole::Main),
                ("RINCON_7828CA128F0001400", ChannelRole::LeftSurround),
                ("RINCON_7828CAFB9D9C01400", ChannelRole::RightSurround),
            ]
        );
        assert_eq!(
            set.role_of(&SpeakerId::new("RINCON_7828CAFB9D9C01400")),
            Some(ChannelRole::RightSurround)
        );
        assert_eq!(set.role_of(&SpeakerId::new("RINCON_OTHER")), None);
    }

    #[test]
    fn test_bonded_set_reads_a_stereo_pair_with_a_sub() {
        let set =
            BondedSet::from_channel_maps("", "RINCON_L:LF,LF;RINCON_R:RF,RF;RINCON_SUB:SW,SW");

        assert_eq!(set.kind, BondKind::StereoPair);
        assert_eq!(
            roles(&set),
            [
                ("RINCON_L", ChannelRole::Left),
                ("RINCON_R", ChannelRole::Right),
                ("RINCON_SUB", ChannelRole::Sub),
            ]
        );
        let subs: Vec<_> = set.members_with(ChannelRole::Sub).collect();
        assert_eq!(
            subs,
            [&BondedMember::new(SpeakerId::new("RINCON_SUB"), "SW,SW")]
        );
    }

    #[test]
    fn test_bonded_set_kind_without_a_pair() {
        let with_sub = BondedSet::from_channel_maps("", "RINCON_A:LF,RF;RINCON_SUB:SW,SW");
        assert_eq!(with_sub.kind, BondKind::WithSub);
        assert!(with_sub.is_bonded());

        let standalone = BondedSet::from_channel_maps("", "");
        assert_eq!(standalone, BondedSet::standalone());
        assert!(!standalone.is_bonded());
    }

    #[test]
    fn test_channel_roles_from_channel_lists() {
        for (channels, role) in [
            ("LF,RF", ChannelRole::Main),
            ("LF,LF", ChannelRole::Left),
            ("RF,RF", ChannelRole::Right),
            ("LR", ChannelRole::LeftSurround),
            ("RR", ChannelRole::RightSurround),
            ("SW", ChannelRole::Sub),
            ("SW,SW", ChannelRole::Sub),
            ("LF,SW", ChannelRole::Other("LF,SW".to_string())),
            ("", ChannelRole::Other(String::new())),
        ] {
            assert_eq!(ChannelRole::from_channels(channels), role, "{channels}");
        }
    }

    /// A satellite's `ChannelRole` and `SatelliteRole` convert into each other
    /// and share a label.
    #[test]
    fn test_channel_role_matches_satellite_role() {
        for channels in ["LR", "RR", "SW", "LH"] {
            let channel_role = ChannelRole::from_channels(channels);
            let satellite_role = SatelliteRole::from_channels(channels);
            assert_eq!(
                channel_role.satellite_role().as_ref(),
                Some(&satellite_role)
            );
            assert_eq!(ChannelRole::from(satellite_role.clone()), channel_role);
            if !matches!(satellite_role, SatelliteRole::Other(_)) {
                assert_eq!(channel_role.label(), satellite_role.label());
            }
        }
        for main in ["LF,RF", "LF,LF", "RF,RF"] {
            assert_eq!(ChannelRole::from_channels(main).satellite_role(), None);
        }
    }

    #[test]
    fn test_volume_clamping() {
        assert_eq!(Volume::new(50).value(), 50);
        assert_eq!(Volume::new(150).value(), 100);
        assert_eq!(Volume::new(0).value(), 0);
    }

    #[test]
    fn test_balance_position() {
        assert_eq!(Balance::CENTER.position(), 0);
        assert_eq!(Balance::new(0, 100).position(), 100);
        assert_eq!(Balance::new(100, 0).position(), -100);
        assert_eq!(Balance::new(200, 0).position(), -100);
        assert_eq!(Balance::from_position(100), Balance::new(0, 100));
        assert_eq!(Balance::from_position(-30), Balance::new(100, 70));
        assert_eq!(Balance::from_position(i8::MIN), Balance::new(100, 0));
        for position in -100..=100 {
            assert_eq!(Balance::from_position(position).position(), position);
        }
    }

    #[test]
    fn test_bass_clamping() {
        assert_eq!(Bass::new(0).value(), 0);
        assert_eq!(Bass::new(-15).value(), -10);
        assert_eq!(Bass::new(15).value(), 10);
    }

    #[test]
    fn test_playback_state_parsing() {
        assert_eq!(
            PlaybackState::from_transport_state("PLAYING"),
            PlaybackState::Playing
        );
        assert_eq!(
            PlaybackState::from_transport_state("PAUSED_PLAYBACK"),
            PlaybackState::Paused
        );
        assert_eq!(
            PlaybackState::from_transport_state("STOPPED"),
            PlaybackState::Stopped
        );
        assert_eq!(
            PlaybackState::from_transport_state("paused_playback"),
            PlaybackState::Paused
        );
        assert_eq!(
            PlaybackState::from_transport_state("TRANSITIONING"),
            PlaybackState::Transitioning
        );
        assert_eq!(
            PlaybackState::from_transport_state("unknown"),
            PlaybackState::Transitioning
        );
    }

    #[test]
    fn test_position_progress() {
        let pos = Position::new(30_000, 180_000); // 30s / 3min
        assert!((pos.progress() - 0.1667).abs() < 0.001);

        let zero_duration = Position::new(1000, 0);
        assert_eq!(zero_duration.progress(), 0.0);
    }

    #[test]
    fn test_position_time_parsing() {
        assert_eq!(Position::parse_time_to_ms("0:00:00"), Some(0));
        assert_eq!(Position::parse_time_to_ms("0:01:00"), Some(60_000));
        assert_eq!(Position::parse_time_to_ms("1:00:00"), Some(3_600_000));
        assert_eq!(Position::parse_time_to_ms("0:03:45"), Some(225_000));
        assert_eq!(Position::parse_time_to_ms("0:03:45.500"), Some(225_500));
        assert_eq!(Position::parse_time_to_ms("NOT_IMPLEMENTED"), None);
    }

    #[test]
    fn test_current_track_display() {
        let track = CurrentTrack {
            title: Some("Song".to_string()),
            artist: Some("Artist".to_string()),
            album: None,
            album_art_uri: None,
            uri: None,
            duration_ms: None,
        };
        assert_eq!(track.display(), "Artist - Song");

        let title_only = CurrentTrack {
            title: Some("Song".to_string()),
            artist: None,
            album: None,
            album_art_uri: None,
            uri: None,
            duration_ms: None,
        };
        assert_eq!(title_only.display(), "Song");
    }

    #[test]
    fn test_current_track_album_art_url() {
        let track = |art: Option<&str>| CurrentTrack {
            album_art_uri: art.map(str::to_string),
            ..CurrentTrack::new()
        };
        let v4 = "192.168.1.20".parse().unwrap();

        assert_eq!(
            track(Some("/getaa?s=1&u=x")).album_art_url(v4).as_deref(),
            Some("http://192.168.1.20:1400/getaa?s=1&u=x")
        );
        assert_eq!(
            track(Some("getaa?s=1")).album_art_url(v4).as_deref(),
            Some("http://192.168.1.20:1400/getaa?s=1")
        );
        assert_eq!(
            track(Some("https://i.scdn.co/image/abc"))
                .album_art_url(v4)
                .as_deref(),
            Some("https://i.scdn.co/image/abc")
        );
        assert_eq!(
            track(Some("/getaa?s=1"))
                .album_art_url("fe80::1".parse().unwrap())
                .as_deref(),
            Some("http://[fe80::1]:1400/getaa?s=1")
        );
        assert_eq!(track(None).album_art_url(v4), None);
        assert_eq!(track(Some("  ")).album_art_url(v4), None);
    }

    #[test]
    fn test_playback_source_from_uri() {
        use PlaybackSource::*;
        let cases = [
            ("x-rincon:RINCON_000E58A0123401400", GroupFollower),
            ("x-rincon-queue:RINCON_000E58A0123401400#0", Queue),
            ("x-sonos-htastream:RINCON_000E58A0123401400:spdif", Tv),
            ("x-rincon-stream:RINCON_000E58A0123401400", LineIn),
            (
                "x-sonos-vli:RINCON_000E58A0123401400:1,airplay:abc",
                VirtualLineIn,
            ),
            ("x-sonosapi-stream:s1?sid=254&flags=32", Stream),
            ("x-sonosapi-radio:ST%3aabc?sid=236", Stream),
            ("x-sonosapi-hls:Api%3atune?sid=204", Stream),
            ("x-rincon-mp3radio://stream.example.com/live", Stream),
            ("aac://http://stream.example.com/live.aac", Stream),
            ("x-sonos-spotify:spotify%3atrack%3aabc?sid=12", Track),
            (
                "x-sonosapi-hls-static:catalog%2ftracks%2fabc?sid=201",
                Track,
            ),
            ("x-file-cifs://nas/music/song.mp3", Track),
            ("X-RINCON:RINCON_000E58A0123401400", GroupFollower),
            ("https://stream.example.com/radio.mp3", Other),
            ("no-scheme", Other),
        ];
        for (uri, expected) in cases {
            assert_eq!(PlaybackSource::from_uri(uri), Some(expected), "{uri}");
        }
        assert_eq!(PlaybackSource::from_uri(""), None);
        assert_eq!(PlaybackSource::from_uri("  "), None);
    }

    #[test]
    fn test_transport_actions_accessors() {
        type Accessor = fn(&TransportActions) -> bool;
        let accessors: [(&str, Accessor); 8] = [
            ("Set", TransportActions::can_set),
            ("Stop", TransportActions::can_stop),
            ("Pause", TransportActions::can_pause),
            ("Play", TransportActions::can_play),
            ("X_DLNA_SeekTime", TransportActions::can_seek_time),
            ("Next", TransportActions::can_next),
            ("Previous", TransportActions::can_previous),
            ("X_DLNA_SeekTrackNr", TransportActions::can_seek_track),
        ];
        // Each accessor answers for its own action and no other.
        for (action, _) in accessors {
            let actions = TransportActions::from_upnp(action);
            for (other, can) in accessors {
                assert_eq!(can(&actions), action == other, "{other} given {action}");
            }
        }
    }

    #[test]
    fn test_transport_status_from_upnp() {
        assert_eq!(TransportStatus::from_upnp("OK"), TransportStatus::Ok);
        assert_eq!(
            TransportStatus::from_upnp(" error_occurred "),
            TransportStatus::ErrorOccurred
        );
        let other = TransportStatus::from_upnp("ERROR_NO_NETWORK");
        assert_eq!(other, TransportStatus::Other("ERROR_NO_NETWORK".into()));
        assert!(!other.is_ok());
        assert_eq!(other.to_string(), "ERROR_NO_NETWORK");
        assert_eq!(TransportStatus::ErrorOccurred.to_string(), "ERROR_OCCURRED");
    }

    #[test]
    fn test_transport_actions_parse_tolerantly() {
        let actions = TransportActions::from_upnp(" play,, X_Future ,");
        assert_eq!(actions.iter().collect::<Vec<_>>(), ["play", "X_Future"]);
        assert!(actions.can_play(), "case is ignored");
        assert!(actions.contains("x_future"), "unknown actions are kept");
        assert_eq!(actions.to_string(), "play, X_Future");
        assert_eq!(TransportActions::from_upnp(""), TransportActions::default());
    }

    #[test]
    fn test_valid_play_modes_allows() {
        let all = [
            PlayMode::Normal,
            PlayMode::RepeatAll,
            PlayMode::RepeatOne,
            PlayMode::ShuffleNoRepeat,
            PlayMode::Shuffle,
            PlayMode::ShuffleRepeatOne,
        ];
        let allowed = |list: &str| -> Vec<PlayMode> {
            let modes = ValidPlayModes::from_upnp(list);
            all.into_iter().filter(|m| modes.allows(*m)).collect()
        };
        assert_eq!(allowed("SHUFFLE,REPEAT,REPEATONE,CROSSFADE"), all);
        assert_eq!(allowed(""), [PlayMode::Normal]);
        assert_eq!(allowed("CROSSFADE"), [PlayMode::Normal]);
        assert_eq!(allowed("REPEAT"), [PlayMode::Normal, PlayMode::RepeatAll]);
        assert_eq!(
            allowed("shuffle,repeatone"),
            [
                PlayMode::Normal,
                PlayMode::RepeatOne,
                PlayMode::ShuffleNoRepeat,
                PlayMode::ShuffleRepeatOne
            ]
        );
    }

    #[test]
    fn test_valid_play_modes_parse_tolerantly() {
        let modes = ValidPlayModes::from_upnp(" CROSSFADE,, X_FUTURE ,");
        assert_eq!(modes.iter().collect::<Vec<_>>(), ["CROSSFADE", "X_FUTURE"]);
        assert!(modes.can_crossfade() && !modes.can_shuffle());
        assert!(modes.contains("x_future"), "unknown modes are kept");
        assert_eq!(modes.to_string(), "CROSSFADE,X_FUTURE");
        assert_eq!(ValidPlayModes::from_upnp(""), ValidPlayModes::default());
    }

    #[test]
    fn test_current_track_source() {
        let follower = CurrentTrack {
            uri: Some("x-rincon:RINCON_000E58A0123401400".to_string()),
            ..CurrentTrack::new()
        };
        assert_eq!(follower.source(), Some(PlaybackSource::GroupFollower));
        assert_eq!(CurrentTrack::new().source(), None);
    }

    #[test]
    fn test_play_mode_round_trips_through_upnp_string() {
        for mode in [
            PlayMode::Normal,
            PlayMode::RepeatAll,
            PlayMode::RepeatOne,
            PlayMode::ShuffleNoRepeat,
            PlayMode::Shuffle,
            PlayMode::ShuffleRepeatOne,
        ] {
            assert_eq!(PlayMode::from_upnp(&mode.to_string()), Some(mode));
        }
        assert_eq!(PlayMode::from_upnp("shuffle"), Some(PlayMode::Shuffle));
        assert_eq!(PlayMode::from_upnp("PARTY"), None);
    }

    #[test]
    fn test_play_mode_shuffle_and_repeat_flags() {
        assert!(!PlayMode::Normal.is_shuffle() && !PlayMode::Normal.is_repeat());
        assert!(PlayMode::ShuffleNoRepeat.is_shuffle() && !PlayMode::ShuffleNoRepeat.is_repeat());
        assert!(PlayMode::Shuffle.is_shuffle() && PlayMode::Shuffle.is_repeat());
        assert!(!PlayMode::RepeatOne.is_shuffle() && PlayMode::RepeatOne.is_repeat());
    }

    #[test]
    fn test_crossfade_mode_from_upnp() {
        assert_eq!(CrossfadeMode::from_upnp("1"), Some(CrossfadeMode(true)));
        assert_eq!(CrossfadeMode::from_upnp("0"), Some(CrossfadeMode(false)));
        assert_eq!(CrossfadeMode::from_upnp("TRUE"), Some(CrossfadeMode(true)));
        assert_eq!(CrossfadeMode::from_upnp(""), None);
    }

    #[test]
    fn test_ir_repeater_round_trips_and_reads_unknown_as_disabled() {
        for mode in [IrRepeater::On, IrRepeater::Off, IrRepeater::Disabled] {
            assert_eq!(IrRepeater::from_value(mode.as_str()), mode);
        }
        assert_eq!(IrRepeater::from_value(""), IrRepeater::Disabled);
    }

    #[test]
    fn test_sleep_timer_from_duration_str() {
        assert_eq!(
            SleepTimer::from_duration_str("01:30:00"),
            SleepTimer::remaining(5_400_000)
        );
        assert_eq!(SleepTimer::from_duration_str(""), SleepTimer::off());
        assert!(!SleepTimer::off().is_active());
        assert!(SleepTimer::remaining(1).is_active());
    }

    #[test]
    fn test_property_constants() {
        assert_eq!(Volume::KEY, "volume");
        assert_eq!(<Volume as SonosProperty>::SCOPE, Scope::Speaker);
    }

    #[test]
    fn test_group_volume_clamping() {
        assert_eq!(GroupVolume::new(50).value(), 50);
        assert_eq!(GroupVolume::new(200).value(), 100);
        assert_eq!(GroupVolume::new(0).value(), 0);
        assert_eq!(GroupVolume::new(100).value(), 100);
    }

    #[test]
    fn test_group_volume_property_metadata() {
        assert_eq!(GroupVolume::KEY, "group_volume");
        assert_eq!(<GroupVolume as SonosProperty>::SCOPE, Scope::Group);
        assert_eq!(
            <GroupVolume as SonosProperty>::SERVICE,
            Service::GroupRenderingControl
        );
    }

    #[test]
    fn test_battery_from_roam_more_info() {
        let battery =
            Battery::from_more_info("RawBattPct:89,BattPct:99,BattChg:CHARGING,BattTmp:35");
        assert_eq!(
            battery,
            Some(Battery::new(99, ChargingState::Charging, Some(35)))
        );

        let battery = Battery::from_more_info("BattPct:40,BattChg:NOT_CHARGING");
        assert_eq!(
            battery,
            Some(Battery::new(40, ChargingState::NotCharging, None))
        );
    }

    #[test]
    fn test_battery_keys_on_batt_pct() {
        // Connect:Amp, then the Playbar and Ones.
        assert_eq!(Battery::from_more_info("TargetRoomName:Bathroom"), None);
        assert_eq!(Battery::from_more_info(""), None);
        // RawBattPct alone is not BattPct.
        assert_eq!(Battery::from_more_info("RawBattPct:89"), None);
    }

    /// A group as the topology lists it: `coordinator` first, then `others`,
    /// each `(room, invisible)`.
    fn zone_group(coordinator: &str, others: &[(&str, bool)]) -> ZoneGroupInfo {
        use sonos_api::services::zone_group_topology::ZoneGroupMemberInfo;
        let member = |i: usize, room: &str, invisible: bool| {
            let mut member = ZoneGroupMemberInfo::new(format!("RINCON_{i}"), "", room);
            member.invisible = if invisible { "1" } else { "" }.to_string();
            member
        };
        let mut members = vec![member(0, coordinator, false)];
        for (i, (room, invisible)) in others.iter().enumerate() {
            members.push(member(i + 1, room, *invisible));
        }
        ZoneGroupInfo::new("RINCON_0", "RINCON_9:1", members)
    }

    #[test]
    fn test_group_name_counts_the_other_rooms() {
        let name = |group: &ZoneGroupInfo| GroupName::from_zone_group(group).map(|n| n.0);

        assert_eq!(
            name(&zone_group("Office / Roam", &[])).as_deref(),
            Some("Office / Roam")
        );
        let bedroom = zone_group(
            "Bedroom",
            &[
                ("Bathroom", false),
                ("Kitchen", false),
                ("Living Room", false),
            ],
        );
        assert_eq!(name(&bedroom).as_deref(), Some("Bedroom + 3"));
    }

    /// The second speaker of a stereo pair is a member but not a room.
    #[test]
    fn test_group_name_skips_invisible_members() {
        let pair = zone_group("Den", &[("Den", true)]);
        assert_eq!(
            GroupName::from_zone_group(&pair),
            Some(GroupName::new("Den"))
        );

        let pair_and_kitchen = zone_group("Den", &[("Den", true), ("Kitchen", false)]);
        assert_eq!(
            GroupName::from_zone_group(&pair_and_kitchen),
            Some(GroupName::new("Den + 1"))
        );
    }

    #[test]
    fn test_group_name_needs_its_coordinator() {
        let mut group = zone_group("Den", &[("Kitchen", false)]);
        group.coordinator = "RINCON_GONE".to_string();
        assert_eq!(GroupName::from_zone_group(&group), None);
    }

    #[test]
    fn test_battery_unknown_charging_state() {
        let battery = Battery::from_more_info("BattPct:50,BattChg:FULL").unwrap();
        assert_eq!(battery.charging, ChargingState::Unknown);
    }

    #[test]
    fn test_group_membership_always_has_valid_group_id() {
        // GroupMembership always requires a valid GroupId
        let group_id = GroupId::new("RINCON_12345:1");
        let membership = GroupMembership::new(group_id.clone(), true);

        // Verify group_id is always present and matches what was provided
        assert_eq!(membership.group_id, group_id);
        assert!(!membership.group_id.as_str().is_empty());
    }

    #[test]
    fn test_group_membership_is_coordinator_flag() {
        let group_id = GroupId::new("RINCON_12345:1");

        // Test coordinator
        let coordinator = GroupMembership::new(group_id.clone(), true);
        assert!(coordinator.is_coordinator);

        // Test non-coordinator (member)
        let member = GroupMembership::new(group_id.clone(), false);
        assert!(!member.is_coordinator);
    }

    #[test]
    fn test_group_membership_equality() {
        let group_id = GroupId::new("RINCON_12345:1");

        let membership1 = GroupMembership::new(group_id.clone(), true);
        let membership2 = GroupMembership::new(group_id.clone(), true);
        let membership3 = GroupMembership::new(group_id.clone(), false);
        let membership4 = GroupMembership::new(GroupId::new("RINCON_67890:1"), true);

        // Same group_id and is_coordinator should be equal
        assert_eq!(membership1, membership2);

        // Different is_coordinator should not be equal
        assert_ne!(membership1, membership3);

        // Different group_id should not be equal
        assert_ne!(membership1, membership4);
    }

    #[test]
    fn test_group_membership_property_metadata() {
        assert_eq!(GroupMembership::KEY, "group_membership");
        assert_eq!(<GroupMembership as SonosProperty>::SCOPE, Scope::Speaker);
        assert_eq!(
            <GroupMembership as SonosProperty>::SERVICE,
            Service::ZoneGroupTopology
        );
    }

    #[test]
    fn test_group_mute_property_metadata() {
        assert_eq!(GroupMute::KEY, "group_mute");
        assert_eq!(<GroupMute as SonosProperty>::SCOPE, Scope::Group);
        assert_eq!(
            <GroupMute as SonosProperty>::SERVICE,
            Service::GroupRenderingControl
        );
    }

    #[test]
    fn test_group_volume_changeable_property_metadata() {
        assert_eq!(GroupVolumeChangeable::KEY, "group_volume_changeable");
        assert_eq!(
            <GroupVolumeChangeable as SonosProperty>::SCOPE,
            Scope::Group
        );
        assert_eq!(
            <GroupVolumeChangeable as SonosProperty>::SERVICE,
            Service::GroupRenderingControl
        );
    }

    /// Two alarms in the shape `ListAlarms` returns them (attribute names and
    /// order from the svrooij AlarmClock docs; this household has no alarms).
    const ALARM_LIST: &str = r#"<Alarms><Alarm ID="14" StartTime="07:00:00" Duration="02:00:00" Recurrence="WEEKDAYS" Enabled="1" RoomUUID="RINCON_000E58334A8601400" ProgramURI="x-rincon-buzzer:0" ProgramMetaData="" PlayMode="SHUFFLE_NOREPEAT" Volume="25" IncludeLinkedZones="0"/><Alarm ID="15" StartTime="09:30:00" Duration="01:00:00" Recurrence="ON_06" Enabled="0" RoomUUID="RINCON_5CAAFDAE58BD01400" ProgramURI="x-sonosapi-stream:s24940?sid=254" ProgramMetaData="&lt;DIDL-Lite&gt;&lt;/DIDL-Lite&gt;" PlayMode="NORMAL" Volume="12" IncludeLinkedZones="1"/></Alarms>"#;

    #[test]
    fn alarms_read_every_attribute() {
        let alarms = Alarms::from_list_xml(ALARM_LIST);

        let mut weekday = Alarm::new(14, SpeakerId::new("RINCON_000E58334A8601400"));
        weekday.start_time = "07:00:00".into();
        weekday.duration = "02:00:00".into();
        weekday.recurrence = Recurrence::Weekdays;
        weekday.enabled = true;
        weekday.program_uri = "x-rincon-buzzer:0".into();
        weekday.play_mode = Some(PlayMode::ShuffleNoRepeat);
        weekday.volume = 25;

        let mut weekend = Alarm::new(15, SpeakerId::new("RINCON_5CAAFDAE58BD01400"));
        weekend.start_time = "09:30:00".into();
        weekend.duration = "01:00:00".into();
        weekend.recurrence = Recurrence::On(vec![Weekday::Sunday, Weekday::Saturday]);
        weekend.program_uri = "x-sonosapi-stream:s24940?sid=254".into();
        weekend.program_metadata = "<DIDL-Lite></DIDL-Lite>".into();
        weekend.play_mode = Some(PlayMode::Normal);
        weekend.volume = 12;
        weekend.include_linked_zones = true;

        assert_eq!(alarms, Alarms::new(vec![weekday, weekend]));
    }

    #[test]
    fn alarms_read_an_empty_list() {
        // What every speaker in this household answered, 2026-12-09.
        let alarms = Alarms::from_list_xml("<Alarms></Alarms>");
        assert!(alarms.is_empty());
        assert_eq!(alarms.len(), 0);
    }

    #[test]
    fn alarms_skip_an_alarm_without_a_numeric_id() {
        let alarms = Alarms::from_list_xml(
            r#"<Alarms><Alarm ID="x" StartTime="06:00:00"/><Alarm ID="7" StartTime="08:00:00"/></Alarms>"#,
        );
        let ids: Vec<u32> = alarms.iter().map(|alarm| alarm.id).collect();
        assert_eq!(ids, [7]);
    }

    #[test]
    fn alarms_read_an_unreadable_list_as_empty() {
        assert!(Alarms::from_list_xml("<Alarms><Alarm").is_empty());
    }

    #[test]
    fn software_update_reads_the_update_item() {
        // Every speaker's AvailableSoftwareUpdate, 2026-12-09 (shortened).
        let update = SoftwareUpdate::from_upnp(
            r#"<UpdateItem xmlns="urn:schemas-rinconnetworks-com:update-1-0" Type="Software" Version="98.1-83231" UpdateURL="http://update-firmware.sonos.com/firmware/98.1-83231" DownloadSize="0" Swgen="2"/>"#,
        );
        assert_eq!(
            update.available,
            Some(UpdateItem {
                version: "98.1-83231".to_string(),
                kind: "Software".to_string(),
                url: Some("http://update-firmware.sonos.com/firmware/98.1-83231".to_string()),
            })
        );
    }

    #[test]
    fn software_update_reads_empty_and_unreadable_values_as_none() {
        assert_eq!(SoftwareUpdate::from_upnp(""), SoftwareUpdate::none());
        assert_eq!(
            SoftwareUpdate::from_upnp("<UpdateItem"),
            SoftwareUpdate::none()
        );
        assert_eq!(
            SoftwareUpdate::from_upnp(r#"<UpdateItem Type="Software"/>"#),
            SoftwareUpdate::none()
        );
    }

    #[test]
    fn software_update_is_newer_only_than_older_versions() {
        let update = SoftwareUpdate::new(UpdateItem::new("98.1-83231"));
        // The household's two versions on 2026-12-09.
        assert!(update.is_newer_than(&SoftwareVersion::new("92.0-71170")));
        assert!(update.is_newer_than(&SoftwareVersion::new("86.2-70230")));
        assert!(!update.is_newer_than(&SoftwareVersion::new("98.1-83231")));
        // By number, not by text: 100 > 98.
        assert!(!update.is_newer_than(&SoftwareVersion::new("100.0-1")));
        // Not numbers: any other version counts.
        assert!(update.is_newer_than(&SoftwareVersion::new("unknown")));
    }

    #[test]
    fn software_update_is_household_wide() {
        assert_eq!(SoftwareUpdate::KEY, "software_update");
        assert_eq!(<SoftwareUpdate as SonosProperty>::SCOPE, Scope::System);
        assert_eq!(
            <SoftwareUpdate as SonosProperty>::SERVICE,
            Service::ZoneGroupTopology
        );
    }

    #[test]
    fn alarms_are_household_wide() {
        assert_eq!(Alarms::KEY, "alarms");
        assert_eq!(<Alarms as SonosProperty>::SCOPE, Scope::System);
        assert_eq!(<Alarms as SonosProperty>::SERVICE, Service::AlarmClock);
    }

    #[test]
    fn favorites_read_browse_fv2() {
        // Basement Playbar, Browse FV:2, 2026-12-09, plus a made-up instantPlay
        // favorite (this household has none) and a container to skip.
        let objects = DidlObject::parse_list(
            r#"<DIDL-Lite><item id="FV:2/1" parentID="FV:2" restricted="false"><dc:title>Discover Sonos Radio</dc:title><upnp:class>object.itemobject.item.sonos-favorite</upnp:class><r:ordinal>0</r:ordinal><res></res><r:type>shortcut</r:type><r:description>Sonos Radio</r:description><r:resMD>&lt;DIDL-Lite/&gt;</r:resMD></item><container id="FV:2/9" parentID="FV:2"/><item id="FV:2/7" parentID="FV:2"><dc:title>Jazz 24</dc:title><res protocolInfo="x-sonosapi-stream:*:*:*">x-sonosapi-stream:s24940?sid=254</res><upnp:albumArtURI>https://example.com/jazz.png</upnp:albumArtURI><r:type>instantPlay</r:type></item></DIDL-Lite>"#,
        )
        .unwrap();

        let favorites = Favorites::from_didl(&objects);

        let mut radio = Favorite::new("FV:2/1", "Discover Sonos Radio");
        radio.metadata = Some("<DIDL-Lite/>".into());
        radio.description = Some("Sonos Radio".into());
        radio.kind = Some(FavoriteKind::Shortcut);
        let mut jazz = Favorite::new("FV:2/7", "Jazz 24");
        jazz.uri = Some("x-sonosapi-stream:s24940?sid=254".into());
        jazz.album_art_uri = Some("https://example.com/jazz.png".into());
        jazz.kind = Some(FavoriteKind::InstantPlay);
        assert_eq!(favorites, Favorites::new(vec![radio, jazz]));
    }

    #[test]
    fn favorite_kind_keeps_an_unknown_type() {
        assert_eq!(
            FavoriteKind::from_upnp("podcast"),
            FavoriteKind::Other("podcast".into())
        );
    }

    #[test]
    fn favorites_are_household_wide() {
        assert_eq!(Favorites::KEY, "favorites");
        assert_eq!(<Favorites as SonosProperty>::SCOPE, Scope::System);
        assert_eq!(
            <Favorites as SonosProperty>::SERVICE,
            Service::ContentDirectory
        );
    }

    #[test]
    fn playlists_read_browse_sq() {
        // Basement Playbar, Browse SQ:, 2026-12-09 (artwork shortened), plus an
        // item to skip.
        let objects = DidlObject::parse_list(
            r#"<DIDL-Lite><container id="SQ:0" parentID="SQ:" restricted="true"><dc:title>ClaudeValidation</dc:title><res protocolInfo="file:*:audio/mpegurl:*">file:///jffs/settings/savedqueues.rsq#0</res><upnp:class>object.container.playlistContainer</upnp:class><upnp:albumArtURI>/getaa?s=1&amp;u=first</upnp:albumArtURI><upnp:albumArtURI>/getaa?s=1&amp;u=second</upnp:albumArtURI></container><item id="SQ:0/1" parentID="SQ:0"><dc:title>A track</dc:title></item><container id="SQ:1" parentID="SQ:" restricted="true"><dc:title>SDK Integration Test</dc:title><res protocolInfo="file:*:audio/mpegurl:*">file:///jffs/settings/savedqueues.rsq#1</res></container></DIDL-Lite>"#,
        )
        .unwrap();

        let playlists = Playlists::from_didl(&objects);

        let mut validation = Playlist::new("SQ:0", "ClaudeValidation");
        validation.uri = Some("file:///jffs/settings/savedqueues.rsq#0".into());
        validation.album_art_uri = Some("/getaa?s=1&u=first".into());
        let mut integration = Playlist::new("SQ:1", "SDK Integration Test");
        integration.uri = Some("file:///jffs/settings/savedqueues.rsq#1".into());
        assert_eq!(playlists, Playlists::new(vec![validation, integration]));
    }

    #[test]
    fn playlists_are_household_wide() {
        assert_eq!(Playlists::KEY, "playlists");
        assert_eq!(<Playlists as SonosProperty>::SCOPE, Scope::System);
        assert_eq!(
            <Playlists as SonosProperty>::SERVICE,
            Service::ContentDirectory
        );
    }

    #[test]
    fn queue_reads_browse_q0() {
        // Bedroom, Browse Q:0, 2026-12-09 (first track), the probe track
        // added to the Roam's queue that day, and a container to skip.
        let objects = DidlObject::parse_list(
            r#"<DIDL-Lite><item id="Q:0/1" parentID="Q:0" restricted="true"><res protocolInfo="sonos.com-spotify:*:audio/x-spotify:*" duration="0:02:44">x-sonos-spotify:spotify%3atrack%3a2SHj1Po1J90JMHSqVxaWB0?sid=12&amp;flags=8232&amp;sn=2</res><upnp:albumArtURI>/getaa?s=1&amp;u=x-sonos-spotify</upnp:albumArtURI><dc:title>Always almost there</dc:title><upnp:class>object.item.audioItem.musicTrack</upnp:class><dc:creator>Tom Stills Quartet</dc:creator><upnp:album>Always almost there</upnp:album></item><container id="Q:0/9" parentID="Q:0"/><item id="Q:0/2" parentID="Q:0" restricted="true"><res protocolInfo="http-get:*:application/octet-stream:*">http://192.168.4.28:3639/c2-probe-delete-me.mp3</res><dc:title>c2-probe-delete-me.mp3</dc:title><upnp:class>object.item</upnp:class></item></DIDL-Lite>"#,
        )
        .unwrap();

        let queue = Queue::from_didl(&objects, 4);

        let mut first = QueueItem::new(1);
        first.title = Some("Always almost there".into());
        first.artist = Some("Tom Stills Quartet".into());
        first.album = Some("Always almost there".into());
        first.album_art_uri = Some("/getaa?s=1&u=x-sonos-spotify".into());
        first.uri = Some(
            "x-sonos-spotify:spotify%3atrack%3a2SHj1Po1J90JMHSqVxaWB0?sid=12&flags=8232&sn=2"
                .into(),
        );
        first.duration_ms = Some(164_000);
        let mut second = QueueItem::new(2);
        second.title = Some("c2-probe-delete-me.mp3".into());
        second.uri = Some("http://192.168.4.28:3639/c2-probe-delete-me.mp3".into());
        assert_eq!(queue, Queue::new(vec![first, second], 4));
        assert_eq!(
            queue
                .iter()
                .next()
                .unwrap()
                .album_art_url("192.168.4.39".parse().unwrap())
                .as_deref(),
            Some("http://192.168.4.39:1400/getaa?s=1&u=x-sonos-spotify")
        );
    }

    #[test]
    fn queue_is_the_coordinators() {
        assert_eq!(Queue::KEY, "queue");
        assert!(crate::state::reads_coordinator::<Queue>());
    }

    /// A list's change event and the store's copy hold the same items, not
    /// a copy each: cloning a list does not copy its items.
    #[test]
    fn list_changes_share_their_items() {
        use crate::decoder::PropertyChange;

        fn shares<T>(list: &[T], change: Option<PropertyChange>, items: fn(&PropertyChange) -> &T) {
            assert!(std::ptr::eq(&list[0], items(&change.unwrap())));
        }

        let alarms = Alarms::new(vec![Alarm::new(1, SpeakerId::new("RINCON_1"))]);
        let favorites = Favorites::new(vec![Favorite::new("FV:2/1", "Jazz 24")]);
        let playlists = Playlists::new(vec![Playlist::new("SQ:0", "Road Trip")]);
        let queue = Queue::new(vec![QueueItem::new(1)], 1);

        shares(&alarms.alarms, alarms.to_change(), |change| match change {
            PropertyChange::Alarms(list) => list.iter().next().unwrap(),
            _ => unreachable!(),
        });
        shares(
            &favorites.favorites,
            favorites.to_change(),
            |change| match change {
                PropertyChange::Favorites(list) => list.iter().next().unwrap(),
                _ => unreachable!(),
            },
        );
        shares(
            &playlists.playlists,
            playlists.to_change(),
            |change| match change {
                PropertyChange::Playlists(list) => list.iter().next().unwrap(),
                _ => unreachable!(),
            },
        );
        shares(&queue.items, queue.to_change(), |change| match change {
            PropertyChange::Queue(list) => list.iter().next().unwrap(),
            _ => unreachable!(),
        });
    }

    #[test]
    fn recurrence_parses_and_prints_every_form() {
        use Weekday::*;
        for (upnp, recurrence) in [
            ("ONCE", Recurrence::Once),
            ("WEEKDAYS", Recurrence::Weekdays),
            ("WEEKENDS", Recurrence::Weekends),
            ("DAILY", Recurrence::Daily),
            ("ON_135", Recurrence::On(vec![Monday, Wednesday, Friday])),
            (
                "ON_0123456",
                Recurrence::On(vec![
                    Sunday, Monday, Tuesday, Wednesday, Thursday, Friday, Saturday,
                ]),
            ),
        ] {
            assert_eq!(Recurrence::from_upnp(upnp), recurrence, "{upnp}");
            assert_eq!(recurrence.to_string(), upnp);
        }
    }

    #[test]
    fn recurrence_sorts_days_and_keeps_what_it_cannot_read() {
        assert_eq!(
            Recurrence::from_upnp("ON_310"),
            Recurrence::On(vec![Weekday::Sunday, Weekday::Monday, Weekday::Wednesday])
        );
        for odd in ["ON_", "ON_7", "ON_1a", "HOURLY"] {
            assert_eq!(
                Recurrence::from_upnp(odd),
                Recurrence::Other(odd.into()),
                "{odd}"
            );
        }
    }
}
