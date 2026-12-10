//! Canonical AVTransport service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use crate::SonosClient;

/// Complete AVTransport service state.
///
/// Canonical type used by both UPnP event streaming and polling.
/// Fields match the UPnP AVTransport event data 1:1.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `AVTransportState::default()` (every field
/// empty) and set the fields you need:
///
/// ```
/// use sonos_api::services::av_transport::state::AVTransportState;
///
/// let mut state = AVTransportState::default();
/// state.transport_state = Some("PLAYING".to_string());
/// ```
///
/// A struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::av_transport::state::AVTransportState;
///
/// let state = AVTransportState {
///     transport_state: Some("PLAYING".to_string()),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct AVTransportState {
    /// Current transport state (PLAYING, PAUSED_PLAYBACK, STOPPED, etc.)
    pub transport_state: Option<String>,

    /// Current transport status (OK, ERROR_OCCURRED, etc.)
    pub transport_status: Option<String>,

    /// Current playback speed
    pub speed: Option<String>,

    /// Current track URI
    pub current_track_uri: Option<String>,

    /// Track duration
    pub track_duration: Option<String>,

    /// Current track metadata (DIDL-Lite XML)
    pub track_metadata: Option<String>,

    /// Relative time position in current track
    pub rel_time: Option<String>,

    /// Absolute time position
    pub abs_time: Option<String>,

    /// Relative track number in queue.
    /// UPnP returns i32 (-1 means "not implemented"); negative values map to None.
    pub rel_count: Option<u32>,

    /// Absolute track number.
    /// UPnP returns i32 (-1 means "not implemented"); negative values map to None.
    pub abs_count: Option<u32>,

    /// Current play mode (NORMAL, REPEAT_ALL, REPEAT_ONE, SHUFFLE, etc.)
    pub play_mode: Option<String>,

    /// Current crossfade mode (`"0"` off, `"1"` on)
    pub crossfade_mode: Option<String>,

    /// URI of the track that plays after the current one (`NextTrackURI`);
    /// `""` when there is none, as on Spotify Connect, a group member or the
    /// last queue track. Every NOTIFY carries it. No action returns it
    /// (`GetMediaInfo`'s `NextURI` is `NextAVTransportURI`, a different
    /// variable), so a poll leaves it `None`.
    pub next_track_uri: Option<String>,

    /// The next track's DIDL-Lite metadata (`NextTrackMetaData`); `""` when
    /// there is no next track. Event-only, like `next_track_uri`.
    pub next_track_metadata: Option<String>,

    /// Queue size/length
    pub queue_length: Option<u32>,

    /// Sleep timer generation (`SleepTimerGeneration`): `0` when no timer is
    /// set, otherwise a counter the device moves each time a timer is set or
    /// changed. It does not move when a timer runs out. The remaining time is
    /// never evented; read it with `GetRemainingSleepTimerDuration`.
    pub sleep_timer_generation: Option<u32>,

    /// Transport actions the current source allows (`CurrentTransportActions`),
    /// the comma list Sonos sends, such as `"Set, Stop, Pause, Play, Next"`.
    /// Evented only when it changes, and owned by the group coordinator: a
    /// member reports `"Stop, Play"`.
    pub current_transport_actions: Option<String>,

    /// Play modes the current source allows (`CurrentValidPlayModes`), the
    /// comma list Sonos sends, such as `"SHUFFLE,REPEAT,REPEATONE,CROSSFADE"`;
    /// `""` when none is (Spotify Connect). Owned by the group coordinator: a
    /// member reports `"CROSSFADE"`. No action returns it, so it comes only
    /// from events and a poll leaves it `None`.
    pub current_valid_play_modes: Option<String>,

    /// Transport URI (`AVTransportURI`, `GetMediaInfo`'s `CurrentURI`): what
    /// the group plays from, such as `x-rincon-queue:` for the queue,
    /// `x-sonos-vli:` for Spotify Connect or AirPlay, and `""` when nothing is
    /// loaded. A group member reports `x-rincon:{coordinator}`. Evented only
    /// when it changes, together with its metadata.
    pub av_transport_uri: Option<String>,

    /// The transport URI's DIDL-Lite metadata (`AVTransportURIMetaData`,
    /// `GetMediaInfo`'s `CurrentURIMetaData`). Its `dc:title` names the
    /// source, such as a radio station or `"Spotify"`; often `""`.
    pub av_transport_uri_metadata: Option<String>,
}

/// Poll a speaker for complete AVTransport state.
///
/// Calls GetTransportInfo (required), GetPositionInfo, GetTransportSettings,
/// GetCrossfadeMode, GetMediaInfo, GetRemainingSleepTimerDuration and
/// GetCurrentTransportActions (optional — fall back to None on failure).
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<AVTransportState> {
    let transport = client.execute_enhanced(ip, super::get_transport_info_operation().build()?)?;

    let position =
        crate::services::poll_optional(client, ip, super::get_position_info_operation().build());
    let settings = crate::services::poll_optional(
        client,
        ip,
        super::get_transport_settings_operation().build(),
    );
    let crossfade =
        crate::services::poll_optional(client, ip, super::get_crossfade_mode_operation().build());
    let media =
        crate::services::poll_optional(client, ip, super::get_media_info_operation().build());
    let sleep_timer = crate::services::poll_optional(
        client,
        ip,
        super::get_remaining_sleep_timer_duration_operation().build(),
    );
    let actions = crate::services::poll_optional(
        client,
        ip,
        super::get_current_transport_actions_operation().build(),
    );

    Ok(AVTransportState {
        transport_state: Some(transport.current_transport_state),
        transport_status: Some(transport.current_transport_status),
        speed: Some(transport.current_speed),
        current_track_uri: position.as_ref().map(|p| p.track_uri.clone()),
        track_duration: position.as_ref().map(|p| p.track_duration.clone()),
        track_metadata: position.as_ref().map(|p| p.track_meta_data.clone()),
        rel_time: position.as_ref().map(|p| p.rel_time.clone()),
        abs_time: position.as_ref().map(|p| p.abs_time.clone()),
        rel_count: position
            .as_ref()
            .and_then(|p| u32::try_from(p.rel_count).ok()),
        abs_count: position
            .as_ref()
            .and_then(|p| u32::try_from(p.abs_count).ok()),
        play_mode: settings.map(|s| s.play_mode),
        crossfade_mode: crossfade.map(|c| c.crossfade_mode),
        av_transport_uri: media.as_ref().map(|m| m.current_uri.clone()),
        av_transport_uri_metadata: media.as_ref().map(|m| m.current_uri_meta_data.clone()),
        next_track_uri: None,
        next_track_metadata: None,
        queue_length: media.map(|m| m.nr_tracks),
        sleep_timer_generation: sleep_timer.map(|t| t.current_sleep_timer_generation),
        current_transport_actions: actions.map(|a| a.actions),
        current_valid_play_modes: None,
    })
}
