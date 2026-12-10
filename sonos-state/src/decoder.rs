//! Event decoder - converts EnrichedEvent to typed property changes
//!
//! This module decodes raw events from sonos-events into typed property
//! changes that can be applied to the StateStore.

use serde::Deserialize;
use sonos_api::services::audio_in::state::AudioInState;
use sonos_api::services::av_transport::state::AVTransportState;
use sonos_api::services::device_properties::state::DevicePropertiesState;
use sonos_api::services::group_rendering_control::state::GroupRenderingControlState;
use sonos_api::services::ht_control::state::HTControlState;
use sonos_api::services::rendering_control::state::RenderingControlState;
use sonos_api::services::zone_group_topology::state::ZoneGroupTopologyState;
use sonos_api::Service;
use sonos_events::{EnrichedEvent, EventData};
use url::{Host, Url};

use std::net::IpAddr;

use crate::diagnostic::RawVariable;
use crate::model::{channels_for, GroupId, SatelliteMember, SatelliteRole, SpeakerId};
use crate::property::{
    AlarmRunning, Alarms, AudioDelay, Balance, Bass, Battery, BondedSet, ButtonLock, CrossfadeMode,
    CurrentTrack, Favorites, GroupInfo, GroupMembership, GroupMute, GroupName, GroupVolume,
    GroupVolumeChangeable, HeightChannelLevel, IrRepeater, LedFeedback, LineInConnected,
    LineInLevel, Loudness, MediaSource, MicEnabled, MusicSurroundLevel, Mute, NextTrack, NightMode,
    OpticalConnected, OutputFixed, PlayMode, PlaybackState, Playlists, Position, Queue,
    QueuePosition, RoomName, SleepTimer, SnoozeRunning, SoftwareUpdate, SoftwareVersion,
    SpeechEnhanceEnabled, SpeechEnhancement, StatusLight, SubEnabled, SubLevel, SurroundEnabled,
    SurroundLevel, SurroundMode, TransportActions, TransportStatus, Treble, Trueplay,
    TrueplayAvailable, ValidPlayModes, Volume,
};
use crate::state::{StateStore, WriteOutcome, WriteStamp};
use sonos_api::services::rendering_control::HomeTheaterState;

/// Changes extracted from a ZoneGroupTopology event
///
/// This struct contains the complete topology update including:
/// - All groups with their coordinator and members
/// - GroupMembership for each speaker in the topology
/// - Battery for each speaker that reports one
/// - RoomName for each speaker
/// - SoftwareVersion for each speaker
/// - The household's SoftwareUpdate, when the event carries it
/// - BondedSet for each speaker
/// - GroupName for each group
///
/// `#[non_exhaustive]` because each newly exposed topology attribute adds a
/// field. Only [`decode_topology_event`] builds one outside this crate.
#[derive(Debug)]
#[non_exhaustive]
pub struct TopologyChanges {
    /// Updated group information
    pub groups: Vec<GroupInfo>,
    /// Updated speaker memberships: (speaker_id, membership)
    pub memberships: Vec<(SpeakerId, GroupMembership)>,
    /// Boot sequence numbers per speaker (for GroupManagement AddMember)
    pub boot_seqs: Vec<(SpeakerId, u32)>,
    /// Current IPs extracted from topology location URLs
    pub speaker_ips: Vec<(SpeakerId, IpAddr)>,
    /// Each main speaker with bonded satellites (members marked Invisible="1":
    /// surrounds, subs), and those satellites with their roles in display
    /// order. Speakers without satellites are absent.
    pub home_theaters: Vec<(SpeakerId, Vec<SatelliteMember>)>,
    /// Group members marked `Invisible="1"`: the second speaker of a stereo
    /// pair, which the Sonos app hides behind the first. Unlike satellites
    /// they are full members, so they also appear in `groups`.
    pub invisible_members: Vec<SpeakerId>,
    /// Battery state of each member whose `MoreInfo` carries `BattPct`.
    /// Speakers without a battery are absent.
    pub batteries: Vec<(SpeakerId, Battery)>,
    /// Room name (`ZoneName`) of each member. Satellites are absent: they
    /// carry their main speaker's name.
    pub room_names: Vec<(SpeakerId, RoomName)>,
    /// Firmware version (`SoftwareVersion`) of each member that reports one.
    /// Satellites are absent.
    pub software_versions: Vec<(SpeakerId, SoftwareVersion)>,
    /// The bonded set (stereo pair, home theater) of each member, standalone
    /// when it is not bonded. Satellites are absent.
    pub bonded_sets: Vec<(SpeakerId, BondedSet)>,
    /// The name of each group, keyed by its coordinator: it is read from the
    /// coordinator's own attributes, so it is filtered like them.
    pub group_names: Vec<(SpeakerId, GroupName)>,
    /// The update the household is offered, when the event carries
    /// `AvailableSoftwareUpdate`. It is one value for the household, so it
    /// is not filtered per member like the fields above.
    pub software_update: Option<SoftwareUpdate>,
}

impl TopologyChanges {
    /// Keep the per-member attributes (battery, room name, software version,
    /// ...) only of the members
    /// `keep` accepts. Structure (groups, memberships, boot_seqs, IPs, home
    /// theaters) is untouched.
    ///
    /// A field holding one value per member, read from that member's own
    /// attributes, must be filtered here too.
    pub(crate) fn retain_member_values(&mut self, keep: impl Fn(&SpeakerId) -> bool) {
        self.batteries.retain(|(id, _)| keep(id));
        self.room_names.retain(|(id, _)| keep(id));
        self.software_versions.retain(|(id, _)| keep(id));
        self.bonded_sets.retain(|(id, _)| keep(id));
        self.group_names
            .retain(|(coordinator, _)| keep(coordinator));
    }
}

/// A single property change
///
/// `#[non_exhaustive]` because this enum is public API (re-exported from
/// `sonos-sdk`) and gains a variant every time a property is added. Without it,
/// every consumer `match` would be exhaustive-by-default and adding a property
/// would be a breaking change; consumers must include a `_ =>` arm.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PropertyChange {
    Volume(Volume),
    Mute(Mute),
    Bass(Bass),
    Treble(Treble),
    Loudness(Loudness),
    OutputFixed(OutputFixed),
    Trueplay(Trueplay),
    TrueplayAvailable(TrueplayAvailable),
    Balance(Balance),
    SubEnabled(SubEnabled),
    SubLevel(SubLevel),
    SurroundEnabled(SurroundEnabled),
    SurroundLevel(SurroundLevel),
    MusicSurroundLevel(MusicSurroundLevel),
    SurroundMode(SurroundMode),
    NightMode(NightMode),
    SpeechEnhancement(SpeechEnhancement),
    SpeechEnhanceEnabled(SpeechEnhanceEnabled),
    AudioDelay(AudioDelay),
    HeightChannelLevel(HeightChannelLevel),
    PlaybackState(PlaybackState),
    Position(Position),
    CurrentTrack(CurrentTrack),
    PlayMode(PlayMode),
    CrossfadeMode(CrossfadeMode),
    SleepTimer(SleepTimer),
    TransportActions(TransportActions),
    ValidPlayModes(ValidPlayModes),
    MediaSource(MediaSource),
    NextTrack(NextTrack),
    QueuePosition(QueuePosition),
    TransportStatus(TransportStatus),
    AlarmRunning(AlarmRunning),
    SnoozeRunning(SnoozeRunning),
    GroupMembership(GroupMembership),
    BondedSet(BondedSet),
    Battery(Battery),
    RoomName(RoomName),
    SoftwareVersion(SoftwareVersion),
    SoftwareUpdate(SoftwareUpdate),
    StatusLight(StatusLight),
    ButtonLock(ButtonLock),
    MicEnabled(MicEnabled),
    Alarms(Alarms),
    OpticalConnected(OpticalConnected),
    IrRepeater(IrRepeater),
    LedFeedback(LedFeedback),
    Favorites(Favorites),
    LineInConnected(LineInConnected),
    LineInLevel(LineInLevel),
    Playlists(Playlists),
    Queue(Queue),
    GroupVolume(GroupVolume),
    GroupMute(GroupMute),
    GroupVolumeChangeable(GroupVolumeChangeable),
    GroupName(GroupName),
    /// A variable exactly as a NOTIFY carried it, typed or not. Emitted only
    /// while diagnostics are watched on the speaker (`RawVariable::KEY`), and
    /// never stored: see [`RawVariable`].
    Diagnostic(RawVariable),
}

impl PropertyChange {
    /// Apply this change to the store using scope-based routing
    ///
    /// Speaker-scoped properties are stored in `speaker_props`,
    /// group-scoped properties resolve speaker→group and store in `group_props`.
    ///
    /// Returns the [`WriteOutcome`] — `Changed` only if the value actually
    /// changed *and* `stamp` was not older than the stored observation.
    pub(crate) fn apply(
        &self,
        store: &mut StateStore,
        speaker_id: &SpeakerId,
        stamp: WriteStamp,
    ) -> WriteOutcome {
        match self {
            // Speaker-scoped properties
            PropertyChange::Volume(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::Mute(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::Bass(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::Treble(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::Loudness(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::OutputFixed(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::Trueplay(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::TrueplayAvailable(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::Balance(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SubEnabled(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SubLevel(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SurroundEnabled(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SurroundLevel(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::MusicSurroundLevel(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SurroundMode(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::NightMode(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SpeechEnhancement(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SpeechEnhanceEnabled(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::AudioDelay(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::HeightChannelLevel(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::PlaybackState(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::Position(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::CurrentTrack(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::PlayMode(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::CrossfadeMode(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SleepTimer(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::TransportActions(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::ValidPlayModes(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::MediaSource(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::NextTrack(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::QueuePosition(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::TransportStatus(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::AlarmRunning(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::SnoozeRunning(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::GroupMembership(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::BondedSet(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::Battery(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::RoomName(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::SoftwareVersion(v) => store.set(speaker_id, v.clone(), stamp),
            // System-scoped, like Alarms.
            PropertyChange::SoftwareUpdate(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::StatusLight(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::ButtonLock(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::MicEnabled(v) => store.set(speaker_id, *v, stamp),
            // System-scoped: the store keeps one household copy, whichever
            // speaker reported it.
            PropertyChange::Alarms(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::OpticalConnected(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::IrRepeater(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::LedFeedback(v) => store.set(speaker_id, *v, stamp),
            // System-scoped, like Alarms.
            PropertyChange::Favorites(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::LineInConnected(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::LineInLevel(v) => store.set(speaker_id, *v, stamp),
            PropertyChange::Playlists(v) => store.set(speaker_id, v.clone(), stamp),
            PropertyChange::Queue(v) => store.set(speaker_id, v.clone(), stamp),
            // Group-scoped properties: resolve speaker→group, store in group_props
            PropertyChange::GroupVolume(v) => {
                match store.speaker_to_group.get(speaker_id).cloned() {
                    Some(group_id) => store.set_group(&group_id, v.clone(), stamp),
                    None => self.log_unmapped_group_change(speaker_id),
                }
            }
            PropertyChange::GroupMute(v) => match store.speaker_to_group.get(speaker_id).cloned() {
                Some(group_id) => store.set_group(&group_id, v.clone(), stamp),
                None => self.log_unmapped_group_change(speaker_id),
            },
            PropertyChange::GroupVolumeChangeable(v) => {
                match store.speaker_to_group.get(speaker_id).cloned() {
                    Some(group_id) => store.set_group(&group_id, v.clone(), stamp),
                    None => self.log_unmapped_group_change(speaker_id),
                }
            }
            PropertyChange::GroupName(v) => match store.speaker_to_group.get(speaker_id).cloned() {
                Some(group_id) => store.set_group(&group_id, v.clone(), stamp),
                None => self.log_unmapped_group_change(speaker_id),
            },
            // Not a stored value: the event worker emits it on its own.
            PropertyChange::Diagnostic(_) => WriteOutcome::Unchanged,
        }
    }

    /// Report a group-scoped change that could not be stored because the speaker
    /// has no `speaker_to_group` mapping yet.
    ///
    /// This used to be a bare `else { false }`. It is a legitimate state — a
    /// GroupRenderingControl event can arrive before the first topology snapshot
    /// — but it is also what a wiped `speaker_to_group` map looks like, so it
    /// must be observable rather than silent. It is logged at debug, not warn,
    /// because the pre-topology window is routine. Always reports `Unchanged`
    /// (nothing was stored, so nothing changed) rather than `Stale` — the write
    /// was not rejected for being out of order, it had nowhere to go.
    fn log_unmapped_group_change(&self, speaker_id: &SpeakerId) -> WriteOutcome {
        tracing::debug!(
            speaker = %speaker_id.as_str(),
            property = self.key(),
            "dropping group-scoped change: speaker has no group mapping \
             (no topology snapshot applied yet, or group state was cleared)"
        );
        WriteOutcome::Unchanged
    }

    /// Get the property key for this change
    pub fn key(&self) -> &'static str {
        use crate::property::Property;
        match self {
            PropertyChange::Volume(_) => Volume::KEY,
            PropertyChange::Mute(_) => Mute::KEY,
            PropertyChange::Bass(_) => Bass::KEY,
            PropertyChange::Treble(_) => Treble::KEY,
            PropertyChange::Loudness(_) => Loudness::KEY,
            PropertyChange::OutputFixed(_) => OutputFixed::KEY,
            PropertyChange::Trueplay(_) => Trueplay::KEY,
            PropertyChange::TrueplayAvailable(_) => TrueplayAvailable::KEY,
            PropertyChange::Balance(_) => Balance::KEY,
            PropertyChange::SubEnabled(_) => SubEnabled::KEY,
            PropertyChange::SubLevel(_) => SubLevel::KEY,
            PropertyChange::SurroundEnabled(_) => SurroundEnabled::KEY,
            PropertyChange::SurroundLevel(_) => SurroundLevel::KEY,
            PropertyChange::MusicSurroundLevel(_) => MusicSurroundLevel::KEY,
            PropertyChange::SurroundMode(_) => SurroundMode::KEY,
            PropertyChange::NightMode(_) => NightMode::KEY,
            PropertyChange::SpeechEnhancement(_) => SpeechEnhancement::KEY,
            PropertyChange::SpeechEnhanceEnabled(_) => SpeechEnhanceEnabled::KEY,
            PropertyChange::AudioDelay(_) => AudioDelay::KEY,
            PropertyChange::HeightChannelLevel(_) => HeightChannelLevel::KEY,
            PropertyChange::PlaybackState(_) => PlaybackState::KEY,
            PropertyChange::Position(_) => Position::KEY,
            PropertyChange::CurrentTrack(_) => CurrentTrack::KEY,
            PropertyChange::PlayMode(_) => PlayMode::KEY,
            PropertyChange::CrossfadeMode(_) => CrossfadeMode::KEY,
            PropertyChange::SleepTimer(_) => SleepTimer::KEY,
            PropertyChange::TransportActions(_) => TransportActions::KEY,
            PropertyChange::ValidPlayModes(_) => ValidPlayModes::KEY,
            PropertyChange::MediaSource(_) => MediaSource::KEY,
            PropertyChange::NextTrack(_) => NextTrack::KEY,
            PropertyChange::QueuePosition(_) => QueuePosition::KEY,
            PropertyChange::TransportStatus(_) => TransportStatus::KEY,
            PropertyChange::AlarmRunning(_) => AlarmRunning::KEY,
            PropertyChange::SnoozeRunning(_) => SnoozeRunning::KEY,
            PropertyChange::GroupMembership(_) => GroupMembership::KEY,
            PropertyChange::BondedSet(_) => BondedSet::KEY,
            PropertyChange::Battery(_) => Battery::KEY,
            PropertyChange::RoomName(_) => RoomName::KEY,
            PropertyChange::SoftwareVersion(_) => SoftwareVersion::KEY,
            PropertyChange::SoftwareUpdate(_) => SoftwareUpdate::KEY,
            PropertyChange::StatusLight(_) => StatusLight::KEY,
            PropertyChange::ButtonLock(_) => ButtonLock::KEY,
            PropertyChange::MicEnabled(_) => MicEnabled::KEY,
            PropertyChange::Alarms(_) => Alarms::KEY,
            PropertyChange::OpticalConnected(_) => OpticalConnected::KEY,
            PropertyChange::IrRepeater(_) => IrRepeater::KEY,
            PropertyChange::LedFeedback(_) => LedFeedback::KEY,
            PropertyChange::Favorites(_) => Favorites::KEY,
            PropertyChange::LineInConnected(_) => LineInConnected::KEY,
            PropertyChange::LineInLevel(_) => LineInLevel::KEY,
            PropertyChange::Playlists(_) => Playlists::KEY,
            PropertyChange::Queue(_) => Queue::KEY,
            PropertyChange::GroupVolume(_) => GroupVolume::KEY,
            PropertyChange::GroupMute(_) => GroupMute::KEY,
            PropertyChange::GroupVolumeChangeable(_) => GroupVolumeChangeable::KEY,
            PropertyChange::GroupName(_) => GroupName::KEY,
            PropertyChange::Diagnostic(_) => RawVariable::KEY,
        }
    }

    /// Get the scope of this property
    pub fn scope(&self) -> crate::property::Scope {
        use crate::property::SonosProperty;
        match self {
            PropertyChange::Volume(_) => Volume::SCOPE,
            PropertyChange::Mute(_) => Mute::SCOPE,
            PropertyChange::Bass(_) => Bass::SCOPE,
            PropertyChange::Treble(_) => Treble::SCOPE,
            PropertyChange::Loudness(_) => Loudness::SCOPE,
            PropertyChange::OutputFixed(_) => OutputFixed::SCOPE,
            PropertyChange::Trueplay(_) => Trueplay::SCOPE,
            PropertyChange::TrueplayAvailable(_) => TrueplayAvailable::SCOPE,
            PropertyChange::Balance(_) => Balance::SCOPE,
            PropertyChange::SubEnabled(_) => SubEnabled::SCOPE,
            PropertyChange::SubLevel(_) => SubLevel::SCOPE,
            PropertyChange::SurroundEnabled(_) => SurroundEnabled::SCOPE,
            PropertyChange::SurroundLevel(_) => SurroundLevel::SCOPE,
            PropertyChange::MusicSurroundLevel(_) => MusicSurroundLevel::SCOPE,
            PropertyChange::SurroundMode(_) => SurroundMode::SCOPE,
            PropertyChange::NightMode(_) => NightMode::SCOPE,
            PropertyChange::SpeechEnhancement(_) => SpeechEnhancement::SCOPE,
            PropertyChange::SpeechEnhanceEnabled(_) => SpeechEnhanceEnabled::SCOPE,
            PropertyChange::AudioDelay(_) => AudioDelay::SCOPE,
            PropertyChange::HeightChannelLevel(_) => HeightChannelLevel::SCOPE,
            PropertyChange::PlaybackState(_) => PlaybackState::SCOPE,
            PropertyChange::Position(_) => Position::SCOPE,
            PropertyChange::CurrentTrack(_) => CurrentTrack::SCOPE,
            PropertyChange::PlayMode(_) => PlayMode::SCOPE,
            PropertyChange::CrossfadeMode(_) => CrossfadeMode::SCOPE,
            PropertyChange::SleepTimer(_) => SleepTimer::SCOPE,
            PropertyChange::TransportActions(_) => TransportActions::SCOPE,
            PropertyChange::ValidPlayModes(_) => ValidPlayModes::SCOPE,
            PropertyChange::MediaSource(_) => MediaSource::SCOPE,
            PropertyChange::NextTrack(_) => NextTrack::SCOPE,
            PropertyChange::QueuePosition(_) => QueuePosition::SCOPE,
            PropertyChange::TransportStatus(_) => TransportStatus::SCOPE,
            PropertyChange::AlarmRunning(_) => AlarmRunning::SCOPE,
            PropertyChange::SnoozeRunning(_) => SnoozeRunning::SCOPE,
            PropertyChange::GroupMembership(_) => GroupMembership::SCOPE,
            PropertyChange::BondedSet(_) => BondedSet::SCOPE,
            PropertyChange::Battery(_) => Battery::SCOPE,
            PropertyChange::RoomName(_) => RoomName::SCOPE,
            PropertyChange::SoftwareVersion(_) => SoftwareVersion::SCOPE,
            PropertyChange::SoftwareUpdate(_) => SoftwareUpdate::SCOPE,
            PropertyChange::StatusLight(_) => StatusLight::SCOPE,
            PropertyChange::ButtonLock(_) => ButtonLock::SCOPE,
            PropertyChange::MicEnabled(_) => MicEnabled::SCOPE,
            PropertyChange::Alarms(_) => Alarms::SCOPE,
            PropertyChange::OpticalConnected(_) => OpticalConnected::SCOPE,
            PropertyChange::IrRepeater(_) => IrRepeater::SCOPE,
            PropertyChange::LedFeedback(_) => LedFeedback::SCOPE,
            PropertyChange::Favorites(_) => Favorites::SCOPE,
            PropertyChange::LineInConnected(_) => LineInConnected::SCOPE,
            PropertyChange::LineInLevel(_) => LineInLevel::SCOPE,
            PropertyChange::Playlists(_) => Playlists::SCOPE,
            PropertyChange::Queue(_) => Queue::SCOPE,
            PropertyChange::GroupVolume(_) => GroupVolume::SCOPE,
            PropertyChange::GroupMute(_) => GroupMute::SCOPE,
            PropertyChange::GroupVolumeChangeable(_) => GroupVolumeChangeable::SCOPE,
            PropertyChange::GroupName(_) => GroupName::SCOPE,
            PropertyChange::Diagnostic(_) => crate::property::Scope::Speaker,
        }
    }

    /// Get the service this property belongs to
    pub fn service(&self) -> Service {
        use crate::property::SonosProperty;
        match self {
            PropertyChange::Volume(_) => Volume::SERVICE,
            PropertyChange::Mute(_) => Mute::SERVICE,
            PropertyChange::Bass(_) => Bass::SERVICE,
            PropertyChange::Treble(_) => Treble::SERVICE,
            PropertyChange::Loudness(_) => Loudness::SERVICE,
            PropertyChange::OutputFixed(_) => OutputFixed::SERVICE,
            PropertyChange::Trueplay(_) => Trueplay::SERVICE,
            PropertyChange::TrueplayAvailable(_) => TrueplayAvailable::SERVICE,
            PropertyChange::Balance(_) => Balance::SERVICE,
            PropertyChange::SubEnabled(_) => SubEnabled::SERVICE,
            PropertyChange::SubLevel(_) => SubLevel::SERVICE,
            PropertyChange::SurroundEnabled(_) => SurroundEnabled::SERVICE,
            PropertyChange::SurroundLevel(_) => SurroundLevel::SERVICE,
            PropertyChange::MusicSurroundLevel(_) => MusicSurroundLevel::SERVICE,
            PropertyChange::SurroundMode(_) => SurroundMode::SERVICE,
            PropertyChange::NightMode(_) => NightMode::SERVICE,
            PropertyChange::SpeechEnhancement(_) => SpeechEnhancement::SERVICE,
            PropertyChange::SpeechEnhanceEnabled(_) => SpeechEnhanceEnabled::SERVICE,
            PropertyChange::AudioDelay(_) => AudioDelay::SERVICE,
            PropertyChange::HeightChannelLevel(_) => HeightChannelLevel::SERVICE,
            PropertyChange::PlaybackState(_) => PlaybackState::SERVICE,
            PropertyChange::Position(_) => Position::SERVICE,
            PropertyChange::CurrentTrack(_) => CurrentTrack::SERVICE,
            PropertyChange::PlayMode(_) => PlayMode::SERVICE,
            PropertyChange::CrossfadeMode(_) => CrossfadeMode::SERVICE,
            PropertyChange::SleepTimer(_) => SleepTimer::SERVICE,
            PropertyChange::TransportActions(_) => TransportActions::SERVICE,
            PropertyChange::ValidPlayModes(_) => ValidPlayModes::SERVICE,
            PropertyChange::MediaSource(_) => MediaSource::SERVICE,
            PropertyChange::NextTrack(_) => NextTrack::SERVICE,
            PropertyChange::QueuePosition(_) => QueuePosition::SERVICE,
            PropertyChange::TransportStatus(_) => TransportStatus::SERVICE,
            PropertyChange::AlarmRunning(_) => AlarmRunning::SERVICE,
            PropertyChange::SnoozeRunning(_) => SnoozeRunning::SERVICE,
            PropertyChange::GroupMembership(_) => GroupMembership::SERVICE,
            PropertyChange::BondedSet(_) => BondedSet::SERVICE,
            PropertyChange::Battery(_) => Battery::SERVICE,
            PropertyChange::RoomName(_) => RoomName::SERVICE,
            PropertyChange::SoftwareVersion(_) => SoftwareVersion::SERVICE,
            PropertyChange::SoftwareUpdate(_) => SoftwareUpdate::SERVICE,
            PropertyChange::StatusLight(_) => StatusLight::SERVICE,
            PropertyChange::ButtonLock(_) => ButtonLock::SERVICE,
            PropertyChange::MicEnabled(_) => MicEnabled::SERVICE,
            PropertyChange::Alarms(_) => Alarms::SERVICE,
            PropertyChange::OpticalConnected(_) => OpticalConnected::SERVICE,
            PropertyChange::IrRepeater(_) => IrRepeater::SERVICE,
            PropertyChange::LedFeedback(_) => LedFeedback::SERVICE,
            PropertyChange::Favorites(_) => Favorites::SERVICE,
            PropertyChange::LineInConnected(_) => LineInConnected::SERVICE,
            PropertyChange::LineInLevel(_) => LineInLevel::SERVICE,
            PropertyChange::Playlists(_) => Playlists::SERVICE,
            PropertyChange::Queue(_) => Queue::SERVICE,
            PropertyChange::GroupVolume(_) => GroupVolume::SERVICE,
            PropertyChange::GroupMute(_) => GroupMute::SERVICE,
            PropertyChange::GroupVolumeChangeable(_) => GroupVolumeChangeable::SERVICE,
            PropertyChange::GroupName(_) => GroupName::SERVICE,
            PropertyChange::Diagnostic(raw) => raw.service,
        }
    }
}

/// Decode an enriched event into typed property changes
pub(crate) fn decode_event(event: &EnrichedEvent) -> Vec<PropertyChange> {
    match &event.event_data {
        EventData::RenderingControl(rc) => decode_rendering_control(rc),
        EventData::AVTransport(avt) => decode_av_transport(avt),
        EventData::GroupRenderingControl(grc) => decode_group_rendering_control(grc),
        // The event worker hands ZoneGroupTopology to `decode_topology_event`
        // before it gets here: topology is not a per-speaker property change.
        // GroupManagement is action-only; group changes surface via
        // ZoneGroupTopology events. Neither has properties to decode.
        EventData::ZoneGroupTopology(_) | EventData::GroupManagement(_) => vec![],
        EventData::DeviceProperties(dp) => decode_device_properties(dp),
        // The alarm list is not evented: its version moving makes a watched
        // list stale, and the event worker asks for it to be fetched.
        EventData::AlarmClock(_) => vec![],
        EventData::HTControl(ht) => decode_ht_control(ht),
        // No list is evented: a version moving makes a watched list stale, and
        // the event worker asks for it to be fetched.
        EventData::ContentDirectory(_) => vec![],
        EventData::AudioIn(audio_in) => decode_audio_in(audio_in),
        // The tracks are not evented: the queue's version moving makes a
        // watched queue stale, and the event worker asks for it to be fetched.
        EventData::Queue(_) => vec![],
        // New-service wildcard: `EventData` is #[non_exhaustive], so rustc does not flag
        // a new service here. Give it an arm above; until then its events decode to
        // nothing.
        _ => {
            tracing::debug!(service = ?event.service, "no decoder for this service's events");
            vec![]
        }
    }
}

/// Decode RenderingControl event data
fn decode_rendering_control(event: &RenderingControlState) -> Vec<PropertyChange> {
    let mut changes = vec![];

    // Volume
    if let Some(vol_str) = &event.master_volume {
        match vol_str.parse::<u8>() {
            Ok(vol) => changes.push(PropertyChange::Volume(Volume(vol.min(100)))),
            Err(_) => tracing::debug!("skipping Volume update: unparseable value {vol_str:?}"),
        }
    }

    // Mute
    if let Some(mute_str) = &event.master_mute {
        let muted = mute_str == "1" || mute_str.eq_ignore_ascii_case("true");
        changes.push(PropertyChange::Mute(Mute(muted)));
    }

    // Bass
    if let Some(bass_str) = &event.bass {
        match bass_str.parse::<i8>() {
            Ok(bass) => changes.push(PropertyChange::Bass(Bass(bass.clamp(-10, 10)))),
            Err(_) => tracing::debug!("skipping Bass update: unparseable value {bass_str:?}"),
        }
    }

    // Treble
    if let Some(treble_str) = &event.treble {
        match treble_str.parse::<i8>() {
            Ok(treble) => changes.push(PropertyChange::Treble(Treble(treble.clamp(-10, 10)))),
            Err(_) => tracing::debug!("skipping Treble update: unparseable value {treble_str:?}"),
        }
    }

    // Loudness
    if let Some(loudness_str) = &event.loudness {
        let loudness = loudness_str == "1" || loudness_str.eq_ignore_ascii_case("true");
        changes.push(PropertyChange::Loudness(Loudness(loudness)));
    }

    // OutputFixed
    if let Some(fixed_str) = &event.output_fixed {
        let fixed = fixed_str.trim() == "1" || fixed_str.trim().eq_ignore_ascii_case("true");
        changes.push(PropertyChange::OutputFixed(OutputFixed(fixed)));
    }

    // Trueplay: SonarEnabled and SonarCalibrationAvailable. Each is decoded on
    // its own, so a NOTIFY that carries only one still updates it.
    let flag = |s: &str| s.trim() == "1" || s.trim().eq_ignore_ascii_case("true");
    if let Some(enabled) = &event.sonar_enabled {
        changes.push(PropertyChange::Trueplay(Trueplay(flag(enabled))));
    }
    if let Some(available) = &event.sonar_calibration_available {
        changes.push(PropertyChange::TrueplayAvailable(TrueplayAvailable(flag(
            available,
        ))));
    }

    // Balance: Sonos sends LF and RF together in every volume NOTIFY. A lone
    // side can't be paired with the other, so it is skipped.
    if let (Some(lf), Some(rf)) = (&event.lf_volume, &event.rf_volume) {
        match (lf.trim().parse::<u8>(), rf.trim().parse::<u8>()) {
            (Ok(left), Ok(right)) => {
                changes.push(PropertyChange::Balance(Balance::new(left, right)));
            }
            _ => tracing::debug!("skipping Balance update: unparseable LF {lf:?} / RF {rf:?}"),
        }
    }

    decode_home_theater(&event.home_theater, &mut changes);

    changes
}

/// Decode the home theater settings a RenderingControl event carries.
///
/// Values that don't parse are skipped, not defaulted: an unreadable level
/// should leave the cached one alone rather than reset it to zero.
fn decode_home_theater(ht: &HomeTheaterState, changes: &mut Vec<PropertyChange>) {
    let switch = |v: &Option<String>| {
        v.as_deref()
            .map(|s| s.trim() == "1" || s.trim().eq_ignore_ascii_case("true"))
    };
    let level = |v: &Option<String>| v.as_deref().and_then(|s| s.trim().parse::<i32>().ok());
    // Clamp in i32 before narrowing, so an out-of-range value can't wrap.
    let i8_level = |v: &Option<String>, min: i8, max: i8| {
        level(v).map(|n| n.clamp(i32::from(min), i32::from(max)) as i8)
    };

    if let Some(on) = switch(&ht.sub_enabled) {
        changes.push(PropertyChange::SubEnabled(SubEnabled(on)));
    }
    if let Some(n) = i8_level(&ht.sub_gain, SubLevel::MIN, SubLevel::MAX) {
        changes.push(PropertyChange::SubLevel(SubLevel(n)));
    }
    if let Some(on) = switch(&ht.surround_enabled) {
        changes.push(PropertyChange::SurroundEnabled(SurroundEnabled(on)));
    }
    if let Some(n) = i8_level(&ht.surround_level, SurroundLevel::MIN, SurroundLevel::MAX) {
        changes.push(PropertyChange::SurroundLevel(SurroundLevel(n)));
    }
    if let Some(n) = i8_level(
        &ht.music_surround_level,
        MusicSurroundLevel::MIN,
        MusicSurroundLevel::MAX,
    ) {
        changes.push(PropertyChange::MusicSurroundLevel(MusicSurroundLevel(n)));
    }
    if let Some(mode) = level(&ht.surround_mode).and_then(SurroundMode::from_value) {
        changes.push(PropertyChange::SurroundMode(mode));
    }
    if let Some(on) = switch(&ht.night_mode) {
        changes.push(PropertyChange::NightMode(NightMode(on)));
    }
    // A level, not a switch: newer soundbars send 1 to 4.
    if let Some(n) = level(&ht.dialog_level) {
        let n = n.clamp(
            i32::from(SpeechEnhancement::MIN),
            i32::from(SpeechEnhancement::MAX),
        ) as u8;
        changes.push(PropertyChange::SpeechEnhancement(SpeechEnhancement(n)));
    }
    if let Some(on) = switch(&ht.speech_enhance_enabled) {
        changes.push(PropertyChange::SpeechEnhanceEnabled(SpeechEnhanceEnabled(
            on,
        )));
    }
    if let Some(n) = level(&ht.audio_delay) {
        let n = n.clamp(i32::from(AudioDelay::MIN), i32::from(AudioDelay::MAX)) as u8;
        changes.push(PropertyChange::AudioDelay(AudioDelay(n)));
    }
    if let Some(n) = i8_level(
        &ht.height_channel_level,
        HeightChannelLevel::MIN,
        HeightChannelLevel::MAX,
    ) {
        changes.push(PropertyChange::HeightChannelLevel(HeightChannelLevel(n)));
    }
}

/// Decode AVTransport event data
fn decode_av_transport(event: &AVTransportState) -> Vec<PropertyChange> {
    let mut changes = vec![];

    // Playback state
    if let Some(state) = &event.transport_state {
        changes.push(PropertyChange::PlaybackState(
            PlaybackState::from_transport_state(state),
        ));
    }

    // TransportStatus: OK, or why the last playback attempt failed.
    if let Some(status) = &event.transport_status {
        changes.push(PropertyChange::TransportStatus(TransportStatus::from_upnp(
            status,
        )));
    }

    // AlarmRunning and SnoozeRunning: every NOTIFY carries both, a poll
    // neither (no action returns them).
    if let Some(running) = event.alarm_running {
        changes.push(PropertyChange::AlarmRunning(AlarmRunning(running)));
    }
    if let Some(snoozed) = event.snooze_running {
        changes.push(PropertyChange::SnoozeRunning(SnoozeRunning(snoozed)));
    }

    // Position
    //
    // Only a poll carries `RelTime`; NOTIFYs never do, so an event never
    // emits a Position (the refresh worker fetches it on track and transport
    // changes, see `REFRESH_TRIGGERS`). An event's `CurrentTrackDuration`
    // goes into `CurrentTrack` instead: pairing it with the last fetched
    // position would report the old track's playhead against the new length.
    //
    // Only emit when `rel_time` actually parses. The previous `unwrap_or(0)`
    // turned an unparseable position into 0:00, which a consumer cannot tell
    // apart from a track that genuinely just started — so a garbage value
    // would visibly rewind the playhead. `track_duration` keeps its
    // `unwrap_or(0)` because "unknown duration" is a real, common state for
    // live streams and 0 is how `Position` represents it.
    if event.rel_time.is_some() {
        match parse_duration_ms(event.rel_time.as_deref()) {
            Some(position_ms) => {
                let duration_ms = parse_duration_ms(event.track_duration.as_deref()).unwrap_or(0);
                changes.push(PropertyChange::Position(Position {
                    position_ms,
                    duration_ms,
                }));
            }
            None => {
                tracing::debug!(
                    "skipping Position update: RelTime {:?} is missing or unparseable",
                    event.rel_time
                );
            }
        }
    }

    // CurrentTrack
    if event.current_track_uri.is_some() || event.track_metadata.is_some() {
        // Parse metadata if available (track_metadata is raw XML, need to parse it)
        let (title, artist, album, album_art_uri) =
            parse_track_metadata(event.track_metadata.as_deref());

        let track = CurrentTrack {
            title,
            artist,
            album,
            album_art_uri,
            // Nothing loaded sends `""`; read it as no URI, as a fetch does.
            uri: event
                .current_track_uri
                .clone()
                .filter(|uri| !uri.is_empty()),
            duration_ms: track_duration_ms(event.track_duration.as_deref()),
        };
        changes.push(PropertyChange::CurrentTrack(track));
    }

    // PlayMode
    //
    // An unrecognised mode is skipped rather than mapped to `Normal`: reporting
    // "not shuffled" for a mode we cannot read would be a confident wrong answer.
    if let Some(mode) = &event.play_mode {
        match PlayMode::from_upnp(mode) {
            Some(play_mode) => changes.push(PropertyChange::PlayMode(play_mode)),
            None => tracing::debug!("skipping PlayMode update: unrecognised mode {mode:?}"),
        }
    }

    // CrossfadeMode
    if let Some(value) = &event.crossfade_mode {
        match CrossfadeMode::from_upnp(value) {
            Some(crossfade) => changes.push(PropertyChange::CrossfadeMode(crossfade)),
            None => tracing::debug!("skipping CrossfadeMode update: unrecognised value {value:?}"),
        }
    }

    // SleepTimer
    //
    // Generation 0 means no timer, which needs no fetch. Any other generation
    // carries no remaining time; the event worker fetches it when the
    // generation moves (`REFRESH_TRIGGERS`).
    if event.sleep_timer_generation == Some(0) {
        changes.push(PropertyChange::SleepTimer(SleepTimer::off()));
    }

    // TransportActions: only present when it changed, so every one counts.
    if let Some(actions) = &event.current_transport_actions {
        changes.push(PropertyChange::TransportActions(
            TransportActions::from_upnp(actions),
        ));
    }

    // ValidPlayModes: only present when it changed. An empty list is a value.
    if let Some(modes) = &event.current_valid_play_modes {
        changes.push(PropertyChange::ValidPlayModes(ValidPlayModes::from_upnp(
            modes,
        )));
    }

    // MediaSource: the URI and its metadata arrive together, only when the
    // source changed. An empty URI is a value: nothing is loaded.
    if let Some(uri) = &event.av_transport_uri {
        let metadata = event.av_transport_uri_metadata.as_deref().unwrap_or("");
        changes.push(PropertyChange::MediaSource(MediaSource::from_upnp(
            uri, metadata,
        )));
    }

    // NextTrack: every NOTIFY carries it. An empty URI is a value: there is no
    // next track.
    if let Some(uri) = &event.next_track_uri {
        let metadata = event.next_track_metadata.as_deref().unwrap_or("");
        changes.push(PropertyChange::NextTrack(NextTrack::from_upnp(
            uri, metadata,
        )));
    }

    // QueuePosition: every NOTIFY carries CurrentTrack and NumberOfTracks, and
    // a poll reads both, so one without the other is not a position.
    if let (Some(track), Some(total)) = (event.rel_count, event.queue_length) {
        changes.push(PropertyChange::QueuePosition(QueuePosition::new(
            track, total,
        )));
    }

    changes
}

/// Decode GroupRenderingControl event data
fn decode_group_rendering_control(event: &GroupRenderingControlState) -> Vec<PropertyChange> {
    let mut changes = vec![];

    if let Some(vol) = event.group_volume {
        changes.push(PropertyChange::GroupVolume(GroupVolume(vol.min(100))));
    }

    if let Some(muted) = event.group_mute {
        changes.push(PropertyChange::GroupMute(GroupMute(muted)));
    }

    if let Some(changeable) = event.group_volume_changeable {
        changes.push(PropertyChange::GroupVolumeChangeable(
            GroupVolumeChangeable(changeable),
        ));
    }

    changes
}

/// Decode DeviceProperties event data
///
/// A NOTIFY carries neither the status light nor the button lock (the event
/// worker fetches them after every DeviceProperties event instead); only a
/// poll carries them. `MicEnabled` is the reverse: only a NOTIFY carries it,
/// since no action returns it. Every NOTIFY is a full dump, so it repeats
/// unchanged and the store's dedup keeps it from emitting again. A speaker
/// without a microphone leaves the variable out, so nothing decodes there.
fn decode_device_properties(event: &DevicePropertiesState) -> Vec<PropertyChange> {
    let mut changes = vec![];

    if let Some(on) = event.led_state {
        changes.push(PropertyChange::StatusLight(StatusLight(on)));
    }

    if let Some(locked) = event.button_lock_state {
        changes.push(PropertyChange::ButtonLock(ButtonLock(locked)));
    }

    if let Some(enabled) = event.mic_enabled {
        changes.push(PropertyChange::MicEnabled(MicEnabled(enabled)));
    }

    changes
}

/// Decode HTControl event data
///
/// Every NOTIFY carries both variables, so an unchanged one repeats and the
/// store's dedup keeps it from emitting again. A poll carries only the IR
/// repeater: no action returns `TOSLinkConnected`.
fn decode_ht_control(event: &HTControlState) -> Vec<PropertyChange> {
    let mut changes = vec![];

    if let Some(connected) = event.toslink_connected {
        changes.push(PropertyChange::OpticalConnected(OpticalConnected(
            connected,
        )));
    }

    if let Some(mode) = event.ir_repeater_state.as_deref() {
        changes.push(PropertyChange::IrRepeater(IrRepeater::from_value(mode)));
    }

    changes
}

/// Decode AudioIn event data
///
/// A first NOTIFY carries the cable and both levels; a level change carries
/// both levels alone. A poll carries only the levels: no action returns
/// `LineInConnected`. `AudioInputName` and `Icon` are left to diagnostics.
fn decode_audio_in(event: &AudioInState) -> Vec<PropertyChange> {
    let mut changes = vec![];

    if let Some(connected) = event.line_in_connected {
        changes.push(PropertyChange::LineInConnected(LineInConnected(connected)));
    }

    if let (Some(left), Some(right)) = (event.left_line_in_level, event.right_line_in_level) {
        changes.push(PropertyChange::LineInLevel(LineInLevel::new(left, right)));
    }

    changes
}

/// Decode a ZoneGroupTopology event into TopologyChanges
///
/// This extracts group information and speaker memberships from the topology event.
/// Each zone group becomes a GroupInfo, and each member gets a GroupMembership.
///
/// # Arguments
/// * `event` - The ZoneGroupTopology event to decode
///
/// # Returns
/// TopologyChanges containing all groups and speaker memberships
pub fn decode_topology_event(event: &ZoneGroupTopologyState) -> TopologyChanges {
    let mut groups = Vec::new();
    let mut memberships = Vec::new();
    let mut boot_seqs = Vec::new();
    let mut speaker_ips = Vec::new();
    let mut home_theaters = Vec::new();
    let mut invisible_members = Vec::new();
    let mut batteries = Vec::new();
    let mut room_names = Vec::new();
    let mut software_versions = Vec::new();
    let mut bonded_sets = Vec::new();
    let mut group_names = Vec::new();

    for zone_group in &event.zone_groups {
        let group_id = GroupId::new(&zone_group.id);
        let coordinator_id = SpeakerId::new(&zone_group.coordinator);
        if let Some(name) = GroupName::from_zone_group(zone_group) {
            group_names.push((coordinator_id.clone(), name));
        }

        // Collect all member IDs
        let member_ids: Vec<SpeakerId> = zone_group
            .members
            .iter()
            .map(|m| SpeakerId::new(&m.uuid))
            .collect();

        // Create GroupInfo for this zone group
        let group_info =
            GroupInfo::new(group_id.clone(), coordinator_id.clone(), member_ids.clone());
        groups.push(group_info);

        // Create GroupMembership and extract boot_seq for each member
        for member in &zone_group.members {
            let speaker_id = SpeakerId::new(&member.uuid);
            let is_coordinator = speaker_id == coordinator_id;
            let membership = GroupMembership::new(group_id.clone(), is_coordinator);
            memberships.push((speaker_id.clone(), membership));
            boot_seqs.push((speaker_id.clone(), member.boot_seq));
            if member.invisible == "1" {
                invisible_members.push(speaker_id.clone());
            }
            if let Some(battery) = Battery::from_more_info(&member.more_info) {
                batteries.push((speaker_id.clone(), battery));
            }
            room_names.push((speaker_id.clone(), RoomName::new(&member.zone_name)));
            if !member.software_version.is_empty() {
                software_versions.push((
                    speaker_id.clone(),
                    SoftwareVersion::new(&member.software_version),
                ));
            }
            bonded_sets.push((
                speaker_id.clone(),
                BondedSet::from_channel_maps(&member.ht_sat_chan_map_set, &member.channel_map_set),
            ));

            if let Some(ip) = extract_ip_from_location(&member.location) {
                speaker_ips.push((speaker_id, ip));
            }

            let mut bonded = Vec::new();
            for sat in &member.satellites {
                if sat.invisible == "1" {
                    let sat_id = SpeakerId::new(&sat.uuid);
                    if let Some(ip) = extract_ip_from_location(&sat.location) {
                        speaker_ips.push((sat_id.clone(), ip));
                    }
                    // Each satellite's map lists the main and itself, so its
                    // own entry gives its role.
                    let channels = channels_for(&sat.ht_sat_chan_map_set, &sat.uuid).unwrap_or("");
                    bonded.push(SatelliteMember::new(
                        sat_id,
                        SatelliteRole::from_channels(channels),
                    ));
                }
            }
            if !bonded.is_empty() {
                bonded.sort_by(|a, b| a.role.cmp(&b.role));
                home_theaters.push((SpeakerId::new(&member.uuid), bonded));
            }
        }
    }

    TopologyChanges {
        groups,
        memberships,
        boot_seqs,
        speaker_ips,
        home_theaters,
        invisible_members,
        batteries,
        room_names,
        software_versions,
        bonded_sets,
        group_names,
        software_update: event
            .available_software_update
            .as_deref()
            .map(SoftwareUpdate::from_upnp),
    }
}

/// Extract the device IP from a topology `location` URL.
///
/// Topology members are addressed as `http://<ip>:1400/xml/device_description.xml`.
/// Parsing with `url::Url` rather than splitting on `"http://"`, `'/'` and `':'`
/// keeps two cases correct that hand-splitting got wrong: an IPv6 literal is
/// bracketed (`http://[fe80::1]:1400/...`), so splitting on `':'` truncated it to
/// `"[fe80"` and yielded `None`; and userinfo or a port-less host shifted the
/// segment the naive split picked. `Url::parse` also rejects a scheme-less string
/// as a relative URL, preserving the previous `strip_prefix` behaviour of
/// returning `None` for `"192.168.1.1:1400/xml"`. A hostname that is not a
/// literal address still returns `None`: this is a cache key, not a resolver.
fn extract_ip_from_location(location: &str) -> Option<IpAddr> {
    match Url::parse(location).ok()?.host()? {
        Host::Ipv4(ip) => Some(IpAddr::V4(ip)),
        Host::Ipv6(ip) => Some(IpAddr::V6(ip)),
        Host::Domain(_) => None,
    }
}

/// A track's length from `CurrentTrackDuration` or `TrackDuration`: `None`
/// for `""` and `NOT_IMPLEMENTED` (streams, Spotify Connect, a group member)
/// and for `0:00:00` (nothing loaded).
fn track_duration_ms(duration: Option<&str>) -> Option<u64> {
    parse_duration_ms(duration).filter(|&ms| ms > 0)
}

/// Parse duration string (HH:MM:SS or H:MM:SS) to milliseconds
pub(crate) fn parse_duration_ms(duration: Option<&str>) -> Option<u64> {
    let d = duration?;

    // Handle NOT_IMPLEMENTED or empty strings
    if d.is_empty() || d == "NOT_IMPLEMENTED" {
        return None;
    }

    let parts: Vec<&str> = d.split(':').collect();
    if parts.len() != 3 {
        return None;
    }

    let hours: u64 = parts[0].parse().ok()?;
    let minutes: u64 = parts[1].parse().ok()?;

    // Handle potential milliseconds in seconds part (HH:MM:SS.mmm)
    let seconds_parts: Vec<&str> = parts[2].split('.').collect();
    let seconds: u64 = seconds_parts[0].parse().ok()?;
    let millis: u64 = seconds_parts
        .get(1)
        .and_then(|m| m.parse().ok())
        .unwrap_or(0);

    // Checked arithmetic throughout: the components come straight off the wire,
    // so a device (or a forged event) can supply values near `u64::MAX` that
    // overflow the multiply. Unchecked math panics in debug and silently wraps
    // to a nonsense position in release; `None` correctly means "unparseable".
    hours
        .checked_mul(3600)?
        .checked_add(minutes.checked_mul(60)?)?
        .checked_add(seconds)?
        .checked_mul(1000)?
        .checked_add(millis)
}

/// The one DIDL-Lite `<item>` a track's metadata carries.
///
/// Field names are the element **local** names. UPnP sends `dc:title`,
/// `upnp:album`, `upnp:albumArtURI` and `r:albumArtist`, but quick-xml's serde
/// deserializer resolves prefixes for us and matches on the local name only, so
/// `rename = "dc:title"` could never match. Unknown siblings (`res`,
/// `upnp:class`, `r:streamContent`, ...) are ignored by serde.
#[derive(Debug, Deserialize)]
struct DidlItem {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    creator: Option<String>,
    #[serde(rename = "albumArtist", default)]
    album_artist: Option<String>,
    #[serde(default)]
    album: Option<String>,
    #[serde(rename = "albumArtURI", default)]
    album_art_uri: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DidlLite {
    #[serde(rename = "item", default)]
    items: Vec<DidlItem>,
}

/// Parse DIDL-Lite track metadata into `(title, artist, album, album_art_uri)`.
///
/// Infallible by contract: `sonos-sdk` destructures the tuple directly
/// (`sonos-sdk/src/property/handles.rs`), and a track whose metadata will not
/// parse must read as "unknown track", never as an error or a panic. Absent,
/// empty and `NOT_IMPLEMENTED` input all yield all-`None`, as does any parse
/// failure.
pub fn parse_track_metadata(
    metadata: Option<&str>,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let xml = match metadata {
        Some(m) if !m.is_empty() && m != "NOT_IMPLEMENTED" => m,
        _ => return (None, None, None, None),
    };

    // Strict parse first: valid DIDL is the common case and costs no allocation.
    // quick-xml unescapes text as it deserializes, and `unescape` rejects any
    // entity it does not know (`UnrecognizedSymbol`). Real DIDL from streaming
    // services carries bare `&` in titles and occasional HTML entities, which
    // the previous `.replace()` chain tolerated by simply leaving them alone. A
    // strict-only parse would therefore blank out tracks that render fine today,
    // so a failed parse retries against a copy whose stray ampersands have been
    // escaped -- turning `&` into `&amp;` and an unknown `&nbsp;` into the
    // literal text `&nbsp;`, exactly the old lenient outcome. Only if that also
    // fails (malformed markup, not just a bad entity) is the whole item dropped.
    let didl = match quick_xml::de::from_str::<DidlLite>(xml) {
        Ok(didl) => didl,
        Err(strict_err) => {
            let repaired = escape_stray_ampersands(xml);
            match quick_xml::de::from_str::<DidlLite>(&repaired) {
                Ok(didl) => didl,
                Err(err) => {
                    tracing::debug!(
                        "failed to parse DIDL-Lite track metadata: {strict_err}; \
                         retry with escaped ampersands also failed: {err}"
                    );
                    return (None, None, None, None);
                }
            }
        }
    };

    let Some(item) = didl.items.into_iter().next() else {
        return (None, None, None, None);
    };

    // `dc:creator` is authoritative; `r:albumArtist` is the fallback Sonos
    // supplies for library tracks that carry no creator.
    let artist = nonempty(item.creator).or_else(|| nonempty(item.album_artist));

    (
        nonempty(item.title),
        artist,
        nonempty(item.album),
        nonempty(item.album_art_uri),
    )
}

/// An element present but empty reads as absent, matching the previous behavior.
fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

/// Escape every `&` that does not already begin a well-formed character
/// reference, so a single bad entity cannot fail the whole document.
fn escape_stray_ampersands(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() + 16);
    let mut rest = xml;

    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        match character_reference_len(tail) {
            Some(len) => {
                out.push_str(&tail[..len]);
                rest = &tail[len..];
            }
            None => {
                out.push_str("&amp;");
                rest = &tail[1..];
            }
        }
    }

    out.push_str(rest);
    out
}

/// Length of the character reference at the start of `tail`, if it is one
/// quick-xml will accept: a predefined entity or a numeric reference naming a
/// real code point. Everything else is a stray `&`.
fn character_reference_len(tail: &str) -> Option<usize> {
    for named in ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"] {
        if tail.starts_with(named) {
            return Some(named.len());
        }
    }

    let body = tail.strip_prefix("&#")?;
    let (digits, radix) = match body.strip_prefix(['x', 'X']) {
        Some(hex) => (hex, 16),
        None => (body, 10),
    };
    let end = digits.find(';')?;
    let number = &digits[..end];
    if number.is_empty() {
        return None;
    }
    let code = u32::from_str_radix(number, radix).ok()?;
    char::from_u32(code)?;

    // "&#" or "&#x", then the digits and the ';'.
    Some(tail.len() - digits.len() + end + 1)
}

/// A poll and a NOTIFY of the same state must decode alike: otherwise a
/// speaker that falls back to polling reports other values, and each switch
/// between the two emits changes that nothing caused. Each fixture is a
/// speaker's first AVTransport NOTIFY and what its poll's actions answered
/// moments later, live on 2026-12-09 (ids and titles anonymized).
#[cfg(test)]
mod av_transport_parity {
    use super::*;
    use crate::property::Property;
    use sonos_api::services::av_transport::state::from_responses;
    use sonos_api::services::av_transport::{
        AVTransportEvent, GetCrossfadeModeResponse, GetCurrentTransportActionsResponse,
        GetMediaInfoResponse, GetPositionInfoResponse, GetRemainingSleepTimerDurationResponse,
        GetTransportInfoResponse, GetTransportSettingsResponse,
    };

    /// Carried by both: each must decode the same from either.
    const SHARED: &[&str] = &[
        PlaybackState::KEY,
        TransportStatus::KEY,
        CurrentTrack::KEY,
        PlayMode::KEY,
        CrossfadeMode::KEY,
        SleepTimer::KEY,
        TransportActions::KEY,
        MediaSource::KEY,
        QueuePosition::KEY,
    ];
    /// No action returns these, so a poll leaves the evented value standing.
    const EVENT_ONLY: &[&str] = &[
        AlarmRunning::KEY,
        SnoozeRunning::KEY,
        ValidPlayModes::KEY,
        NextTrack::KEY,
    ];
    /// No NOTIFY carries `RelTime`; the refresh worker fetches it instead.
    const POLL_ONLY: &[&str] = &[Position::KEY];

    /// The parts of a poll's answers that differ between the fixtures.
    struct Polled {
        transport_state: &'static str,
        track: u32,
        track_duration: &'static str,
        track_uri: &'static str,
        /// `GetPositionInfo`'s `TrackMetaData`; `None` when it answered the
        /// NOTIFY's `CurrentTrackMetaData`.
        track_metadata: Option<&'static str>,
        nr_tracks: u32,
        transport_actions: &'static str,
    }

    fn evented(notify: &str) -> AVTransportState {
        AVTransportEvent::from_xml(notify).unwrap().into_state()
    }

    /// `GetMediaInfo` answered the NOTIFY's `AVTransportURI` and its metadata
    /// in every fixture, so those are taken from `event`.
    fn polled(event: &AVTransportState, p: Polled) -> AVTransportState {
        let event_metadata = |field: &Option<String>| field.clone().unwrap_or_default();
        from_responses(
            GetTransportInfoResponse {
                current_transport_state: p.transport_state.to_string(),
                current_transport_status: "OK".to_string(),
                current_speed: "1".to_string(),
            },
            Some(GetPositionInfoResponse {
                track: p.track,
                track_duration: p.track_duration.to_string(),
                track_meta_data: p
                    .track_metadata
                    .map_or_else(|| event_metadata(&event.track_metadata), str::to_string),
                track_uri: p.track_uri.to_string(),
                rel_time: "0:00:00".to_string(),
                abs_time: "NOT_IMPLEMENTED".to_string(),
                rel_count: i32::MAX,
                abs_count: i32::MAX,
            }),
            Some(GetTransportSettingsResponse {
                play_mode: "NORMAL".to_string(),
                rec_quality_mode: "NOT_IMPLEMENTED".to_string(),
            }),
            Some(GetCrossfadeModeResponse {
                crossfade_mode: "0".to_string(),
            }),
            Some(GetMediaInfoResponse {
                nr_tracks: p.nr_tracks,
                media_duration: "NOT_IMPLEMENTED".to_string(),
                current_uri: event_metadata(&event.av_transport_uri),
                current_uri_meta_data: event_metadata(&event.av_transport_uri_metadata),
                next_uri: String::new(),
                next_uri_meta_data: String::new(),
                play_medium: "NETWORK".to_string(),
                record_medium: "NOT_IMPLEMENTED".to_string(),
                write_status: "NOT_IMPLEMENTED".to_string(),
            }),
            Some(GetRemainingSleepTimerDurationResponse {
                remaining_sleep_timer_duration: String::new(),
                current_sleep_timer_generation: 0,
            }),
            Some(GetCurrentTransportActionsResponse {
                actions: p.transport_actions.to_string(),
            }),
        )
    }

    /// `(name, evented, polled)` for each speaker.
    fn fixtures() -> Vec<(&'static str, AVTransportState, AVTransportState)> {
        // Bedroom playing a Spotify Connect podcast: `TrackURI` names the
        // source and `Track` is 0, where the NOTIFY names the episode and
        // says track 1 of 1.
        let playing = evented(include_str!(
            "fixtures/av_transport/spotify_connect_playing.xml"
        ));
        let playing_poll = polled(
            &playing,
            Polled {
                transport_state: "PLAYING",
                track: 0,
                track_duration: "0:26:09",
                track_uri:
                    "x-sonos-vli:RINCON_001122AABB0301400:2,spotify:00000000000000000000000000000001",
                track_metadata: None,
                nr_tracks: 1,
                transport_actions: "Set, Stop, Pause, Play, X_DLNA_SeekTime, X_DLNA_SeekTrackNr",
            },
        );
        // The Roam paused on Spotify Connect: the NOTIFY's title is a single
        // space, and `GetPositionInfo` has no metadata or duration at all.
        let paused = evented(include_str!(
            "fixtures/av_transport/spotify_connect_paused.xml"
        ));
        let paused_poll = polled(
            &paused,
            Polled {
                transport_state: "PAUSED_PLAYBACK",
                track: 1,
                track_duration: "NOT_IMPLEMENTED",
                track_uri:
                    "x-sonos-vli:RINCON_001122AABB0601400:2,spotify:00000000000000000000000000000002",
                track_metadata: Some("NOT_IMPLEMENTED"),
                nr_tracks: 1,
                transport_actions: "Set, Stop, Play",
            },
        );
        // Basement with nothing loaded.
        let empty = evented(include_str!("fixtures/av_transport/nothing_loaded.xml"));
        let empty_poll = polled(
            &empty,
            Polled {
                transport_state: "STOPPED",
                track: 0,
                track_duration: "0:00:00",
                track_uri: "",
                track_metadata: None,
                nr_tracks: 0,
                transport_actions: "Set",
            },
        );
        vec![
            ("spotify connect playing", playing, playing_poll),
            ("spotify connect paused", paused, paused_poll),
            ("nothing loaded", empty, empty_poll),
        ]
    }

    fn with_key<'a>(changes: &'a [PropertyChange], key: &str) -> Vec<&'a PropertyChange> {
        changes.iter().filter(|c| c.key() == key).collect()
    }

    #[test]
    fn test_polled_and_evented_av_transport_decode_alike() {
        for (name, evented, polled) in fixtures() {
            let evented = decode_av_transport(&evented);
            let polled = decode_av_transport(&polled);
            for key in SHARED {
                let from_event = with_key(&evented, key);
                assert!(!from_event.is_empty(), "{name}: the NOTIFY gave no {key}");
                assert_eq!(from_event, with_key(&polled, key), "{name}: {key}");
            }
            for change in &evented {
                let key = change.key();
                assert!(
                    SHARED.contains(&key) || EVENT_ONLY.contains(&key),
                    "{name}: {key} from a NOTIFY is neither shared nor event-only"
                );
            }
            for change in &polled {
                let key = change.key();
                assert!(
                    SHARED.contains(&key) || POLL_ONLY.contains(&key),
                    "{name}: {key} from a poll is neither shared nor poll-only"
                );
            }
        }
    }

    #[test]
    fn test_nothing_loaded_decodes_no_track_uri() {
        // `CurrentTrackURI` is `""`; a fetch of `CurrentTrack` reads that as
        // no URI, so the NOTIFY must too.
        let changes = decode_av_transport(&evented(include_str!(
            "fixtures/av_transport/nothing_loaded.xml"
        )));
        let Some(PropertyChange::CurrentTrack(track)) =
            with_key(&changes, CurrentTrack::KEY).first().copied()
        else {
            panic!("no CurrentTrack");
        };
        assert_eq!(track.uri, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::property::{ChargingState, PlaybackSource};

    #[test]
    fn test_parse_duration_ms() {
        assert_eq!(parse_duration_ms(Some("0:00:00")), Some(0));
        assert_eq!(parse_duration_ms(Some("0:01:00")), Some(60_000));
        assert_eq!(parse_duration_ms(Some("1:00:00")), Some(3_600_000));
        assert_eq!(parse_duration_ms(Some("0:03:45")), Some(225_000));
        assert_eq!(parse_duration_ms(Some("0:03:45.500")), Some(225_500));
        assert_eq!(parse_duration_ms(Some("NOT_IMPLEMENTED")), None);
        assert_eq!(parse_duration_ms(None), None);
        assert_eq!(parse_duration_ms(Some("")), None);
    }

    #[test]
    fn test_parse_duration_ms_overflow_returns_none() {
        // Components near u64::MAX overflow the seconds→millis multiply.
        // Unchecked arithmetic would panic in debug and wrap in release.
        assert_eq!(parse_duration_ms(Some("18446744073709551615:00:00")), None);
        assert_eq!(parse_duration_ms(Some("0:0:18446744073709551615")), None);
    }

    #[test]
    fn test_decode_av_transport_skips_position_when_rel_time_garbage() {
        // Garbage RelTime must not silently become position 0:00, which is
        // indistinguishable from a track that just started.
        let mut event = AVTransportState::default();
        event.track_duration = Some("0:03:45".to_string());
        event.rel_time = Some("garbage".to_string());

        let changes = decode_av_transport(&event);

        assert!(
            !changes
                .iter()
                .any(|c| matches!(c, PropertyChange::Position(_))),
            "expected no Position change, got {changes:?}"
        );
    }

    #[test]
    fn test_decode_av_transport_track_duration_goes_into_current_track() {
        // Shaped like Bedroom's NOTIFY after a seek to its second queue track.
        // A NOTIFY never carries RelTime, so its duration must not surface
        // as a Position (the old track's playhead against the new length).
        let event = |duration: &str| {
            let mut event = AVTransportState::default();
            event.current_track_uri = Some("x-sonos-spotify:spotify%3atrack%3a2SHj".into());
            event.track_duration = Some(duration.into());
            decode_av_transport(&event)
        };
        let duration = |changes: &[PropertyChange]| match changes {
            [PropertyChange::CurrentTrack(track)] => track.duration_ms,
            _ => panic!("expected only a CurrentTrack, got {changes:?}"),
        };

        assert_eq!(duration(&event("0:03:12")), Some(192_000));
        // Spotify Connect and group members send "", nothing loaded 0:00:00.
        assert_eq!(duration(&event("")), None);
        assert_eq!(duration(&event("NOT_IMPLEMENTED")), None);
        assert_eq!(duration(&event("0:00:00")), None);
    }

    #[test]
    fn test_parse_track_metadata_tolerates_bad_entities() {
        // A bare `&` and an unknown entity are both rejected by a strict XML
        // parse, but real streaming-service DIDL contains them. They must not
        // blank out the rest of an otherwise-good item, or panic.
        let xml = r#"<DIDL-Lite><item><dc:title>Rock & Roll&nbsp;Star</dc:title><dc:creator>Oasis</dc:creator></item></DIDL-Lite>"#;

        let (title, artist, album, art) = parse_track_metadata(Some(xml));

        assert_eq!(title, Some("Rock & Roll&nbsp;Star".to_string()));
        assert_eq!(artist, Some("Oasis".to_string()));
        assert_eq!((album, art), (None, None));

        // Markup that is broken rather than merely badly escaped degrades to
        // all-None instead of propagating an error.
        assert_eq!(
            parse_track_metadata(Some("<DIDL-Lite><item><dc:title>Unclosed")),
            (None, None, None, None)
        );
    }

    #[test]
    fn test_parse_track_metadata_decodes_double_escaped_entity() {
        // `&amp;apos;` is an escaped `&` followed by the text `apos;`, so it
        // decodes to the literal `&apos;`. The old `.replace()` chain ran
        // `&amp;` before `&apos;` and collapsed this to `'`.
        let xml =
            r#"<DIDL-Lite><item><dc:title>&amp;apos;Round Midnight</dc:title></item></DIDL-Lite>"#;

        let (title, ..) = parse_track_metadata(Some(xml));

        assert_eq!(title, Some("&apos;Round Midnight".to_string()));
    }

    #[test]
    fn test_extract_ip_from_location_valid() {
        let ip = extract_ip_from_location("http://192.168.4.200:1400/xml/device_description.xml");
        assert_eq!(ip, Some("192.168.4.200".parse().unwrap()));
    }

    #[test]
    fn test_extract_ip_from_location_no_path() {
        let ip = extract_ip_from_location("http://10.0.0.1:1400");
        assert_eq!(ip, Some("10.0.0.1".parse().unwrap()));
    }

    #[test]
    fn test_extract_ip_from_location_missing_prefix() {
        assert_eq!(extract_ip_from_location("192.168.1.1:1400/xml"), None);
    }

    #[test]
    fn test_extract_ip_from_location_empty() {
        assert_eq!(extract_ip_from_location(""), None);
    }

    #[test]
    fn test_extract_ip_from_location_malformed() {
        assert_eq!(extract_ip_from_location("http://not-an-ip:1400/xml"), None);
    }

    #[test]
    fn test_decode_topology_extracts_ips_and_satellites() {
        use sonos_api::services::zone_group_topology::events::{
            SatelliteInfo, ZoneGroupInfo, ZoneGroupMemberInfo,
        };
        use sonos_api::services::zone_group_topology::state::ZoneGroupTopologyState;

        let mut satellite = SatelliteInfo::new(
            "RINCON_SAT",
            "http://192.168.4.101:1400/xml/device_description.xml",
            "Living Room",
        );
        satellite.invisible = "1".to_string();
        let mut main = ZoneGroupMemberInfo::new(
            "RINCON_MAIN",
            "http://192.168.4.100:1400/xml/device_description.xml",
            "Living Room",
        );
        main.software_version = "56.0".to_string();
        main.boot_seq = 42;
        main.satellites = vec![satellite];
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_MAIN",
            "RINCON_MAIN:1",
            vec![main],
        )]);

        let changes = decode_topology_event(&event);

        assert_eq!(changes.speaker_ips.len(), 2);
        assert_eq!(
            changes.speaker_ips[0],
            (
                SpeakerId::new("RINCON_MAIN"),
                "192.168.4.100".parse().unwrap()
            )
        );
        assert_eq!(
            changes.speaker_ips[1],
            (
                SpeakerId::new("RINCON_SAT"),
                "192.168.4.101".parse().unwrap()
            )
        );

        // No channel map: the satellite is still recorded, with an unknown role.
        assert_eq!(
            changes.home_theaters,
            vec![(
                SpeakerId::new("RINCON_MAIN"),
                vec![SatelliteMember::new(
                    SpeakerId::new("RINCON_SAT"),
                    SatelliteRole::Other(String::new())
                )]
            )]
        );
    }

    /// A one-group topology whose main speaker has `satellites` as
    /// `(uuid, HTSatChanMapSet)` pairs.
    fn home_theater_topology(main: &str, satellites: &[(&str, &str)]) -> ZoneGroupTopologyState {
        use sonos_api::services::zone_group_topology::events::{
            SatelliteInfo, ZoneGroupInfo, ZoneGroupMemberInfo,
        };

        let mut member = ZoneGroupMemberInfo::new(
            main,
            "http://192.168.5.62:1400/xml/device_description.xml",
            "Basement",
        );
        member.software_version = "86.2-70230".to_string();
        member.boot_seq = 1;
        member.satellites = satellites
            .iter()
            .map(|(uuid, map)| {
                let mut satellite = SatelliteInfo::new(*uuid, "", "Basement");
                satellite.ht_sat_chan_map_set = map.to_string();
                satellite.invisible = "1".to_string();
                satellite
            })
            .collect();
        ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            main,
            format!("{main}:1"),
            vec![member],
        )])
    }

    /// Basement's live topology: a Playbar with two Sonos One surrounds. Each
    /// satellite's map lists only the main and itself.
    #[test]
    fn test_decode_topology_reads_satellite_roles() {
        let event = home_theater_topology(
            "RINCON_5CAAFDAE58BD01400",
            &[
                (
                    "RINCON_7828CAFB9D9C01400",
                    "RINCON_5CAAFDAE58BD01400:LF,RF;RINCON_7828CAFB9D9C01400:RR",
                ),
                (
                    "RINCON_7828CA128F0001400",
                    "RINCON_5CAAFDAE58BD01400:LF,RF;RINCON_7828CA128F0001400:LR",
                ),
            ],
        );

        let changes = decode_topology_event(&event);

        // Listed right surround first; sorted to left, right.
        assert_eq!(
            changes.home_theaters,
            vec![(
                SpeakerId::new("RINCON_5CAAFDAE58BD01400"),
                vec![
                    SatelliteMember::new(
                        SpeakerId::new("RINCON_7828CA128F0001400"),
                        SatelliteRole::LeftSurround
                    ),
                    SatelliteMember::new(
                        SpeakerId::new("RINCON_7828CAFB9D9C01400"),
                        SatelliteRole::RightSurround
                    ),
                ]
            )]
        );
    }

    #[test]
    fn test_decode_topology_orders_surrounds_before_sub() {
        let full = "RINCON_M:LF,RF;RINCON_SUB:SW;RINCON_L:LR;RINCON_R:RR";
        let event = home_theater_topology(
            "RINCON_M",
            &[("RINCON_SUB", full), ("RINCON_R", full), ("RINCON_L", full)],
        );

        let changes = decode_topology_event(&event);
        let roles: Vec<SatelliteRole> = changes.home_theaters[0]
            .1
            .iter()
            .map(|s| s.role.clone())
            .collect();
        assert_eq!(
            roles,
            vec![
                SatelliteRole::LeftSurround,
                SatelliteRole::RightSurround,
                SatelliteRole::Sub
            ]
        );
    }

    #[test]
    fn test_decode_topology_without_satellites_has_no_home_theaters() {
        let event = home_theater_topology("RINCON_M", &[]);
        assert!(decode_topology_event(&event).home_theaters.is_empty());
    }

    #[test]
    fn test_decode_home_theater_settings() {
        let some = |v: &str| Some(v.to_string());
        let mut ht = HomeTheaterState::default();
        ht.sub_enabled = some("1");
        ht.sub_gain = some("-2");
        ht.surround_enabled = some("0");
        ht.surround_level = some("8");
        ht.music_surround_level = some("99"); // out of range: clamped
        ht.surround_mode = some("1");
        ht.night_mode = some("0");
        ht.dialog_level = some("3");
        ht.speech_enhance_enabled = some("1");
        ht.audio_delay = some("3");
        ht.height_channel_level = some("-12"); // out of range: clamped
        let mut changes = vec![];
        decode_home_theater(&ht, &mut changes);

        let debug: Vec<String> = changes.iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(
            debug,
            vec![
                "SubEnabled(SubEnabled(true))",
                "SubLevel(SubLevel(-2))",
                "SurroundEnabled(SurroundEnabled(false))",
                "SurroundLevel(SurroundLevel(8))",
                "MusicSurroundLevel(MusicSurroundLevel(15))",
                "SurroundMode(Full)",
                "NightMode(NightMode(false))",
                "SpeechEnhancement(SpeechEnhancement(3))",
                "SpeechEnhanceEnabled(SpeechEnhanceEnabled(true))",
                "AudioDelay(AudioDelay(3))",
                "HeightChannelLevel(HeightChannelLevel(-10))",
            ]
        );
    }

    #[test]
    fn test_decode_home_theater_skips_absent_and_garbled_values() {
        let mut ht = HomeTheaterState::default();
        ht.sub_gain = Some("loud".to_string());
        ht.surround_mode = Some("7".to_string());
        ht.night_mode = Some("1".to_string());
        let mut changes = vec![];
        decode_home_theater(&ht, &mut changes);
        assert_eq!(changes.len(), 1);
        assert!(matches!(
            changes[0],
            PropertyChange::NightMode(NightMode(true))
        ));
    }

    #[test]
    fn test_decode_rendering_control() {
        let mut event = RenderingControlState::default();
        event.master_volume = Some("50".to_string());
        event.master_mute = Some("0".to_string());
        event.bass = Some("5".to_string());
        event.treble = Some("-3".to_string());
        event.loudness = Some("1".to_string());

        let changes = decode_rendering_control(&event);

        assert_eq!(changes.len(), 5);

        // Check volume
        if let PropertyChange::Volume(v) = &changes[0] {
            assert_eq!(v.0, 50);
        } else {
            panic!("Expected Volume change");
        }

        // Check mute
        if let PropertyChange::Mute(m) = &changes[1] {
            assert!(!m.0);
        } else {
            panic!("Expected Mute change");
        }
    }

    #[test]
    fn test_decode_rendering_control_trueplay() {
        let mut event = RenderingControlState::default();
        event.sonar_enabled = Some("0".to_string());
        event.sonar_calibration_available = Some("1".to_string());
        assert_eq!(
            decode_rendering_control(&event),
            [
                PropertyChange::Trueplay(Trueplay(false)),
                PropertyChange::TrueplayAvailable(TrueplayAvailable(true)),
            ]
        );

        // A NOTIFY carrying only SonarEnabled still updates it.
        event.sonar_enabled = Some("1".to_string());
        event.sonar_calibration_available = None;
        assert_eq!(
            decode_rendering_control(&event),
            [PropertyChange::Trueplay(Trueplay(true))]
        );
    }

    #[test]
    fn test_decode_rendering_control_output_fixed() {
        let decode = |val: &str| {
            let mut event = RenderingControlState::default();
            event.output_fixed = Some(val.to_string());
            decode_rendering_control(&event)
        };
        assert!(matches!(
            decode("1")[..],
            [PropertyChange::OutputFixed(OutputFixed(true))]
        ));
        assert!(matches!(
            decode("0")[..],
            [PropertyChange::OutputFixed(OutputFixed(false))]
        ));
    }

    #[test]
    fn test_decode_device_properties_poll_carries_light_and_lock() {
        let mut polled = DevicePropertiesState::default();
        polled.led_state = Some(true);
        polled.button_lock_state = Some(false);
        assert!(matches!(
            decode_device_properties(&polled)[..],
            [
                PropertyChange::StatusLight(StatusLight(true)),
                PropertyChange::ButtonLock(ButtonLock(false))
            ]
        ));

        let mut notified = DevicePropertiesState::default();
        notified.zone_name = Some("Basement".to_string());
        assert!(decode_device_properties(&notified).is_empty());
    }

    #[test]
    fn test_decode_ht_control_notify_and_poll() {
        let mut notified = HTControlState::default();
        notified.toslink_connected = Some(true);
        notified.ir_repeater_state = Some("Disabled".to_string());
        assert!(matches!(
            decode_ht_control(&notified)[..],
            [
                PropertyChange::OpticalConnected(OpticalConnected(true)),
                PropertyChange::IrRepeater(IrRepeater::Disabled)
            ]
        ));

        // A poll has no TOSLinkConnected.
        let mut polled = HTControlState::default();
        polled.ir_repeater_state = Some("Off".to_string());
        assert!(matches!(
            decode_ht_control(&polled)[..],
            [PropertyChange::IrRepeater(IrRepeater::Off)]
        ));
    }

    #[test]
    fn test_decode_audio_in_notify_and_poll() {
        let mut notified = AudioInState::default();
        notified.line_in_connected = Some(true);
        notified.left_line_in_level = Some(2);
        notified.right_line_in_level = Some(3);
        assert_eq!(
            decode_audio_in(&notified),
            [
                PropertyChange::LineInConnected(LineInConnected(true)),
                PropertyChange::LineInLevel(LineInLevel::new(2, 3)),
            ]
        );

        // A poll has no LineInConnected.
        let mut polled = AudioInState::default();
        polled.left_line_in_level = Some(1);
        polled.right_line_in_level = Some(1);
        assert_eq!(
            decode_audio_in(&polled),
            [PropertyChange::LineInLevel(LineInLevel::new(1, 1))]
        );
    }

    #[test]
    fn test_decode_rendering_control_balance_from_lf_rf() {
        let mut event = RenderingControlState::default();
        event.lf_volume = Some("0".to_string());
        event.rf_volume = Some("100".to_string());

        let changes = decode_rendering_control(&event);

        assert!(matches!(
            changes[..],
            [PropertyChange::Balance(Balance {
                left: 0,
                right: 100
            })]
        ));
    }

    #[test]
    fn test_decode_rendering_control_skips_balance_without_both_sides() {
        let mut event = RenderingControlState::default();
        event.lf_volume = Some("98".to_string());
        assert!(decode_rendering_control(&event).is_empty());

        event.rf_volume = Some("loud".to_string());
        assert!(decode_rendering_control(&event).is_empty());
    }

    #[test]
    fn test_decode_av_transport() {
        let mut event = AVTransportState::default();
        event.transport_state = Some("PLAYING".to_string());
        event.current_track_uri = Some("x-sonos-spotify:track123".to_string());
        event.track_duration = Some("0:03:45".to_string());
        event.rel_time = Some("0:01:30".to_string());

        let changes = decode_av_transport(&event);

        assert!(changes.len() >= 2);

        // Check playback state
        if let PropertyChange::PlaybackState(ps) = &changes[0] {
            assert_eq!(*ps, PlaybackState::Playing);
        } else {
            panic!("Expected PlaybackState change");
        }
    }

    #[test]
    fn test_decode_av_transport_play_mode() {
        let event = |mode: &str| {
            let mut event = AVTransportState::default();
            event.play_mode = Some(mode.to_string());
            event
        };

        let changes = decode_av_transport(&event("SHUFFLE_NOREPEAT"));
        assert!(
            matches!(
                changes.as_slice(),
                [PropertyChange::PlayMode(PlayMode::ShuffleNoRepeat)]
            ),
            "got {changes:?}"
        );

        // An unknown mode is dropped, not reported as Normal.
        assert!(decode_av_transport(&event("PARTY_MODE")).is_empty());
    }

    #[test]
    fn test_decode_av_transport_crossfade_mode() {
        let mut event = AVTransportState::default();
        event.crossfade_mode = Some("1".to_string());

        let changes = decode_av_transport(&event);
        assert!(
            matches!(
                changes.as_slice(),
                [PropertyChange::CrossfadeMode(CrossfadeMode(true))]
            ),
            "got {changes:?}"
        );
    }

    #[test]
    fn test_decode_av_transport_transport_actions() {
        let mut event = AVTransportState::default();
        event.current_transport_actions = Some("Set, Stop, Play".to_string());

        let changes = decode_av_transport(&event);
        assert!(
            matches!(
                changes.as_slice(),
                [PropertyChange::TransportActions(actions)]
                    if actions.can_play() && !actions.can_pause()
            ),
            "got {changes:?}"
        );
    }

    #[test]
    fn test_decode_av_transport_transport_status() {
        let mut event = AVTransportState::default();
        event.transport_status = Some("ERROR_OCCURRED".to_string());

        assert_eq!(
            decode_av_transport(&event),
            vec![PropertyChange::TransportStatus(
                TransportStatus::ErrorOccurred
            )]
        );
    }

    #[test]
    fn test_decode_av_transport_alarm_and_snooze_running() {
        let mut event = AVTransportState::default();
        event.alarm_running = Some(true);
        event.snooze_running = Some(false);

        assert_eq!(
            decode_av_transport(&event),
            vec![
                PropertyChange::AlarmRunning(AlarmRunning(true)),
                PropertyChange::SnoozeRunning(SnoozeRunning(false)),
            ]
        );
    }

    #[test]
    fn test_decode_av_transport_valid_play_modes() {
        let mut event = AVTransportState::default();
        event.current_valid_play_modes = Some(String::new());

        let changes = decode_av_transport(&event);
        assert!(
            matches!(
                changes.as_slice(),
                [PropertyChange::ValidPlayModes(modes)] if modes.iter().next().is_none()
            ),
            "got {changes:?}"
        );
    }

    #[test]
    fn test_decode_av_transport_media_source() {
        let mut event = AVTransportState::default();
        event.av_transport_uri = Some("x-sonos-vli:RINCON_C43875CA135801400:2,spotify:f72f".into());
        event.av_transport_uri_metadata = Some(
            "<DIDL-Lite><item id=\"spotify\"><dc:title>Spotify</dc:title></item></DIDL-Lite>"
                .into(),
        );

        let changes = decode_av_transport(&event);
        assert!(
            matches!(
                changes.as_slice(),
                [PropertyChange::MediaSource(source)]
                    if source.source() == Some(PlaybackSource::VirtualLineIn)
                        && source.title.as_deref() == Some("Spotify")
            ),
            "got {changes:?}"
        );
    }

    #[test]
    fn test_decode_av_transport_next_track() {
        // Shaped like Bedroom's first NOTIFY while it played the queue.
        let mut event = AVTransportState::default();
        event.next_track_uri = Some("x-sonos-spotify:spotify%3atrack%3a1oEq?sid=12".into());
        event.next_track_metadata = Some(
            "<DIDL-Lite><item id=\"-1\"><upnp:albumArtURI>/getaa?s=1</upnp:albumArtURI>\
             <dc:title>Silver Lining</dc:title><dc:creator>Henriette Martin</dc:creator>\
             <upnp:album>Rain</upnp:album></item></DIDL-Lite>"
                .into(),
        );

        let changes = decode_av_transport(&event);
        let expected = NextTrack::new()
            .with_title("Silver Lining")
            .with_artist("Henriette Martin")
            .with_album("Rain")
            .with_album_art_uri("/getaa?s=1")
            .with_uri("x-sonos-spotify:spotify%3atrack%3a1oEq?sid=12");
        assert!(
            matches!(changes.as_slice(), [PropertyChange::NextTrack(next)] if *next == expected),
            "got {changes:?}"
        );
    }

    #[test]
    fn test_decode_av_transport_no_next_track() {
        // Spotify Connect, a group member and the last queue track send both empty.
        let mut event = AVTransportState::default();
        event.next_track_uri = Some(String::new());
        event.next_track_metadata = Some(String::new());

        let changes = decode_av_transport(&event);
        assert!(
            matches!(changes.as_slice(), [PropertyChange::NextTrack(next)] if next.is_empty() && next.uri.is_none()),
            "got {changes:?}"
        );
    }

    #[test]
    fn test_decode_av_transport_queue_position() {
        // Bedroom's first NOTIFY while it played its queue: track 1 of 224.
        let mut event = AVTransportState::default();
        event.rel_count = Some(1);
        event.queue_length = Some(224);

        assert_eq!(
            decode_av_transport(&event),
            vec![PropertyChange::QueuePosition(QueuePosition::new(1, 224))]
        );
    }

    #[test]
    fn test_decode_av_transport_track_count_alone_is_no_queue_position() {
        let mut event = AVTransportState::default();
        event.queue_length = Some(224);

        assert_eq!(decode_av_transport(&event), vec![]);
    }

    #[test]
    fn test_decode_av_transport_empty_media_source() {
        // A speaker leaving a group sends AVTransportURI="" and no metadata.
        let mut event = AVTransportState::default();
        event.av_transport_uri = Some(String::new());

        let changes = decode_av_transport(&event);
        assert!(
            matches!(
                changes.as_slice(),
                [PropertyChange::MediaSource(source)] if source.is_empty() && source.title.is_none()
            ),
            "got {changes:?}"
        );
    }

    #[test]
    fn test_decode_group_rendering_control() {
        let mut event = GroupRenderingControlState::default();
        event.group_volume = Some(42);
        event.group_mute = Some(false);
        event.group_volume_changeable = Some(true);

        let changes = decode_group_rendering_control(&event);

        assert_eq!(changes.len(), 3);

        if let PropertyChange::GroupVolume(v) = &changes[0] {
            assert_eq!(v.0, 42);
        } else {
            panic!("Expected GroupVolume change");
        }

        if let PropertyChange::GroupMute(m) = &changes[1] {
            assert!(!m.0);
        } else {
            panic!("Expected GroupMute change");
        }

        if let PropertyChange::GroupVolumeChangeable(c) = &changes[2] {
            assert!(c.0);
        } else {
            panic!("Expected GroupVolumeChangeable change");
        }
    }

    #[test]
    fn test_decode_group_rendering_control_clamps_volume() {
        let mut event = GroupRenderingControlState::default();
        event.group_volume = Some(150);

        let changes = decode_group_rendering_control(&event);

        assert_eq!(changes.len(), 1);

        if let PropertyChange::GroupVolume(v) = &changes[0] {
            assert_eq!(v.0, 100);
        } else {
            panic!("Expected GroupVolume change");
        }
    }

    #[test]
    fn test_decode_group_rendering_control_no_volume() {
        let mut event = GroupRenderingControlState::default();
        event.group_mute = Some(true);

        let changes = decode_group_rendering_control(&event);
        assert_eq!(changes.len(), 1);

        if let PropertyChange::GroupMute(m) = &changes[0] {
            assert!(m.0);
        } else {
            panic!("Expected GroupMute change");
        }
    }

    #[test]
    fn test_property_change_key() {
        use crate::property::Property;

        let vol_change = PropertyChange::Volume(Volume(50));
        assert_eq!(vol_change.key(), Volume::KEY);

        let mute_change = PropertyChange::Mute(Mute(false));
        assert_eq!(mute_change.key(), Mute::KEY);

        let ps_change = PropertyChange::PlaybackState(PlaybackState::Playing);
        assert_eq!(ps_change.key(), PlaybackState::KEY);
    }

    #[test]
    fn test_property_change_service() {
        use crate::model::GroupId;
        use crate::property::SonosProperty;

        let vol_change = PropertyChange::Volume(Volume(50));
        assert_eq!(vol_change.service(), Volume::SERVICE);

        let ps_change = PropertyChange::PlaybackState(PlaybackState::Playing);
        assert_eq!(ps_change.service(), PlaybackState::SERVICE);

        let gm_change = PropertyChange::GroupMembership(GroupMembership::new(
            GroupId::new("RINCON_test:1"),
            true,
        ));
        assert_eq!(gm_change.service(), GroupMembership::SERVICE);
    }

    #[test]
    fn test_property_change_scope() {
        use crate::property::Scope;

        // Speaker-scoped properties
        let vol_change = PropertyChange::Volume(Volume(50));
        assert_eq!(vol_change.scope(), Scope::Speaker);

        let ps_change = PropertyChange::PlaybackState(PlaybackState::Playing);
        assert_eq!(ps_change.scope(), Scope::Speaker);

        // Group-scoped properties
        let gv_change = PropertyChange::GroupVolume(GroupVolume(50));
        assert_eq!(gv_change.scope(), Scope::Group);

        let gm_change = PropertyChange::GroupMute(GroupMute(false));
        assert_eq!(gm_change.scope(), Scope::Group);
    }

    // ========================================================================
    // Unit Tests for decode_topology_event
    // ========================================================================

    use sonos_api::services::zone_group_topology::events::{ZoneGroupInfo, ZoneGroupMemberInfo};

    /// Helper to create a ZoneGroupMemberInfo for testing
    fn make_member(uuid: &str, zone_name: &str) -> ZoneGroupMemberInfo {
        make_member_with_boot_seq(uuid, zone_name, 0)
    }

    fn make_member_with_boot_seq(
        uuid: &str,
        zone_name: &str,
        boot_seq: u32,
    ) -> ZoneGroupMemberInfo {
        let mut member = ZoneGroupMemberInfo::new(
            uuid,
            "http://192.168.1.100:1400/xml/device_description.xml",
            zone_name,
        );
        member.software_version = "79.1-56030".to_string();
        member.boot_seq = boot_seq;
        member
    }

    #[test]
    fn test_decode_topology_batteries_only_for_batt_pct() {
        let mut roam = make_member("RINCON_111", "Office");
        roam.more_info = "RawBattPct:89,BattPct:99,BattChg:CHARGING,BattTmp:35".to_string();
        let mut amp = make_member("RINCON_222", "Bathroom");
        amp.more_info = "TargetRoomName:Bathroom".to_string();
        let one = make_member("RINCON_333", "Basement");
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111",
            "RINCON_111:1",
            vec![roam, amp, one],
        )]);

        let result = decode_topology_event(&event);

        assert_eq!(
            result.batteries,
            vec![(
                SpeakerId::new("RINCON_111"),
                Battery::new(99, ChargingState::Charging, Some(35))
            )]
        );
    }

    /// Every member reports its room name; a satellite's is its main
    /// speaker's, so it gets none.
    #[test]
    fn test_decode_topology_room_names_for_members_only() {
        use sonos_api::services::zone_group_topology::events::SatelliteInfo;

        let mut basement = make_member("RINCON_MAIN", "Basement");
        let mut surround = SatelliteInfo::new("RINCON_SAT", "", "Basement");
        surround.invisible = "1".to_string();
        basement.satellites = vec![surround];
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_ROAM",
            "RINCON_ROAM:1",
            vec![make_member("RINCON_ROAM", "Office / Roam"), basement],
        )]);

        let result = decode_topology_event(&event);

        assert_eq!(
            result.room_names,
            vec![
                (
                    SpeakerId::new("RINCON_ROAM"),
                    RoomName::new("Office / Roam")
                ),
                (SpeakerId::new("RINCON_MAIN"), RoomName::new("Basement")),
            ]
        );
    }

    /// Every member gets a bonded set: both speakers of a stereo pair, the main
    /// speaker of a home theater, and a standalone speaker. A satellite gets
    /// none.
    #[test]
    fn test_decode_topology_bonded_set_for_every_member() {
        use crate::property::BondKind;
        use sonos_api::services::zone_group_topology::events::SatelliteInfo;

        let pair = "RINCON_L:LF,LF;RINCON_R:RF,RF";
        let mut left = make_member("RINCON_L", "Den");
        left.channel_map_set = pair.to_string();
        let mut right = make_member("RINCON_R", "Den");
        right.channel_map_set = pair.to_string();
        let mut tv = make_member("RINCON_TV", "Basement");
        tv.ht_sat_chan_map_set = "RINCON_TV:LF,RF;RINCON_SAT:RR".to_string();
        tv.satellites = vec![SatelliteInfo::new("RINCON_SAT", "", "Basement")];
        let roam = make_member("RINCON_ROAM", "Office");
        let event = ZoneGroupTopologyState::new(vec![
            ZoneGroupInfo::new("RINCON_L", "RINCON_L:1", vec![left, right]),
            ZoneGroupInfo::new("RINCON_TV", "RINCON_TV:1", vec![tv, roam]),
        ]);

        let kinds: Vec<(String, BondKind)> = decode_topology_event(&event)
            .bonded_sets
            .into_iter()
            .map(|(id, set)| (id.as_str().to_string(), set.kind))
            .collect();

        let expected = [
            ("RINCON_L", BondKind::StereoPair),
            ("RINCON_R", BondKind::StereoPair),
            ("RINCON_TV", BondKind::HomeTheater),
            ("RINCON_ROAM", BondKind::Standalone),
        ]
        .map(|(id, kind)| (id.to_string(), kind));
        assert_eq!(kinds, expected);
    }

    /// A stereo pair's second speaker is a member marked `Invisible="1"`; it
    /// is listed as invisible and stays in its group.
    #[test]
    fn test_decode_topology_lists_invisible_members() {
        let left = make_member("RINCON_L", "Den");
        let mut right = make_member("RINCON_R", "Den");
        right.invisible = "1".to_string();
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_L",
            "RINCON_L:1",
            vec![left, right],
        )]);

        let changes = decode_topology_event(&event);

        assert_eq!(changes.invisible_members, vec![SpeakerId::new("RINCON_R")]);
        assert_eq!(changes.groups[0].member_ids.len(), 2);
    }

    /// Each member reports its own firmware version. A satellite gets none,
    /// and neither does a member whose `SoftwareVersion` is missing.
    #[test]
    fn test_decode_topology_software_versions_for_members_only() {
        use sonos_api::services::zone_group_topology::events::SatelliteInfo;

        let mut basement = make_member("RINCON_MAIN", "Basement");
        basement.software_version = "86.2-70230".to_string();
        basement.satellites = vec![SatelliteInfo::new("RINCON_SAT", "", "Basement")];
        let mut roam = make_member("RINCON_ROAM", "Office / Roam");
        roam.software_version = "92.0-71170".to_string();
        let mut unknown = make_member("RINCON_OLD", "Den");
        unknown.software_version = String::new();
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_ROAM",
            "RINCON_ROAM:1",
            vec![roam, basement, unknown],
        )]);

        let result = decode_topology_event(&event);

        assert_eq!(
            result.software_versions,
            vec![
                (
                    SpeakerId::new("RINCON_ROAM"),
                    SoftwareVersion::new("92.0-71170")
                ),
                (
                    SpeakerId::new("RINCON_MAIN"),
                    SoftwareVersion::new("86.2-70230")
                ),
            ]
        );
    }

    /// The update is decoded when the event carries the variable, and left
    /// out when it does not (a poll never does).
    #[test]
    fn test_decode_topology_software_update_only_when_carried() {
        let mut event = ZoneGroupTopologyState::new(vec![]);
        assert_eq!(decode_topology_event(&event).software_update, None);

        event.available_software_update = Some(r#"<UpdateItem Version="98.1-83231"/>"#.into());
        let update = decode_topology_event(&event).software_update.unwrap();
        assert_eq!(update.available.unwrap().version, "98.1-83231");

        event.available_software_update = Some(String::new());
        assert_eq!(
            decode_topology_event(&event).software_update,
            Some(SoftwareUpdate::none())
        );
    }

    #[test]
    fn test_decode_topology_single_group_one_speaker() {
        // Single speaker in a standalone group
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111111111111".to_string(),
            "RINCON_111111111111:0".to_string(),
            vec![make_member("RINCON_111111111111", "Living Room")],
        )]);

        let result = decode_topology_event(&event);

        // Should have 1 group
        assert_eq!(result.groups.len(), 1);
        let group = &result.groups[0];
        assert_eq!(group.id.as_str(), "RINCON_111111111111:0");
        assert_eq!(group.coordinator_id.as_str(), "RINCON_111111111111");
        assert_eq!(group.member_ids.len(), 1);
        assert!(group.is_standalone());

        // Should have 1 membership
        assert_eq!(result.memberships.len(), 1);
        let (speaker_id, membership) = &result.memberships[0];
        assert_eq!(speaker_id.as_str(), "RINCON_111111111111");
        assert_eq!(membership.group_id.as_str(), "RINCON_111111111111:0");
        assert!(membership.is_coordinator);
    }

    #[test]
    fn test_decode_topology_single_group_multiple_speakers() {
        // Group with 3 speakers: coordinator + 2 members
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111111111111".to_string(),
            "RINCON_111111111111:0".to_string(),
            vec![
                make_member("RINCON_111111111111", "Living Room"),
                make_member("RINCON_222222222222", "Kitchen"),
                make_member("RINCON_333333333333", "Bedroom"),
            ],
        )]);

        let result = decode_topology_event(&event);

        // Should have 1 group with 3 members
        assert_eq!(result.groups.len(), 1);
        let group = &result.groups[0];
        assert_eq!(group.member_ids.len(), 3);
        assert!(!group.is_standalone());

        // Should have 3 memberships
        assert_eq!(result.memberships.len(), 3);

        // Check coordinator membership
        let coordinator_membership = result
            .memberships
            .iter()
            .find(|(sid, _)| sid.as_str() == "RINCON_111111111111")
            .map(|(_, m)| m);
        assert!(coordinator_membership.is_some());
        assert!(coordinator_membership.unwrap().is_coordinator);

        // Check non-coordinator memberships
        let kitchen_membership = result
            .memberships
            .iter()
            .find(|(sid, _)| sid.as_str() == "RINCON_222222222222")
            .map(|(_, m)| m);
        assert!(kitchen_membership.is_some());
        assert!(!kitchen_membership.unwrap().is_coordinator);

        let bedroom_membership = result
            .memberships
            .iter()
            .find(|(sid, _)| sid.as_str() == "RINCON_333333333333")
            .map(|(_, m)| m);
        assert!(bedroom_membership.is_some());
        assert!(!bedroom_membership.unwrap().is_coordinator);
    }

    #[test]
    fn test_decode_topology_multiple_groups() {
        // Two separate groups
        let event = ZoneGroupTopologyState::new(vec![
            ZoneGroupInfo::new(
                "RINCON_111111111111".to_string(),
                "RINCON_111111111111:0".to_string(),
                vec![
                    make_member("RINCON_111111111111", "Living Room"),
                    make_member("RINCON_222222222222", "Kitchen"),
                ],
            ),
            ZoneGroupInfo::new(
                "RINCON_333333333333".to_string(),
                "RINCON_333333333333:0".to_string(),
                vec![make_member("RINCON_333333333333", "Bedroom")],
            ),
        ]);

        let result = decode_topology_event(&event);

        // Should have 2 groups
        assert_eq!(result.groups.len(), 2);

        // First group: 2 members
        let group1 = &result.groups[0];
        assert_eq!(group1.id.as_str(), "RINCON_111111111111:0");
        assert_eq!(group1.member_ids.len(), 2);

        // Second group: 1 member (standalone)
        let group2 = &result.groups[1];
        assert_eq!(group2.id.as_str(), "RINCON_333333333333:0");
        assert_eq!(group2.member_ids.len(), 1);
        assert!(group2.is_standalone());

        // Should have 3 total memberships
        assert_eq!(result.memberships.len(), 3);

        // Verify each speaker has correct group_id
        let living_room = result
            .memberships
            .iter()
            .find(|(sid, _)| sid.as_str() == "RINCON_111111111111")
            .map(|(_, m)| m)
            .unwrap();
        assert_eq!(living_room.group_id.as_str(), "RINCON_111111111111:0");
        assert!(living_room.is_coordinator);

        let kitchen = result
            .memberships
            .iter()
            .find(|(sid, _)| sid.as_str() == "RINCON_222222222222")
            .map(|(_, m)| m)
            .unwrap();
        assert_eq!(kitchen.group_id.as_str(), "RINCON_111111111111:0");
        assert!(!kitchen.is_coordinator);

        let bedroom = result
            .memberships
            .iter()
            .find(|(sid, _)| sid.as_str() == "RINCON_333333333333")
            .map(|(_, m)| m)
            .unwrap();
        assert_eq!(bedroom.group_id.as_str(), "RINCON_333333333333:0");
        assert!(bedroom.is_coordinator);
    }

    #[test]
    fn test_decode_topology_empty_event() {
        // Empty topology (no groups)
        let event = ZoneGroupTopologyState::new(vec![]);

        let result = decode_topology_event(&event);

        assert!(result.groups.is_empty());
        assert!(result.memberships.is_empty());
    }

    #[test]
    fn test_decode_topology_extracts_boot_seq_values() {
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111111111111".to_string(),
            "RINCON_111111111111:0".to_string(),
            vec![
                make_member_with_boot_seq("RINCON_111111111111", "Living Room", 42),
                make_member_with_boot_seq("RINCON_222222222222", "Kitchen", 17),
            ],
        )]);

        let result = decode_topology_event(&event);

        assert_eq!(result.boot_seqs.len(), 2);

        let boot_seq_111 = result
            .boot_seqs
            .iter()
            .find(|(id, _)| id.as_str() == "RINCON_111111111111")
            .map(|(_, bs)| *bs);
        assert_eq!(boot_seq_111, Some(42));

        let boot_seq_222 = result
            .boot_seqs
            .iter()
            .find(|(id, _)| id.as_str() == "RINCON_222222222222")
            .map(|(_, bs)| *bs);
        assert_eq!(boot_seq_222, Some(17));
    }

    #[test]
    fn test_decode_topology_boot_seq_defaults_to_zero() {
        // make_member() uses boot_seq: 0
        let event = ZoneGroupTopologyState::new(vec![ZoneGroupInfo::new(
            "RINCON_111111111111".to_string(),
            "RINCON_111111111111:0".to_string(),
            vec![make_member("RINCON_111111111111", "Living Room")],
        )]);

        let result = decode_topology_event(&event);

        assert_eq!(result.boot_seqs.len(), 1);
        assert_eq!(result.boot_seqs[0].1, 0);
    }

    #[test]
    fn test_sleep_timer_generation_zero_decodes_as_off() {
        let decode = |generation| {
            let mut event = AVTransportState::default();
            event.sleep_timer_generation = Some(generation);
            decode_av_transport(&event)
                .into_iter()
                .filter_map(|change| match change {
                    PropertyChange::SleepTimer(timer) => Some(timer),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        assert_eq!(decode(0), vec![SleepTimer::off()]);
        assert_eq!(
            decode(5),
            vec![],
            "the remaining time is fetched, not decoded"
        );
    }
}

// ============================================================================
// Property-Based Tests for Topology Decoding
// ============================================================================

#[cfg(test)]
mod property_tests {
    use super::*;
    use proptest::prelude::*;
    use sonos_api::services::zone_group_topology::events::{ZoneGroupInfo, ZoneGroupMemberInfo};

    /// Strategy for generating valid RINCON-style speaker UUIDs
    fn speaker_uuid_strategy() -> impl Strategy<Value = String> {
        "[A-F0-9]{12}".prop_map(|s| format!("RINCON_{s}"))
    }

    /// Strategy for generating a zone group member
    fn zone_group_member_strategy() -> impl Strategy<Value = ZoneGroupMemberInfo> {
        (speaker_uuid_strategy(), "[A-Za-z ]{3,15}").prop_map(|(uuid, zone_name)| {
            ZoneGroupMemberInfo::new(
                uuid,
                "http://192.168.1.100:1400/xml/device_description.xml",
                zone_name.trim(),
            )
        })
    }

    /// Strategy for generating a zone group with 1-5 members
    fn zone_group_strategy() -> impl Strategy<Value = ZoneGroupInfo> {
        proptest::collection::vec(zone_group_member_strategy(), 1..=5).prop_flat_map(|members| {
            // First member is always the coordinator
            let coordinator = members[0].uuid.clone();
            let group_id = format!("{coordinator}:0");
            Just(ZoneGroupInfo::new(coordinator, group_id, members))
        })
    }

    /// Strategy for generating a topology event with 1-3 groups
    fn topology_event_strategy() -> impl Strategy<Value = ZoneGroupTopologyState> {
        proptest::collection::vec(zone_group_strategy(), 1..=3)
            .prop_map(ZoneGroupTopologyState::new)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]

        /// *For any* valid ZoneGroupTopology event containing zone groups, after processing:
        /// - Each zone group in the event corresponds to a GroupInfo in the result
        /// - Each member in each zone group has a GroupMembership in the result
        /// - The GroupMembership.group_id matches the zone group's ID
        /// - The GroupMembership.is_coordinator is true only for the coordinator
        #[test]
        fn prop_topology_event_processing_round_trip(event in topology_event_strategy()) {
            let result = decode_topology_event(&event);

            // Property: Each zone group in the event corresponds to a GroupInfo
            prop_assert_eq!(
                result.groups.len(),
                event.zone_groups.len(),
                "Number of groups should match number of zone groups in event"
            );

            // Property: Each member has a GroupMembership
            let total_members: usize = event.zone_groups.iter()
                .map(|zg| zg.members.len())
                .sum();
            prop_assert_eq!(
                result.memberships.len(),
                total_members,
                "Number of memberships should match total members across all groups"
            );

            // Property: GroupInfo matches zone group data
            for (group_info, zone_group) in result.groups.iter().zip(event.zone_groups.iter()) {
                prop_assert_eq!(
                    group_info.id.as_str(),
                    &zone_group.id,
                    "GroupInfo ID should match zone group ID"
                );
                prop_assert_eq!(
                    group_info.coordinator_id.as_str(),
                    &zone_group.coordinator,
                    "GroupInfo coordinator should match zone group coordinator"
                );
                prop_assert_eq!(
                    group_info.member_ids.len(),
                    zone_group.members.len(),
                    "GroupInfo member count should match zone group member count"
                );
            }

            // Property: GroupMembership.group_id matches and is_coordinator is correct
            for zone_group in &event.zone_groups {
                for member in &zone_group.members {
                    let membership = result.memberships.iter()
                        .find(|(sid, _)| sid.as_str() == member.uuid)
                        .map(|(_, m)| m);

                    prop_assert!(
                        membership.is_some(),
                        "Each member should have a GroupMembership"
                    );

                    let membership = membership.unwrap();
                    prop_assert_eq!(
                        membership.group_id.as_str(),
                        &zone_group.id,
                        "GroupMembership.group_id should match zone group ID"
                    );

                    let is_coordinator = member.uuid == zone_group.coordinator;
                    prop_assert_eq!(
                        membership.is_coordinator,
                        is_coordinator,
                        "is_coordinator should be true only for the coordinator"
                    );
                }
            }
        }

        /// *For any* decoded topology, the coordinator_id should always be present
        /// in the member_ids list.
        #[test]
        fn prop_coordinator_always_in_members(event in topology_event_strategy()) {
            let result = decode_topology_event(&event);

            for group_info in &result.groups {
                prop_assert!(
                    group_info.member_ids.contains(&group_info.coordinator_id),
                    "Coordinator should always be in member_ids"
                );
            }
        }

        /// *For any* decoded topology, each group should have exactly one member
        /// marked as coordinator in the memberships.
        #[test]
        fn prop_exactly_one_coordinator_per_group(event in topology_event_strategy()) {
            let result = decode_topology_event(&event);

            for group_info in &result.groups {
                let coordinator_count = result.memberships.iter()
                    .filter(|(sid, membership)| {
                        group_info.member_ids.contains(sid) && membership.is_coordinator
                    })
                    .count();

                prop_assert_eq!(
                    coordinator_count,
                    1,
                    "Each group should have exactly one coordinator"
                );
            }
        }
    }
}
