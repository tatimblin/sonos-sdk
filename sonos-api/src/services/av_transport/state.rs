//! Canonical AVTransport service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use super::{
    GetCrossfadeModeResponse, GetCurrentTransportActionsResponse, GetMediaInfoResponse,
    GetPositionInfoResponse, GetRemainingSleepTimerDurationResponse, GetTransportInfoResponse,
    GetTransportSettingsResponse,
};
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

    /// Current track URI (`CurrentTrackURI`). A poll reads it from
    /// `GetPositionInfo` as a NOTIFY would give it: see
    /// [`GetPositionInfoResponse::current_track_uri`].
    pub current_track_uri: Option<String>,

    /// Track duration
    pub track_duration: Option<String>,

    /// Current track metadata (DIDL-Lite XML)
    pub track_metadata: Option<String>,

    /// Playhead in the current track (`GetPositionInfo`'s `RelTime`). NOTIFYs
    /// never carry it, so only a poll fills it.
    pub rel_time: Option<String>,

    /// The current track's 1-based number in the transport's media, `0` when
    /// there is none (`CurrentTrack`, `GetPositionInfo`'s `Track`; see
    /// [`GetPositionInfoResponse::current_track_number`]). It is the queue
    /// position while the group plays the queue.
    pub rel_count: Option<u32>,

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

    /// How many tracks the transport's media has (`NumberOfTracks`,
    /// `GetMediaInfo`'s `NrTracks`): the queue length while the group plays
    /// the queue, `1` for Spotify Connect or a group member, `0` when nothing
    /// is loaded.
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

    /// Whether an alarm is playing on this group (`AlarmRunning`, `0`/`1`).
    /// No action returns it (`GetRunningAlarmProperties` gives the alarm's
    /// id, and fails with UPnP error 800 when none is running), so it comes
    /// only from events and a poll leaves it `None`.
    pub alarm_running: Option<bool>,

    /// Whether the running alarm is snoozed (`SnoozeRunning`, `0`/`1`).
    /// Event-only, like `alarm_running`.
    pub snooze_running: Option<bool>,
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

    Ok(from_responses(
        transport,
        position,
        settings,
        crossfade,
        media,
        sleep_timer,
        actions,
    ))
}

/// The state [`poll`]'s responses describe, as a NOTIFY of the same state
/// would give it; only `transport` is required.
///
/// Values no action returns (`next_track_*`, `current_valid_play_modes`,
/// `alarm_running`, `snooze_running`) stay `None`, and `rel_time` is filled
/// only here, since no NOTIFY carries it.
pub fn from_responses(
    transport: GetTransportInfoResponse,
    position: Option<GetPositionInfoResponse>,
    settings: Option<GetTransportSettingsResponse>,
    crossfade: Option<GetCrossfadeModeResponse>,
    media: Option<GetMediaInfoResponse>,
    sleep_timer: Option<GetRemainingSleepTimerDurationResponse>,
    actions: Option<GetCurrentTransportActionsResponse>,
) -> AVTransportState {
    AVTransportState {
        transport_state: Some(transport.current_transport_state),
        transport_status: Some(transport.current_transport_status),
        current_track_uri: position.as_ref().map(|p| p.current_track_uri()),
        track_duration: position.as_ref().map(|p| p.track_duration.clone()),
        track_metadata: position.as_ref().map(|p| p.track_meta_data.clone()),
        rel_time: position.as_ref().map(|p| p.rel_time.clone()),
        // `Track`, as events send `CurrentTrack`. `RelCount` is a different
        // value: 2147483647 on every speaker here.
        rel_count: position
            .as_ref()
            .map(|p| p.current_track_number(media.as_ref().map_or(0, |m| m.nr_tracks))),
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
        alarm_running: None,
        snooze_running: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_poll_reads_the_track_number_and_count() {
        // Bedroom on its queue, as GetPositionInfo and GetMediaInfo answered.
        let transport = GetTransportInfoResponse {
            current_transport_state: "PAUSED_PLAYBACK".to_string(),
            current_transport_status: "OK".to_string(),
            current_speed: "1".to_string(),
        };
        let position = GetPositionInfoResponse {
            track: 3,
            track_duration: "0:03:12".to_string(),
            track_meta_data: String::new(),
            track_uri: "x-sonos-spotify:spotify%3atrack%3a1oEq?sid=12".to_string(),
            rel_time: "0:00:00".to_string(),
            abs_time: "NOT_IMPLEMENTED".to_string(),
            rel_count: 2147483647,
            abs_count: 2147483647,
        };
        let media = GetMediaInfoResponse {
            nr_tracks: 224,
            media_duration: "NOT_IMPLEMENTED".to_string(),
            current_uri: "x-rincon-queue:RINCON_5CAAFDEFEE7E01400#0".to_string(),
            current_uri_meta_data: String::new(),
            next_uri: String::new(),
            next_uri_meta_data: String::new(),
            play_medium: "NETWORK".to_string(),
            record_medium: "NOT_IMPLEMENTED".to_string(),
            write_status: "NOT_IMPLEMENTED".to_string(),
        };

        let state = from_responses(
            transport,
            Some(position),
            None,
            None,
            Some(media),
            None,
            None,
        );
        assert_eq!(state.rel_count, Some(3));
        assert_eq!(state.queue_length, Some(224));
    }
}
