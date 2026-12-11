//! Speaker handle with property accessors
//!
//! Provides a DOM-like interface for accessing speaker properties.
//!
//! ## Write Operations and State Cache
//!
//! Write methods (e.g., `play()`, `set_volume()`) update the state cache
//! optimistically after the SOAP call succeeds. This means `speaker.volume.get()`
//! reflects the written value immediately. However, if the speaker rejects the
//! command silently, the cache may be stale until the next UPnP event corrects it.
//! Use `speaker.volume.watch()` for authoritative real-time state.

use std::net::IpAddr;
use std::sync::Arc;

use sonos_api::{Service, SonosClient};
use sonos_state::{
    Balance, Bass, CrossfadeMode, Loudness, Mute, PlaybackState, SatelliteRole, SleepTimer,
    SpeakerId, StateManager, Treble, Volume,
};

use crate::Group;

use sonos_api::operation::{ComposableOperation, UPnPOperation, ValidationError};
use sonos_api::services::{
    av_transport::{
        self, AddURIToQueueResponse, BecomeCoordinatorOfStandaloneGroupResponse,
        CreateSavedQueueResponse, GetDeviceCapabilitiesResponse, GetRunningAlarmPropertiesResponse,
        RemoveTrackRangeFromQueueResponse, SaveQueueResponse,
    },
    rendering_control::{self, SetRelativeVolumeResponse},
};

use crate::SdkError;

/// Seek target for the `seek()` method
///
/// Combines the seek unit and target value into a single type-safe enum,
/// preventing mismatched unit/target combinations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeekTarget {
    /// Seek to a track number (1-based)
    Track(u32),
    /// Seek to an absolute time position (e.g., `"0:02:30"`)
    Time(String),
    /// Seek by a time delta (e.g., `"+0:00:30"` or `"-0:00:10"`)
    Delta(String),
}

impl SeekTarget {
    /// Returns the UPnP seek unit string
    fn unit(&self) -> &str {
        match self {
            SeekTarget::Track(_) => "TRACK_NR",
            SeekTarget::Time(_) => "REL_TIME",
            SeekTarget::Delta(_) => "TIME_DELTA",
        }
    }

    /// Returns the UPnP seek target string
    fn target(&self) -> String {
        match self {
            SeekTarget::Track(n) => n.to_string(),
            SeekTarget::Time(t) => t.clone(),
            SeekTarget::Delta(d) => d.clone(),
        }
    }
}

/// Play mode for the `set_play_mode()` method, and the value of
/// [`Speaker::play_mode`]
///
/// Defined in `sonos-state` so it can be a watchable property; re-exported
/// here so `sonos_sdk::PlayMode` is unchanged.
pub use sonos_state::PlayMode;

use crate::property::{
    AlarmRunningHandle, AudioDelayHandle, BalanceHandle, BassHandle, BatteryHandle,
    BondedSetHandle, ButtonLockHandle, CrossfadeModeHandle, CurrentTrackHandle, DiagnosticsHandle,
    GroupMembershipHandle, HeightChannelLevelHandle, IrRepeaterHandle, LedFeedbackHandle,
    LineInConnectedHandle, LineInLevelHandle, LoudnessHandle, MediaSourceHandle, MicEnabledHandle,
    MusicSurroundLevelHandle, MuteHandle, NextTrackHandle, NightModeHandle, OpticalConnectedHandle,
    OutputFixedHandle, PlayModeHandle, PlaybackStateHandle, PositionHandle, PropertyHandle,
    QueueHandle, QueuePositionHandle, RoomNameHandle, SleepTimerHandle, SnoozeRunningHandle,
    SoftwareVersionHandle, SpeakerContext, SpeechEnhanceEnabledHandle, SpeechEnhancementHandle,
    StatusLightHandle, SubEnabledHandle, SubLevelHandle, SurroundEnabledHandle,
    SurroundLevelHandle, SurroundModeHandle, TransportActionsHandle, TransportStatusHandle,
    TrebleHandle, TrueplayAvailableHandle, TrueplayHandle, ValidPlayModesHandle, VolumeHandle,
};

/// Speaker handle with property access
///
/// Provides direct access to speaker properties through property handles.
/// Each property handle provides `get()`, `fetch()`, and `watch()` methods; dropping
/// the handle `watch()` returns ends the watch.
///
/// # Example
///
/// ```rust,ignore
/// // Get cached volume
/// let volume = speaker.volume.get();
///
/// // Fetch fresh volume from device
/// let fresh_volume = speaker.volume.fetch()?;
///
/// // Watch for volume changes — hold the handle to keep the subscription alive
/// let _vol = speaker.volume.watch()?;
/// ```
/// A surround or sub bonded to a speaker, from [`Speaker::satellites()`].
///
/// Satellites play as part of their main speaker and take no commands of their
/// own, which is why they are not in [`crate::SonosSystem::speakers()`]. Their
/// levels (surround level, sub level) are settings on the main speaker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Satellite {
    /// The satellite's own speaker ID.
    pub id: SpeakerId,
    /// The channel it plays, such as the left surround.
    pub role: SatelliteRole,
    /// Model name, such as "Sonos One". `None` when discovery didn't find the
    /// device itself, only its entry in the topology.
    pub model_name: Option<String>,
    /// Current IP address, `None` for the same reason as `model_name`.
    pub ip: Option<IpAddr>,
}

/// The one speaker whose room name, as the store last saw it, is `name`
/// (ignoring ASCII case). `None` when no speaker or several match.
///
/// Lookups try this before the discovery name, so they follow a rename: the
/// startup topology read seeds the store, and topology events and fetches
/// keep it current.
pub(crate) fn find_by_room_name<'a>(
    speakers: impl IntoIterator<Item = &'a Speaker>,
    name: &str,
) -> Option<&'a Speaker> {
    let mut named = speakers.into_iter().filter(|speaker| {
        speaker
            .room_name
            .get()
            .is_some_and(|room| room.as_str().eq_ignore_ascii_case(name))
    });
    match (named.next(), named.next()) {
        (Some(speaker), None) => Some(speaker),
        _ => None,
    }
}

#[derive(Clone)]
pub struct Speaker {
    /// Unique speaker identifier
    pub id: SpeakerId,
    /// Name the speaker had when it was discovered, and its key in
    /// [`crate::SonosSystem::speaker`]. It never changes; [`Self::room_name`]
    /// follows a rename.
    pub name: String,
    /// IP address of the speaker
    pub ip: IpAddr,
    /// Model name of the speaker (e.g., "Sonos One", "Sonos Beam")
    pub model_name: String,

    // ========================================================================
    // RenderingControl properties
    // ========================================================================
    /// Volume property (0-100)
    pub volume: VolumeHandle,
    /// Mute state (true = muted)
    pub mute: MuteHandle,
    /// Bass EQ setting (-10 to +10)
    pub bass: BassHandle,
    /// Treble EQ setting (-10 to +10)
    pub treble: TrebleHandle,
    /// Loudness compensation setting
    pub loudness: LoudnessHandle,
    /// Left/right balance, the LF and RF channel volumes (Master untouched)
    pub balance: BalanceHandle,
    /// Whether the line-out is fixed: the speaker then ignores volume changes
    /// and leaves volume to the amplifier it feeds. Read-only. While watched,
    /// a known `true` makes the volume setters refuse instead of sending
    pub output_fixed: OutputFixedHandle,
    /// Whether the speaker applies its Trueplay (room calibration) tuning. A
    /// speaker with no calibration (`trueplay_available` false) has none to apply
    pub trueplay: TrueplayHandle,
    /// Whether the speaker holds a Trueplay calibration. Read-only: a
    /// calibration is made in the Sonos app
    pub trueplay_available: TrueplayAvailableHandle,

    // ========================================================================
    // Home theater settings (RenderingControl GetEQ/SetEQ)
    // ========================================================================
    //
    // Settings on a soundbar or a speaker with a bonded sub. A soundbar reports
    // all of them, sub settings included, even with no sub bonded: check
    // `satellites()` before offering one.
    /// Whether the bonded sub plays
    pub sub_enabled: SubEnabledHandle,
    /// Sub level (-15 to +15)
    pub sub_level: SubLevelHandle,
    /// Whether the bonded surrounds play
    pub surround_enabled: SurroundEnabledHandle,
    /// Surround level while playing TV (-15 to +15)
    pub surround_level: SurroundLevelHandle,
    /// Surround level while playing music (-15 to +15)
    pub music_surround_level: MusicSurroundLevelHandle,
    /// How the surrounds play music (ambient or full)
    pub surround_mode: SurroundModeHandle,
    /// Night mode (quieter loud passages, louder quiet ones)
    pub night_mode: NightModeHandle,
    /// Speech enhancement level (clearer dialogue): 0 off, 1 on, up to 4 on
    /// newer soundbars
    pub speech_enhancement: SpeechEnhancementHandle,
    /// The separate speech enhancement switch newer soundbars report beside
    /// the level (read-only; always off on older soundbars)
    pub speech_enhance_enabled: SpeechEnhanceEnabledHandle,
    /// Audio delay for lip sync (0 to 5)
    pub audio_delay: AudioDelayHandle,
    /// Height (Atmos) channel level (-10 to +10)
    pub height_channel_level: HeightChannelLevelHandle,

    // ========================================================================
    // AVTransport properties
    // ========================================================================
    /// Playback state (Playing/Paused/Stopped/Transitioning)
    pub playback_state: PlaybackStateHandle,
    /// Current playback position and duration
    pub position: PositionHandle,
    /// Current track information (title, artist, album, etc.)
    pub current_track: CurrentTrackHandle,
    /// Play mode (repeat / shuffle)
    pub play_mode: PlayModeHandle,
    /// Crossfade between tracks (true = enabled)
    pub crossfade_mode: CrossfadeModeHandle,
    /// Sleep timer state, owned by the group coordinator. A watch follows every
    /// set, change and cancel; a timer that runs out sends no event, so
    /// `remaining_ms` is a snapshot from the last fetch and does not count down
    pub sleep_timer: SleepTimerHandle,
    /// Which transport actions the current source allows (play, pause, next,
    /// previous, seek...), for enabling transport buttons. Owned by the group
    /// coordinator; a member reads the coordinator's copy
    pub transport_actions: TransportActionsHandle,
    /// Whether the transport is OK or the last playback attempt failed
    /// (`ERROR_OCCURRED`). Owned by the group coordinator; a member reads
    /// the coordinator's copy
    pub transport_status: TransportStatusHandle,
    /// Whether an alarm is playing on the group (`AlarmRunning`). Owned by
    /// the group coordinator. No action returns it, so it has no `fetch()`:
    /// `watch()` it and the subscription's first NOTIFY fills it. For the
    /// running alarm's id use [`Speaker::get_running_alarm_properties`]
    pub alarm_running: AlarmRunningHandle,
    /// Whether the running alarm is snoozed (`SnoozeRunning`). Owned by the
    /// group coordinator; event-only like `alarm_running`
    pub snooze_running: SnoozeRunningHandle,
    /// Which play modes the current source allows (shuffle, repeat, repeat
    /// one, crossfade). Owned by the group coordinator. No action returns it,
    /// so it has no `fetch()`: `watch()` it and the subscription's first
    /// NOTIFY fills it. While watched and delivered by NOTIFY it also makes
    /// [`set_play_mode`](Self::set_play_mode) refuse a mode the source
    /// does not allow
    pub valid_play_modes: ValidPlayModesHandle,
    /// What the group plays from: the transport URI, classified by
    /// [`MediaSource::source`](crate::MediaSource::source) (queue, TV, line-in,
    /// Spotify Connect or AirPlay, radio...), and the source's name, such as a
    /// radio station. Owned by the group coordinator; a member reads the
    /// coordinator's copy
    pub media_source: MediaSourceHandle,
    /// The track that plays after the current one ("up next"): title,
    /// artist, album, art and URI, or [`is_empty`](crate::NextTrack::is_empty)
    /// when the source has none (Spotify Connect, the last queue track). Owned
    /// by the group coordinator. No action returns it, so it has no `fetch()`:
    /// `watch()` it and the subscription's first NOTIFY fills it
    pub next_track: NextTrackHandle,
    /// Where playback is in the queue: the current track's number and the
    /// track count ("track 3 of 224"). They count the queue only while the
    /// group plays it (see [`media_source`](Self::media_source)); Spotify
    /// Connect reports 1 of 1 and nothing loaded 0 of 0. Owned by the group
    /// coordinator; a member reads the coordinator's copy
    pub queue_position: QueuePositionHandle,
    /// The group's queue: every track, in play order. Owned by the group
    /// coordinator; a member reads the coordinator's copy. Events never carry
    /// the tracks, so `fetch()` reads them (`Browse` of `Q:0`), and a watch
    /// reads them when it starts and again after every add, remove or move
    pub queue: QueueHandle,

    // ========================================================================
    // ZoneGroupTopology properties
    // ========================================================================
    /// Group membership information (group_id, is_coordinator)
    pub group_membership: GroupMembershipHandle,
    /// Battery level, charging state and temperature. Only a battery speaker
    /// (Roam, Move) ever has a value; on any other speaker `get()` stays
    /// `None` and `fetch()` returns `Ok(None)`.
    pub battery: BatteryHandle,
    /// Room name as the Sonos app shows it now. Unlike [`Self::name`], a
    /// watch follows a rename.
    pub room_name: RoomNameHandle,
    /// Firmware version the speaker runs (e.g. `"92.0-71170"`), the internal
    /// build number rather than the version the Sonos app shows. A watch
    /// follows a firmware update.
    pub software_version: SoftwareVersionHandle,
    /// The stereo pair or home theater this speaker belongs to, with each
    /// member's channels; [`BondKind::Standalone`](crate::BondKind) when it
    /// is not bonded. A watch follows bonding and unbonding in the Sonos app.
    /// Read-only: the SDK does not bond or unbond speakers.
    pub bonded_set: BondedSetHandle,

    // ========================================================================
    // DeviceProperties
    // ========================================================================
    /// Whether the status light is on. Not evented: a watch fetches it again
    /// after every DeviceProperties event, which a change always sends.
    pub status_light: StatusLightHandle,
    /// Whether the physical buttons are locked. Not evented: a watch fetches
    /// it again after every DeviceProperties event, which a change always sends.
    pub button_lock: ButtonLockHandle,
    /// Whether the microphone is on. Read-only: most models switch it with a
    /// physical button. No action returns it, so it has no `fetch()`:
    /// `watch()` it and the subscription's first NOTIFY fills it. A speaker
    /// without a microphone never sends it, so `get()` stays `None` there
    pub mic_enabled: MicEnabledHandle,

    // ========================================================================
    // HTControl (home-theater speakers only)
    // ========================================================================
    //
    // `None` on a speaker that is not a soundbar or an Amp: those refuse the
    // HTControl subscription and its actions, so there is nothing to watch.
    /// Whether an optical (TOSLINK) cable is plugged into the optical input.
    /// Read-only. No action returns it, so it has no `fetch()`: `watch()` it
    /// and the subscription's first NOTIFY fills it. A TV on an HDMI input
    /// leaves it `false`
    pub optical_connected: Option<OpticalConnectedHandle>,
    /// IR repeater mode (on, off or disabled)
    pub ir_repeater: Option<IrRepeaterHandle>,
    /// Whether the status light flashes to acknowledge a remote command. Not
    /// evented: a change sends no NOTIFY, so `watch()` fetches it once when
    /// the watch starts and then sees only the SDK's own `set()`. Call
    /// `fetch()` to read a change made by another app
    pub led_feedback: Option<LedFeedbackHandle>,

    // ========================================================================
    // AudioIn (speakers with a line-in jack only)
    // ========================================================================
    //
    // `None` on a speaker without a line-in jack: those refuse the AudioIn
    // subscription and its actions, so there is nothing to watch.
    /// Whether a cable is plugged into the analog line-in jack. Read-only. No
    /// action returns it, so it has no `fetch()`: `watch()` it and the
    /// subscription's first NOTIFY fills it
    pub line_in_connected: Option<LineInConnectedHandle>,
    /// The line-in input level, left and right. `set()` takes 1 to 10 per
    /// channel and refuses anything else before sending
    pub line_in_level: Option<LineInLevelHandle>,

    // Internal context shared with property handles
    context: Arc<SpeakerContext>,
}

impl Speaker {
    /// Create a new Speaker handle
    ///
    /// Applications get speakers from [`crate::SonosSystem`] rather than
    /// building them; this exists for the system and group lookups.
    pub fn new(
        id: SpeakerId,
        name: String,
        ip: IpAddr,
        model_name: String,
        state_manager: Arc<StateManager>,
        api_client: SonosClient,
    ) -> Self {
        let context = SpeakerContext::new(id.clone(), ip, state_manager, api_client);
        let ht_control = serves_ht_control(&model_name);
        let audio_in = serves_audio_in(&model_name);

        Self {
            id,
            name,
            ip,
            model_name,
            // RenderingControl properties
            volume: PropertyHandle::new(Arc::clone(&context)),
            mute: PropertyHandle::new(Arc::clone(&context)),
            bass: PropertyHandle::new(Arc::clone(&context)),
            treble: PropertyHandle::new(Arc::clone(&context)),
            loudness: PropertyHandle::new(Arc::clone(&context)),
            balance: PropertyHandle::new(Arc::clone(&context)),
            output_fixed: PropertyHandle::new(Arc::clone(&context)),
            trueplay: PropertyHandle::new(Arc::clone(&context)),
            trueplay_available: PropertyHandle::new(Arc::clone(&context)),
            // Home theater settings
            sub_enabled: PropertyHandle::new(Arc::clone(&context)),
            sub_level: PropertyHandle::new(Arc::clone(&context)),
            surround_enabled: PropertyHandle::new(Arc::clone(&context)),
            surround_level: PropertyHandle::new(Arc::clone(&context)),
            music_surround_level: PropertyHandle::new(Arc::clone(&context)),
            surround_mode: PropertyHandle::new(Arc::clone(&context)),
            night_mode: PropertyHandle::new(Arc::clone(&context)),
            speech_enhancement: PropertyHandle::new(Arc::clone(&context)),
            speech_enhance_enabled: PropertyHandle::new(Arc::clone(&context)),
            audio_delay: PropertyHandle::new(Arc::clone(&context)),
            height_channel_level: PropertyHandle::new(Arc::clone(&context)),
            // AVTransport properties
            playback_state: PropertyHandle::new(Arc::clone(&context)),
            position: PropertyHandle::new(Arc::clone(&context)),
            current_track: PropertyHandle::new(Arc::clone(&context)),
            play_mode: PropertyHandle::new(Arc::clone(&context)),
            crossfade_mode: PropertyHandle::new(Arc::clone(&context)),
            sleep_timer: PropertyHandle::new(Arc::clone(&context)),
            transport_actions: PropertyHandle::new(Arc::clone(&context)),
            transport_status: PropertyHandle::new(Arc::clone(&context)),
            alarm_running: PropertyHandle::new(Arc::clone(&context)),
            snooze_running: PropertyHandle::new(Arc::clone(&context)),
            valid_play_modes: PropertyHandle::new(Arc::clone(&context)),
            media_source: PropertyHandle::new(Arc::clone(&context)),
            next_track: PropertyHandle::new(Arc::clone(&context)),
            queue_position: PropertyHandle::new(Arc::clone(&context)),
            queue: PropertyHandle::new(Arc::clone(&context)),
            // ZoneGroupTopology properties
            group_membership: PropertyHandle::new(Arc::clone(&context)),
            battery: PropertyHandle::new(Arc::clone(&context)),
            room_name: PropertyHandle::new(Arc::clone(&context)),
            software_version: PropertyHandle::new(Arc::clone(&context)),
            bonded_set: PropertyHandle::new(Arc::clone(&context)),
            // DeviceProperties properties
            status_light: PropertyHandle::new(Arc::clone(&context)),
            button_lock: PropertyHandle::new(Arc::clone(&context)),
            mic_enabled: PropertyHandle::new(Arc::clone(&context)),
            // HTControl properties
            optical_connected: ht_control.then(|| PropertyHandle::new(Arc::clone(&context))),
            ir_repeater: ht_control.then(|| PropertyHandle::new(Arc::clone(&context))),
            led_feedback: ht_control.then(|| PropertyHandle::new(Arc::clone(&context))),
            // AudioIn properties
            line_in_connected: audio_in.then(|| PropertyHandle::new(Arc::clone(&context))),
            line_in_level: audio_in.then(|| PropertyHandle::new(Arc::clone(&context))),
            // Internal
            context,
        }
    }

    // ========================================================================
    // Navigation
    // ========================================================================

    /// Get the group this speaker belongs to (sync, no network call)
    ///
    /// Reads from the state store's topology data. Returns `None` if
    /// topology has not been loaded yet.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let kitchen = sonos.speaker("Kitchen").unwrap();
    /// if let Some(group) = kitchen.group() {
    ///     println!("Kitchen is in group {}", group.id);
    /// }
    /// ```
    pub fn group(&self) -> Option<Group> {
        let info = self
            .context
            .state_manager
            .get_group_for_speaker(&self.context.speaker_id)?;
        Group::from_info(
            info,
            Arc::clone(&self.context.state_manager),
            self.context.api_client.clone(),
        )
    }

    /// The surrounds and subs bonded to this speaker, in display order: left
    /// surround, right surround, then sub (sync, no network call).
    ///
    /// Reads the latest topology, so it reflects satellites added or removed in
    /// the Sonos app. Empty for a speaker with no satellites, and before
    /// topology has loaded.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let basement = sonos.speaker("Basement").unwrap();
    /// for sat in basement.satellites() {
    ///     println!("{} • {}", sat.role.label(), sat.model_name.unwrap_or_default());
    /// }
    /// ```
    pub fn satellites(&self) -> Vec<Satellite> {
        let state_manager = &self.context.state_manager;
        state_manager
            .satellites(&self.context.speaker_id)
            .into_iter()
            .map(|member| {
                let info = state_manager.speaker_info(&member.id);
                Satellite {
                    id: member.id,
                    role: member.role,
                    model_name: info.as_ref().map(|i| i.model_name.clone()),
                    ip: info.map(|i| i.ip_address),
                }
            })
            .collect()
    }

    // ========================================================================
    // Diagnostics
    // ========================================================================

    /// Report every variable this speaker's NOTIFYs carry, typed or not, for
    /// as long as the handle lives.
    ///
    /// Each arrives in `system.iter()` as a [`PropertyChange::Diagnostic`]
    /// holding a [`RawVariable`] (`AVTransport.CurrentPlayMode REPEAT_ALL`), and
    /// only when its value differs from the last one seen. The first NOTIFY
    /// after the call reports every variable it carries.
    ///
    /// It opens no subscription of its own: it reports the NOTIFYs of the
    /// services some `watch()` already holds on this speaker. A group member's
    /// AVTransport and GroupRenderingControl watches subscribe on the
    /// coordinator, so those NOTIFYs are reported on the coordinator. Polls
    /// report nothing. Values are passed whole, `ZoneGroupState` XML and track
    /// metadata included.
    ///
    /// Off by default: until a handle exists, no NOTIFY body is parsed for it.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let _volume = speaker.volume.watch()?;
    /// let _diagnostics = speaker.watch_diagnostics();
    /// for event in sonos.iter() {
    ///     if let PropertyChange::Diagnostic(raw) = &event.change {
    ///         println!("{} {raw}", event.speaker_id);
    ///     }
    /// }
    /// ```
    ///
    /// [`PropertyChange::Diagnostic`]: crate::PropertyChange::Diagnostic
    /// [`RawVariable`]: crate::RawVariable
    pub fn watch_diagnostics(&self) -> DiagnosticsHandle {
        DiagnosticsHandle::new(&self.context)
    }

    // ========================================================================
    // Private helpers
    // ========================================================================

    /// Execute a UPnP operation against this speaker
    fn exec<Op: UPnPOperation>(
        &self,
        operation: Result<ComposableOperation<Op>, ValidationError>,
    ) -> Result<Op::Response, SdkError> {
        let op = operation?;
        self.context
            .api_client
            .execute_enhanced(&self.context.speaker_ip.to_string(), op)
            .map_err(SdkError::ApiError)
    }

    // ========================================================================
    // AVTransport — Basic playback
    // ========================================================================

    /// Start or resume playback
    ///
    /// Updates the state cache to `PlaybackState::Playing` on success.
    pub fn play(&self) -> Result<(), SdkError> {
        self.exec(av_transport::play("1".to_string()).build())?;
        self.context
            .state_manager
            .set_property(&self.context.speaker_id, PlaybackState::Playing);
        Ok(())
    }

    /// Pause playback
    ///
    /// Updates the state cache to `PlaybackState::Paused` on success.
    pub fn pause(&self) -> Result<(), SdkError> {
        self.exec(av_transport::pause().build())?;
        self.context
            .state_manager
            .set_property(&self.context.speaker_id, PlaybackState::Paused);
        Ok(())
    }

    /// Stop playback
    ///
    /// Updates the state cache to `PlaybackState::Stopped` on success.
    pub fn stop(&self) -> Result<(), SdkError> {
        self.exec(av_transport::stop().build())?;
        self.context
            .state_manager
            .set_property(&self.context.speaker_id, PlaybackState::Stopped);
        Ok(())
    }

    /// Skip to next track
    pub fn next(&self) -> Result<(), SdkError> {
        self.exec(av_transport::next().build())?;
        Ok(())
    }

    /// Skip to previous track
    pub fn previous(&self) -> Result<(), SdkError> {
        self.exec(av_transport::previous().build())?;
        Ok(())
    }

    // ========================================================================
    // AVTransport — Seek
    // ========================================================================

    /// Seek to a position
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// speaker.seek(SeekTarget::Time("0:02:30".into()))?;  // Seek to 2:30
    /// speaker.seek(SeekTarget::Track(3))?;                 // Seek to track 3
    /// speaker.seek(SeekTarget::Delta("+0:00:30".into()))?; // Skip forward 30s
    /// ```
    pub fn seek(&self, target: SeekTarget) -> Result<(), SdkError> {
        self.exec(av_transport::seek(target.unit().to_string(), target.target()).build())?;
        Ok(())
    }

    // ========================================================================
    // AVTransport — URI setting
    // ========================================================================

    /// Set the current transport URI
    pub fn set_av_transport_uri(&self, uri: &str, metadata: &str) -> Result<(), SdkError> {
        self.exec(
            av_transport::set_av_transport_uri(uri.to_string(), metadata.to_string()).build(),
        )?;
        Ok(())
    }

    /// Set the next transport URI (for gapless playback)
    pub fn set_next_av_transport_uri(&self, uri: &str, metadata: &str) -> Result<(), SdkError> {
        self.exec(
            av_transport::set_next_av_transport_uri(uri.to_string(), metadata.to_string()).build(),
        )?;
        Ok(())
    }

    // ========================================================================
    // AVTransport — Play mode / crossfade
    // ========================================================================

    /// Set play mode
    ///
    /// Updates the state cache to the new `PlayMode` on success.
    ///
    /// Some sources take no play mode: on Spotify Connect the speaker answers
    /// `SetPlayMode` with success and changes nothing. While
    /// [`valid_play_modes`](Self::valid_play_modes) is watched and has a value
    /// from the coordinator's live NOTIFYs, a mode it does not allow fails with
    /// [`SdkError::InvalidOperation`] and nothing is sent. Otherwise (unwatched,
    /// not yet known, or the subscription is polling) the mode is sent as is.
    /// [`PlayMode::Normal`] is always allowed.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let _modes = speaker.valid_play_modes.watch()?; // opt in to the check
    /// speaker.set_play_mode(PlayMode::Shuffle)?;
    /// speaker.set_play_mode(PlayMode::RepeatAll)?;
    /// ```
    pub fn set_play_mode(&self, mode: PlayMode) -> Result<(), SdkError> {
        self.check_play_mode(mode)?;
        self.exec(av_transport::set_play_mode(mode.to_string()).build())?;
        self.context
            .state_manager
            .set_property(&self.context.speaker_id, mode);
        Ok(())
    }

    /// Refuse `mode` when the source is known not to allow it: the watched
    /// [`valid_play_modes`](Self::valid_play_modes) value leaves it out.
    ///
    /// The value is trusted only while it is watched and the coordinator's
    /// AVTransport subscription is delivering NOTIFYs: its first NOTIFY carries
    /// `CurrentValidPlayModes`, and later ones carry every change. A poll does
    /// not carry it, and a value from an earlier subscription, or from another
    /// coordinator's, may be stale, so in those cases the mode is sent as is.
    fn check_play_mode(&self, mode: PlayMode) -> Result<(), SdkError> {
        if !self.valid_play_modes.is_watched() || !self.coordinator_avt_is_notified() {
            return Ok(());
        }
        match self.valid_play_modes.get() {
            Some(valid) if !valid.allows(mode) => Err(SdkError::InvalidOperation(format!(
                "play mode {mode} is not available for the current source \
                 (valid play modes: \"{valid}\")"
            ))),
            _ => Ok(()),
        }
    }

    /// Whether the AVTransport subscription on this speaker's coordinator is
    /// live and its latest update came by NOTIFY.
    fn coordinator_avt_is_notified(&self) -> bool {
        let state_manager = &self.context.state_manager;
        let ip = state_manager
            .get_speaker_ip(&self.id)
            .unwrap_or(self.context.speaker_ip);
        let (_, coordinator_ip) =
            state_manager.resolve_subscription_target(&self.id, ip, Service::AVTransport);
        state_manager.is_notified(coordinator_ip, Service::AVTransport)
    }

    /// Set crossfade mode
    ///
    /// Updates the state cache to the new `CrossfadeMode` on success. A source
    /// that takes no crossfade (see
    /// [`ValidPlayModes::can_crossfade`](crate::ValidPlayModes::can_crossfade)) answers with UPnP error 712.
    pub fn set_crossfade_mode(&self, enabled: bool) -> Result<(), SdkError> {
        self.exec(av_transport::set_crossfade_mode(enabled).build())?;
        self.context
            .state_manager
            .set_property(&self.context.speaker_id, CrossfadeMode(enabled));
        Ok(())
    }

    // ========================================================================
    // AVTransport — Sleep timer
    // ========================================================================

    /// Configure sleep timer (e.g., `"01:00:00"` for 1 hour, `""` to cancel)
    ///
    /// Updates the state cache to the new `SleepTimer` on success.
    pub fn configure_sleep_timer(&self, duration: &str) -> Result<(), SdkError> {
        self.exec(av_transport::configure_sleep_timer(duration.to_string()).build())?;
        self.context.state_manager.set_property(
            &self.context.speaker_id,
            SleepTimer::from_duration_str(duration),
        );
        Ok(())
    }

    /// Cancel an active sleep timer
    pub fn cancel_sleep_timer(&self) -> Result<(), SdkError> {
        self.configure_sleep_timer("")
    }

    // ========================================================================
    // AVTransport — Queue operations
    // ========================================================================

    /// Add a URI to the queue
    pub fn add_uri_to_queue(
        &self,
        uri: &str,
        metadata: &str,
        position: u32,
        enqueue_as_next: bool,
    ) -> Result<AddURIToQueueResponse, SdkError> {
        self.exec(
            av_transport::add_uri_to_queue(
                uri.to_string(),
                metadata.to_string(),
                position,
                enqueue_as_next,
            )
            .build(),
        )
    }

    /// Remove a track from the queue
    pub fn remove_track_from_queue(&self, object_id: &str, update_id: u32) -> Result<(), SdkError> {
        self.exec(av_transport::remove_track_from_queue(object_id.to_string(), update_id).build())?;
        Ok(())
    }

    /// Remove all tracks from the queue
    pub fn remove_all_tracks_from_queue(&self) -> Result<(), SdkError> {
        self.exec(av_transport::remove_all_tracks_from_queue().build())?;
        Ok(())
    }

    /// Save the current queue as a Sonos playlist
    pub fn save_queue(&self, title: &str, object_id: &str) -> Result<SaveQueueResponse, SdkError> {
        self.exec(av_transport::save_queue(title.to_string(), object_id.to_string()).build())
    }

    /// Create a new saved queue (playlist) with a URI
    pub fn create_saved_queue(
        &self,
        title: &str,
        uri: &str,
        metadata: &str,
    ) -> Result<CreateSavedQueueResponse, SdkError> {
        self.exec(
            av_transport::create_saved_queue(
                title.to_string(),
                uri.to_string(),
                metadata.to_string(),
            )
            .build(),
        )
    }

    /// Remove a range of tracks from the queue
    pub fn remove_track_range_from_queue(
        &self,
        update_id: u32,
        starting_index: u32,
        number_of_tracks: u32,
    ) -> Result<RemoveTrackRangeFromQueueResponse, SdkError> {
        self.exec(
            av_transport::remove_track_range_from_queue(
                update_id,
                starting_index,
                number_of_tracks,
            )
            .build(),
        )
    }

    /// Backup the current queue
    pub fn backup_queue(&self) -> Result<(), SdkError> {
        self.exec(av_transport::backup_queue().build())?;
        Ok(())
    }

    // ========================================================================
    // AVTransport — Device capabilities
    // ========================================================================

    /// Get device capabilities (supported media formats)
    pub fn get_device_capabilities(&self) -> Result<GetDeviceCapabilitiesResponse, SdkError> {
        self.exec(av_transport::get_device_capabilities().build())
    }

    // ========================================================================
    // AVTransport — Alarm operations
    // ========================================================================

    /// Snooze the currently running alarm
    pub fn snooze_alarm(&self, duration: &str) -> Result<(), SdkError> {
        self.exec(av_transport::snooze_alarm(duration.to_string()).build())?;
        Ok(())
    }

    /// Get properties of the currently running alarm: its id, group and
    /// logged start time. Fails with UPnP error 800 when no alarm is running;
    /// [`Speaker::alarm_running`] says whether one is
    pub fn get_running_alarm_properties(
        &self,
    ) -> Result<GetRunningAlarmPropertiesResponse, SdkError> {
        self.exec(av_transport::get_running_alarm_properties().build())
    }

    // ========================================================================
    // AVTransport — Group coordination
    // ========================================================================

    /// Leave current group and become a standalone player
    pub fn become_standalone(
        &self,
    ) -> Result<BecomeCoordinatorOfStandaloneGroupResponse, SdkError> {
        self.exec(av_transport::become_coordinator_of_standalone_group().build())
    }

    /// Delegate group coordination to another speaker
    pub fn delegate_coordination_to(
        &self,
        new_coordinator: &SpeakerId,
        rejoin_group: bool,
    ) -> Result<(), SdkError> {
        self.exec(
            av_transport::delegate_group_coordination_to(
                new_coordinator.as_str().to_string(),
                rejoin_group,
            )
            .build(),
        )?;
        Ok(())
    }

    /// Join a group (convenience wrapper for `group.add_speaker(self)`)
    ///
    /// Adds this speaker to the specified group. After calling this,
    /// re-fetch groups via `system.groups()` to see updated membership.
    pub fn join_group(&self, group: &Group) -> Result<(), SdkError> {
        group.add_speaker(self)
    }

    /// Leave current group and become a standalone player
    ///
    /// Semantic alias for [`become_standalone()`](Self::become_standalone).
    /// After calling this, the speaker forms its own group of one.
    pub fn leave_group(&self) -> Result<BecomeCoordinatorOfStandaloneGroupResponse, SdkError> {
        self.become_standalone()
    }

    // ========================================================================
    // RenderingControl — Volume and EQ
    // ========================================================================

    /// Set speaker volume (0-100)
    ///
    /// Updates the state cache to the new `Volume` on success. Equivalent to
    /// `speaker.volume.set(Volume(volume))`.
    ///
    /// A speaker whose line-out is fixed ignores volume changes. While
    /// [`output_fixed`](Self::output_fixed) is watched and the speaker's live
    /// RenderingControl subscription reports it `true`, this fails with
    /// [`SdkError::InvalidOperation`] and nothing is sent. Otherwise
    /// (unwatched, or not yet known) the volume is sent as is.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let _fixed = speaker.output_fixed.watch()?; // opt in to the check
    /// speaker.set_volume(30)?;
    /// ```
    pub fn set_volume(&self, volume: u8) -> Result<(), SdkError> {
        self.volume.set(Volume(volume))
    }

    /// Adjust volume relative to current level
    ///
    /// Returns the new absolute volume. Refused like
    /// [`set_volume`](Self::set_volume) while the line-out is known to be fixed.
    pub fn set_relative_volume(
        &self,
        adjustment: i8,
    ) -> Result<SetRelativeVolumeResponse, SdkError> {
        self.context.check_volume_writable()?;
        let response = self.exec(
            rendering_control::set_relative_volume("Master".to_string(), adjustment).build(),
        )?;
        self.context
            .state_manager
            .set_property(&self.context.speaker_id, Volume(response.new_volume));
        Ok(response)
    }

    /// Set mute state
    ///
    /// Updates the state cache to the new `Mute` value on success. Equivalent
    /// to `speaker.mute.set(Mute(muted))`.
    pub fn set_mute(&self, muted: bool) -> Result<(), SdkError> {
        self.mute.set(Mute(muted))
    }

    /// Set bass EQ level (-10 to +10)
    ///
    /// Equivalent to `speaker.bass.set(Bass(level))`.
    pub fn set_bass(&self, level: i8) -> Result<(), SdkError> {
        self.bass.set(Bass(level))
    }

    /// Set treble EQ level (-10 to +10)
    ///
    /// Equivalent to `speaker.treble.set(Treble(level))`.
    pub fn set_treble(&self, level: i8) -> Result<(), SdkError> {
        self.treble.set(Treble(level))
    }

    /// Set loudness compensation
    ///
    /// Equivalent to `speaker.loudness.set(Loudness(enabled))`.
    pub fn set_loudness(&self, enabled: bool) -> Result<(), SdkError> {
        self.loudness.set(Loudness(enabled))
    }

    /// Set the balance slider: -100 fully left, 0 centred, 100 fully right
    ///
    /// Equivalent to `speaker.balance.set(Balance::from_position(position))`.
    pub fn set_balance(&self, position: i8) -> Result<(), SdkError> {
        self.balance.set(Balance::from_position(position))
    }
}

/// Whether a speaker of this model serves HTControl: the soundbars and the
/// Amp. Every other speaker answers the HTControl SUBSCRIBE with 503 and its
/// actions with HTTP 500, so it gets no HTControl handles. An unknown model
/// counts as not serving it: a missing handle costs less than a subscription
/// the speaker refuses forever.
fn serves_ht_control(model_name: &str) -> bool {
    let model = model_name.trim().to_ascii_lowercase();
    let model = model.strip_prefix("sonos ").unwrap_or(&model);
    let family = model.split_whitespace().next().unwrap_or_default();
    matches!(family, "playbar" | "playbase" | "beam" | "arc" | "ray") || model == "amp"
}

/// Whether a speaker of this model serves AudioIn: the ones with an analog
/// line-in jack (Connect, Connect:Amp, Amp, Port, Play:5, Five) and the Era
/// 100 and 300, which take a line-in adapter. Every other speaker answers the
/// AudioIn SUBSCRIBE with 503 and its actions with HTTP 500, so it gets no
/// AudioIn handles. An unknown model counts as not serving it, as for
/// [`serves_ht_control`].
fn serves_audio_in(model_name: &str) -> bool {
    let model = model_name.trim().to_ascii_lowercase();
    let model = model.strip_prefix("sonos ").unwrap_or(&model);
    matches!(
        model,
        "connect" | "connect:amp" | "amp" | "port" | "play:5" | "five" | "era 100" | "era 300"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonos_discovery::Device;
    #[cfg(feature = "test-support")]
    use sonos_state::{OutputFixed, ValidPlayModes};

    fn create_test_speaker() -> Speaker {
        let manager = StateManager::new();
        let devices = vec![Device {
            id: "RINCON_TEST123".to_string(),
            name: "Test Speaker".to_string(),
            room_name: "Test Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();
        let state_manager = Arc::new(manager);
        let api_client = SonosClient::new();

        Speaker::new(
            SpeakerId::new("RINCON_TEST123"),
            "Test Speaker".to_string(),
            "192.168.1.100".parse().unwrap(),
            "Sonos One".to_string(),
            state_manager,
            api_client,
        )
    }

    /// A speaker for the play-mode and volume checks, with events started, and the id of a
    /// second speaker to group it with. TEST-NET-1 addresses: nothing answers
    /// there, so no real SUBSCRIBE or poll can race the deliveries a test records.
    #[cfg(feature = "test-support")]
    fn play_mode_test_speakers() -> (Speaker, SpeakerId) {
        let manager = StateManager::new();
        let device = |id: &str, ip: &str| Device {
            id: id.to_string(),
            name: id.to_string(),
            room_name: id.to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        manager
            .add_devices(vec![
                device("RINCON_TEST123", "192.0.2.1"),
                device("RINCON_OTHER", "192.0.2.2"),
            ])
            .unwrap();
        manager.start_events();
        let speaker = Speaker::new(
            SpeakerId::new("RINCON_TEST123"),
            "Test Speaker".to_string(),
            "192.0.2.1".parse().unwrap(),
            "Sonos One".to_string(),
            Arc::new(manager),
            SonosClient::new(),
        );
        (speaker, SpeakerId::new("RINCON_OTHER"))
    }

    /// A watched `valid_play_modes` delivered by NOTIFY refuses the modes it
    /// leaves out, before anything is sent.
    #[cfg(feature = "test-support")]
    #[test]
    fn test_set_play_mode_refuses_a_mode_the_source_does_not_allow() {
        let (speaker, _) = play_mode_test_speakers();
        let manager = &speaker.context.state_manager;
        let _watch = speaker.valid_play_modes.watch().unwrap();
        manager.record_test_delivery(speaker.context.speaker_ip, Service::AVTransport, false);
        manager.set_property(&speaker.id, ValidPlayModes::from_upnp("REPEAT,CROSSFADE"));

        let result = speaker.set_play_mode(PlayMode::Shuffle);
        assert!(
            matches!(&result, Err(SdkError::InvalidOperation(msg)) if msg.contains("SHUFFLE")),
            "got {result:?}"
        );
        assert_eq!(speaker.play_mode.get(), None, "the cache is untouched");
        assert!(speaker.check_play_mode(PlayMode::RepeatAll).is_ok());
        assert!(speaker.check_play_mode(PlayMode::Normal).is_ok());
    }

    /// The check refuses only on a value it can trust: watched, and from the
    /// coordinator's AVTransport subscription while it delivers NOTIFYs.
    #[cfg(feature = "test-support")]
    #[test]
    fn test_play_mode_check_trusts_only_a_notified_value() {
        let (speaker, _) = play_mode_test_speakers();
        let manager = &speaker.context.state_manager;
        let ip = speaker.context.speaker_ip;
        let refuses = || speaker.check_play_mode(PlayMode::Shuffle).is_err();

        manager.set_property(&speaker.id, ValidPlayModes::from_upnp(""));
        assert!(!refuses(), "unwatched");

        let _watch = speaker.valid_play_modes.watch().unwrap();
        assert!(!refuses(), "watched, but no update yet: an old value");

        manager.record_test_delivery(ip, Service::AVTransport, true);
        assert!(!refuses(), "polling, which does not carry the value");

        manager.record_test_delivery(ip, Service::AVTransport, false);
        assert!(refuses(), "delivered by NOTIFY");
    }

    /// After a regroup a member reads its new coordinator's copy, which the
    /// member's own subscription does not refresh: not trusted.
    #[cfg(feature = "test-support")]
    #[test]
    fn test_play_mode_check_ignores_a_new_coordinators_unnotified_value() {
        let (speaker, other) = play_mode_test_speakers();
        let manager = &speaker.context.state_manager;
        let _watch = speaker.valid_play_modes.watch().unwrap();
        manager.record_test_delivery(speaker.context.speaker_ip, Service::AVTransport, false);

        manager.initialize(sonos_state::Topology::new(
            vec![],
            vec![sonos_state::GroupInfo::new(
                sonos_state::GroupId::new("RINCON_OTHER:1"),
                other.clone(),
                vec![other.clone(), speaker.id.clone()],
            )],
        ));
        manager.set_property(&other, ValidPlayModes::from_upnp(""));
        assert_eq!(
            speaker.valid_play_modes.get(),
            Some(ValidPlayModes::from_upnp(""))
        );
        assert!(speaker.check_play_mode(PlayMode::Shuffle).is_ok());
    }

    /// Every Master volume write refuses, before anything is sent, while a
    /// watched `output_fixed` delivered by the live subscription's NOTIFY is `true`.
    #[cfg(feature = "test-support")]
    #[test]
    fn test_volume_writes_refuse_while_the_line_out_is_fixed() {
        let (speaker, _) = play_mode_test_speakers();
        let manager = &speaker.context.state_manager;
        let _watch = speaker.output_fixed.watch().unwrap();
        manager.record_test_delivery(speaker.context.speaker_ip, Service::RenderingControl, false);
        manager.set_property(&speaker.id, OutputFixed(true));

        let refused = |result: Result<(), SdkError>| matches!(&result, Err(SdkError::InvalidOperation(msg)) if msg.contains("fixed"));
        assert!(refused(speaker.set_volume(30)), "set_volume");
        assert!(refused(speaker.volume.set(Volume(30))), "volume.set");
        assert!(
            refused(speaker.set_relative_volume(5).map(|_| ())),
            "set_relative_volume"
        );
        assert_eq!(speaker.volume.get(), None, "the cache is untouched");
        assert!(
            matches!(
                speaker.bass.set(sonos_state::Bass(15)),
                Err(SdkError::ValidationFailed(_))
            ),
            "other settings are not checked"
        );
    }

    /// The check refuses only on a value it can trust: watched, and from this
    /// speaker's RenderingControl subscription while NOTIFYs deliver it. A
    /// poll may not carry `OutputFixed`, so a polling subscription is not trusted.
    #[cfg(feature = "test-support")]
    #[test]
    fn test_volume_check_trusts_only_a_live_watched_value() {
        let (speaker, _) = play_mode_test_speakers();
        let manager = &speaker.context.state_manager;
        let ip = speaker.context.speaker_ip;
        let refuses = || speaker.context.check_volume_writable().is_err();

        manager.set_property(&speaker.id, OutputFixed(true));
        let fixed_watch = speaker.output_fixed.watch().unwrap();
        assert!(!refuses(), "watched, but no update yet: an old value");

        manager.record_test_delivery(ip, Service::RenderingControl, true);
        assert!(
            !refuses(),
            "polled: the poll may not have carried OutputFixed"
        );

        manager.record_test_delivery(ip, Service::RenderingControl, false);
        assert!(refuses(), "delivered by NOTIFY");

        manager.set_property(&speaker.id, OutputFixed(false));
        assert!(!refuses(), "not fixed");

        manager.set_property(&speaker.id, OutputFixed(true));
        let _volume_watch = speaker.volume.watch().unwrap(); // keeps the subscription live
        drop(fixed_watch);
        assert!(!refuses(), "unwatched, though the subscription delivers");
    }

    /// Model names as the device descriptions give them.
    #[test]
    fn test_only_soundbars_and_the_amp_serve_ht_control() {
        for model in [
            "Sonos Playbar",
            "Sonos Playbase",
            "Sonos Beam",
            "Sonos Arc Ultra",
            "Sonos Ray",
            "Sonos Amp",
        ] {
            assert!(serves_ht_control(model), "{model}");
        }
        for model in [
            "Sonos Connect:Amp",
            "Sonos Roam 2",
            "Sonos One",
            "Sonos Port",
            "",
        ] {
            assert!(!serves_ht_control(model), "{model}");
        }
    }

    /// Model names as the device descriptions give them.
    #[test]
    fn test_only_line_in_speakers_serve_audio_in() {
        for model in [
            "Sonos Connect",
            "Sonos Connect:Amp",
            "Sonos Amp",
            "Sonos Port",
            "Sonos Play:5",
            "Sonos Five",
            "Sonos Era 100",
            "Sonos Era 300",
        ] {
            assert!(serves_audio_in(model), "{model}");
        }
        for model in [
            "Sonos Roam 2",
            "Sonos One",
            "Sonos Playbar",
            "Sonos Arc",
            "Sonos Play:1",
            "",
        ] {
            assert!(!serves_audio_in(model), "{model}");
        }
    }

    #[test]
    fn test_audio_in_handles_only_on_a_line_in_speaker() {
        let one = create_test_speaker();
        assert!(one.line_in_connected.is_none());
        assert!(one.line_in_level.is_none());

        let connect_amp = Speaker::new(
            one.id.clone(),
            one.name.clone(),
            one.ip,
            "Sonos Connect:Amp".to_string(),
            Arc::clone(&one.context.state_manager),
            SonosClient::new(),
        );
        assert!(connect_amp.line_in_connected.is_some());
        assert!(connect_amp.line_in_level.is_some());
    }

    #[test]
    fn test_ht_control_handles_only_on_a_home_theater_speaker() {
        let one = create_test_speaker();
        assert!(one.optical_connected.is_none());
        assert!(one.ir_repeater.is_none());
        assert!(one.led_feedback.is_none());

        let playbar = Speaker::new(
            one.id.clone(),
            one.name.clone(),
            one.ip,
            "Sonos Playbar".to_string(),
            Arc::clone(&one.context.state_manager),
            SonosClient::new(),
        );
        assert!(playbar.optical_connected.is_some());
        assert!(playbar.ir_repeater.is_some());
        assert!(playbar.led_feedback.is_some());
    }

    #[test]
    fn test_set_volume_rejects_invalid() {
        let speaker = create_test_speaker();
        let result = speaker.set_volume(150);
        assert!(matches!(result, Err(SdkError::ValidationFailed(_))));
    }

    #[test]
    fn test_set_bass_rejects_invalid() {
        let speaker = create_test_speaker();
        let result = speaker.set_bass(15);
        assert!(matches!(result, Err(SdkError::ValidationFailed(_))));
    }

    #[test]
    fn test_set_treble_rejects_invalid() {
        let speaker = create_test_speaker();
        let result = speaker.set_treble(-15);
        assert!(matches!(result, Err(SdkError::ValidationFailed(_))));
    }

    /// Diagnostics are on while any handle lives, and off once the last drops.
    #[test]
    fn diagnostics_are_watched_while_a_handle_lives() {
        let speaker = create_test_speaker();
        let watched = || {
            speaker
                .context
                .state_manager
                .is_watched(&speaker.id, sonos_state::RawVariable::KEY)
        };
        assert!(!watched());

        let first = speaker.watch_diagnostics();
        let second = speaker.watch_diagnostics();
        drop(first);
        assert!(watched(), "the second handle still holds it");
        drop(second);
        assert!(!watched());
    }

    /// Compile-time assertion that all action method signatures are correct.
    ///
    /// Never called: each of these calls would open a real TCP connection and
    /// wait out the SOAP client's 1.5 s connect timeout, yet the assertion is
    /// purely about types. Type-checking a never-called function still fails the
    /// build if a signature changes, at zero runtime cost.
    #[allow(dead_code)]
    fn _assert_action_signatures(speaker: &Speaker) {
        fn assert_void(_r: Result<(), SdkError>) {}
        fn assert_response<T>(_r: Result<T, SdkError>) {}

        assert_void(speaker.play());
        assert_void(speaker.pause());
        assert_void(speaker.stop());
        assert_void(speaker.next());
        assert_void(speaker.previous());
        assert_void(speaker.seek(SeekTarget::Time("0:00:00".into())));
        assert_void(speaker.set_av_transport_uri("", ""));
        assert_void(speaker.set_next_av_transport_uri("", ""));
        assert_void(speaker.set_play_mode(PlayMode::Normal));
        assert_void(speaker.set_crossfade_mode(true));
        assert_void(speaker.configure_sleep_timer(""));
        assert_void(speaker.cancel_sleep_timer());
        assert_response::<AddURIToQueueResponse>(speaker.add_uri_to_queue("", "", 0, false));
        assert_void(speaker.remove_track_from_queue("", 0));
        assert_void(speaker.remove_all_tracks_from_queue());
        assert_response::<SaveQueueResponse>(speaker.save_queue("", ""));
        assert_response::<CreateSavedQueueResponse>(speaker.create_saved_queue("", "", ""));
        assert_response::<RemoveTrackRangeFromQueueResponse>(
            speaker.remove_track_range_from_queue(0, 0, 1),
        );
        assert_void(speaker.backup_queue());
        assert_response::<GetDeviceCapabilitiesResponse>(speaker.get_device_capabilities());
        assert_void(speaker.snooze_alarm("00:10:00"));
        assert_response::<GetRunningAlarmPropertiesResponse>(
            speaker.get_running_alarm_properties(),
        );
        assert_response::<BecomeCoordinatorOfStandaloneGroupResponse>(speaker.become_standalone());
        assert_void(speaker.delegate_coordination_to(&SpeakerId::new("RINCON_OTHER"), false));

        // RenderingControl
        assert_void(speaker.set_volume(50));
        assert_response::<SetRelativeVolumeResponse>(speaker.set_relative_volume(5));
        assert_void(speaker.set_mute(true));
        assert_void(speaker.set_bass(0));
        assert_void(speaker.set_treble(0));
        assert_void(speaker.set_loudness(true));
        assert_void(speaker.set_balance(0));

        // Group convenience methods
        let group = create_test_group_for_speaker(speaker);
        assert_void(speaker.join_group(&group));
        assert_response::<BecomeCoordinatorOfStandaloneGroupResponse>(speaker.leave_group());
    }

    #[allow(dead_code)]
    fn create_test_group_for_speaker(speaker: &Speaker) -> crate::Group {
        use sonos_state::{GroupId, GroupInfo};
        let state_manager = Arc::new(StateManager::new());
        let devices = vec![Device {
            id: speaker.id.as_str().to_string(),
            name: speaker.name.clone(),
            room_name: speaker.name.clone(),
            ip_address: speaker.ip.to_string(),
            port: 1400,
            model_name: speaker.model_name.clone(),
        }];
        state_manager.add_devices(devices).unwrap();

        let group_info = GroupInfo::new(
            GroupId::new(format!("{}:1", speaker.id.as_str())),
            speaker.id.clone(),
            vec![speaker.id.clone()],
        );

        crate::Group::from_info(group_info, state_manager, SonosClient::new()).unwrap()
    }
}
