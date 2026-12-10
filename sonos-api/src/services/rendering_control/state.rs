//! Canonical RenderingControl service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::SonosClient;

/// Complete RenderingControl service state.
///
/// Canonical type used by both UPnP event streaming and polling.
/// Fields match the UPnP RenderingControl event data 1:1.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `RenderingControlState::default()` (every field
/// empty) and set the fields you need:
///
/// ```
/// use sonos_api::services::rendering_control::state::RenderingControlState;
///
/// let mut state = RenderingControlState::default();
/// state.master_volume = Some("20".to_string());
/// ```
///
/// A struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::rendering_control::state::RenderingControlState;
///
/// let state = RenderingControlState {
///     master_volume: Some("20".to_string()),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct RenderingControlState {
    /// Current volume level (0-100) for Master channel
    pub master_volume: Option<String>,

    /// Current mute state for Master channel
    pub master_mute: Option<String>,

    /// Left Front channel volume (0-100). Independent of Master: Sonos stores
    /// the app's balance slider here, with 100 on both sides when centred.
    pub lf_volume: Option<String>,

    /// Right Front channel volume (0-100). See `lf_volume`.
    pub rf_volume: Option<String>,

    /// Current mute state for Left Front channel
    pub lf_mute: Option<String>,

    /// Current mute state for Right Front channel
    pub rf_mute: Option<String>,

    /// Current bass level
    pub bass: Option<String>,

    /// Current treble level
    pub treble: Option<String>,

    /// Current loudness setting
    pub loudness: Option<String>,

    /// Whether the line-out is fixed (`"1"`) or variable (`"0"`). While fixed,
    /// the speaker ignores volume changes and leaves volume to the amplifier it
    /// feeds. Only line-out devices (Connect, Port) can turn it on.
    pub output_fixed: Option<String>,

    /// Whether the speaker applies its Trueplay tuning (`"1"`) or not
    /// (`"0"`). `SonarEnabled` in events, `RoomCalibrationEnabled` in
    /// GetRoomCalibrationStatus.
    pub sonar_enabled: Option<String>,

    /// Whether the speaker holds a Trueplay calibration (`"1"`) or not
    /// (`"0"`). `SonarCalibrationAvailable` in events,
    /// `RoomCalibrationAvailable` in GetRoomCalibrationStatus.
    pub sonar_calibration_available: Option<String>,

    /// Additional channel configurations (can be extended)
    pub other_channels: HashMap<String, String>,

    /// Home theater settings. Only events carry these; `poll()` leaves them
    /// `None` rather than issue a `GetEQ` per setting on every poll.
    #[serde(default)]
    pub home_theater: HomeTheaterState,
}

/// Home theater settings from a RenderingControl event, as raw values.
///
/// See `EqType` for what each one means and its range. A field is `None` when
/// the event didn't carry it, which is the usual case: Sonos sends only what
/// changed, and only soundbars and speakers with a bonded sub send these.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `HomeTheaterState::default()` (every field
/// empty) and set the fields you need:
///
/// ```
/// use sonos_api::services::rendering_control::state::HomeTheaterState;
///
/// let mut state = HomeTheaterState::default();
/// state.night_mode = Some("1".to_string());
/// ```
///
/// A struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::rendering_control::state::HomeTheaterState;
///
/// let state = HomeTheaterState {
///     night_mode: Some("1".to_string()),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct HomeTheaterState {
    pub sub_enabled: Option<String>,
    pub sub_gain: Option<String>,
    pub surround_enabled: Option<String>,
    pub surround_level: Option<String>,
    pub music_surround_level: Option<String>,
    pub surround_mode: Option<String>,
    pub night_mode: Option<String>,
    pub dialog_level: Option<String>,
    pub speech_enhance_enabled: Option<String>,
    pub audio_delay: Option<String>,
    pub height_channel_level: Option<String>,
}

/// Poll a speaker for complete RenderingControl state.
///
/// Calls GetVolume for Master (required), then GetMute, GetBass, GetTreble,
/// GetLoudness, GetOutputFixed, GetRoomCalibrationStatus and GetVolume for LF
/// and RF (optional — fall back to None on failure).
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<RenderingControlState> {
    let volume = client.execute_enhanced(
        ip,
        super::get_volume_operation("Master".to_string()).build()?,
    )?;

    let mute = crate::services::poll_optional(
        client,
        ip,
        super::get_mute_operation("Master".to_string()).build(),
    );
    let bass = crate::services::poll_optional(client, ip, super::get_bass_operation().build());
    let treble = crate::services::poll_optional(client, ip, super::get_treble_operation().build());
    let loudness = crate::services::poll_optional(
        client,
        ip,
        super::get_loudness_operation("Master".to_string()).build(),
    );
    let output_fixed =
        crate::services::poll_optional(client, ip, super::get_output_fixed_operation().build());
    let calibration = crate::services::poll_optional(
        client,
        ip,
        super::get_room_calibration_status_operation().build(),
    );
    let channel_volume = |channel: &str| {
        crate::services::poll_optional(
            client,
            ip,
            super::get_volume_operation(channel.to_string()).build(),
        )
        .map(|v| v.current_volume.to_string())
    };

    Ok(RenderingControlState {
        master_volume: Some(volume.current_volume.to_string()),
        master_mute: mute.map(|m| if m.current_mute { "1" } else { "0" }.to_string()),
        bass: bass.map(|b| b.current_bass.to_string()),
        treble: treble.map(|t| t.current_treble.to_string()),
        loudness: loudness.map(|l| if l.current_loudness { "1" } else { "0" }.to_string()),
        output_fixed: output_fixed.map(|f| if f.current_fixed { "1" } else { "0" }.to_string()),
        sonar_enabled: calibration
            .as_ref()
            .map(|c| if c.room_calibration_enabled { "1" } else { "0" }.to_string()),
        sonar_calibration_available: calibration.map(|c| {
            if c.room_calibration_available {
                "1"
            } else {
                "0"
            }
            .to_string()
        }),
        lf_volume: channel_volume("LF"),
        rf_volume: channel_volume("RF"),
        lf_mute: None,
        rf_mute: None,
        other_channels: HashMap::new(),
        home_theater: HomeTheaterState::default(),
    })
}
