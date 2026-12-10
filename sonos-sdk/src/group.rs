//! Group handle for accessing speaker groups
//!
//! Provides access to group information and member speakers.
//! All speakers are always in a group - a single speaker forms a group of one.
//!
//! ## Write Operations and State Cache
//!
//! Write methods (e.g., `set_volume()`, `set_mute()`) update the state cache
//! optimistically after the SOAP call succeeds. The cached value may be stale
//! if the coordinator rejects the command silently, until the next UPnP event
//! corrects it.

use std::sync::Arc;

use sonos_api::operation::{ComposableOperation, UPnPOperation, ValidationError};
use sonos_api::services::av_transport;
use sonos_api::services::group_rendering_control::{self, SetRelativeGroupVolumeResponse};
use sonos_api::SonosClient;
use sonos_state::{GroupId, GroupInfo, GroupMute, GroupVolume, SpeakerId, StateManager};

use crate::property::{
    GroupContext, GroupMuteHandle, GroupNameHandle, GroupPropertyHandle,
    GroupVolumeChangeableHandle, GroupVolumeHandle,
};
use crate::speaker::find_by_room_name;
use crate::system::hidden_speaker_ids;
use crate::SdkError;
use crate::Speaker;

/// Result of a multi-speaker group operation (e.g., `dissolve()`, `create_group()`)
///
/// Instead of short-circuiting on the first failure, multi-speaker operations
/// attempt every speaker and report per-speaker results. This gives callers
/// full visibility into partial failures.
#[derive(Debug)]
pub struct GroupChangeResult {
    /// Speakers that were successfully changed
    pub succeeded: Vec<SpeakerId>,
    /// Speakers that failed, with error descriptions
    pub failed: Vec<(SpeakerId, SdkError)>,
}

impl GroupChangeResult {
    /// Returns `true` if all speakers were changed successfully
    pub fn is_success(&self) -> bool {
        self.failed.is_empty()
    }

    /// Returns `true` if some speakers succeeded and some failed
    pub fn is_partial(&self) -> bool {
        !self.succeeded.is_empty() && !self.failed.is_empty()
    }
}

/// Group handle with access to coordinator and members
///
/// Provides access to group information and member speakers.
/// All speakers are always in a group - a single speaker forms a group of one.
///
/// # Example
///
/// ```rust,ignore
/// // Get all groups
/// for group in system.groups() {
///     println!("Group: {} ({} members)", group.id, group.member_count());
///     
///     if let Some(coordinator) = group.coordinator() {
///         println!("  Coordinator: {}", coordinator.name);
///     }
///     
///     for member in group.members() {
///         let role = if group.is_coordinator(&member.id) { "coordinator" } else { "member" };
///         println!("  - {} ({})", member.name, role);
///     }
/// }
/// ```
#[derive(Clone)]
pub struct Group {
    /// Unique group identifier
    pub id: GroupId,
    /// The members when this handle was made, for when the store does not
    /// know the group. Read the members now with [`Self::member_ids`].
    fallback_member_ids: Vec<SpeakerId>,

    // ========================================================================
    // GroupRenderingControl properties
    // ========================================================================
    /// Group volume (0-100)
    pub volume: GroupVolumeHandle,
    /// Group mute state
    pub mute: GroupMuteHandle,
    /// Whether group volume can be changed (event-only, no fetch)
    pub volume_changeable: GroupVolumeChangeableHandle,

    // ========================================================================
    // ZoneGroupTopology properties
    // ========================================================================
    /// The group's name as the Sonos app shows it (`"Bedroom + 3"`); follows
    /// a rename of the coordinator's room and every regroup
    pub name: GroupNameHandle,

    // Internal references
    context: Arc<GroupContext>,
    state_manager: Arc<StateManager>,
    api_client: SonosClient,
}

impl Group {
    /// Create a new Group handle from GroupInfo
    ///
    /// Returns `None` if the coordinator's IP address cannot be resolved
    /// (e.g., the coordinator speaker is not registered in state).
    pub(crate) fn from_info(
        info: GroupInfo,
        state_manager: Arc<StateManager>,
        api_client: SonosClient,
    ) -> Option<Self> {
        let coordinator_ip = state_manager.get_speaker_ip(&info.coordinator_id)?;
        let group_context = GroupContext::new(
            info.id.clone(),
            info.coordinator_id,
            coordinator_ip,
            Arc::clone(&state_manager),
            api_client.clone(),
        );

        Some(Self {
            id: info.id,
            fallback_member_ids: info.member_ids,
            volume: GroupPropertyHandle::new(Arc::clone(&group_context)),
            mute: GroupPropertyHandle::new(Arc::clone(&group_context)),
            volume_changeable: GroupPropertyHandle::new(Arc::clone(&group_context)),
            name: GroupPropertyHandle::new(Arc::clone(&group_context)),
            context: group_context,
            state_manager,
            api_client,
        })
    }

    /// The ID of the group's coordinator now
    ///
    /// Sonos keeps a group's id when coordination moves to another member, so
    /// this reads the coordinator the store names for [`Self::id`]. Falls back
    /// to the coordinator when the handle was made only when the store does
    /// not know the group.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// for member in group.members() {
    ///     if member.id == group.coordinator_id() {
    ///         println!("{} leads the group", member.name);
    ///     }
    /// }
    /// ```
    pub fn coordinator_id(&self) -> SpeakerId {
        self.context.current_coordinator().0
    }

    /// Get the coordinator speaker
    ///
    /// Returns the Speaker handle for the group's coordinator now (see
    /// [`Self::coordinator_id`]).
    /// Returns `None` if the coordinator speaker is not found in state.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if let Some(coordinator) = group.coordinator() {
    ///     println!("Coordinator: {}", coordinator.name);
    ///     // Control playback via coordinator
    ///     let state = coordinator.playback_state.get();
    /// }
    /// ```
    pub fn coordinator(&self) -> Option<Speaker> {
        let coordinator_id = self.coordinator_id();
        let info = self.state_manager.speaker_info(&coordinator_id)?;
        Some(Speaker::new(
            coordinator_id,
            info.name,
            info.ip_address,
            info.model_name,
            Arc::clone(&self.state_manager),
            self.api_client.clone(),
        ))
    }

    /// The IDs of the group's members now, including the coordinator
    ///
    /// Read from the store by [`Self::id`], so a speaker that joined or left
    /// after this handle was made is counted. Falls back to the members when
    /// the handle was made only when the store does not know the group.
    ///
    /// The second speaker of a stereo pair is left out, as the Sonos app
    /// does: the pair counts as one member, its visible speaker.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// for id in group.member_ids() {
    ///     println!("Member: {id}");
    /// }
    /// ```
    pub fn member_ids(&self) -> Vec<SpeakerId> {
        let hidden = hidden_speaker_ids(&self.state_manager);
        self.state_manager
            .get_group(&self.id)
            .map(|group| group.member_ids)
            .unwrap_or_else(|| self.fallback_member_ids.clone())
            .into_iter()
            .filter(|id| !hidden.contains(id))
            .collect()
    }

    /// Get all member speakers
    ///
    /// Returns Speaker handles for the group's members now (see
    /// [`Self::member_ids`]), including the coordinator. Only returns speakers
    /// that are found in state.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// for member in group.members() {
    ///     println!("Member: {} ({})", member.name, member.model_name);
    /// }
    /// ```
    pub fn members(&self) -> Vec<Speaker> {
        self.member_ids()
            .into_iter()
            .filter_map(|id| {
                let info = self.state_manager.speaker_info(&id)?;
                Some(Speaker::new(
                    id,
                    info.name,
                    info.ip_address,
                    info.model_name,
                    Arc::clone(&self.state_manager),
                    self.api_client.clone(),
                ))
            })
            .collect()
    }

    /// Get a member speaker by name
    ///
    /// Matches names the way [`crate::SonosSystem::speaker`] does: the current
    /// room name when the store has one, else the discovery name. Returns
    /// `None` if no member with that name exists in this group.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let group = sonos.group("Living Room").unwrap();
    /// if let Some(kitchen) = group.speaker("Kitchen") {
    ///     println!("Kitchen is in the Living Room group");
    /// }
    /// ```
    pub fn speaker(&self, name: &str) -> Option<Speaker> {
        let members = self.members();
        find_by_room_name(&members, name)
            .or_else(|| members.iter().find(|s| s.name.eq_ignore_ascii_case(name)))
            .cloned()
    }

    /// Check if a speaker is the coordinator of this group now
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// for member in group.members() {
    ///     if group.is_coordinator(&member.id) {
    ///         println!("{} is the coordinator", member.name);
    ///     }
    /// }
    /// ```
    pub fn is_coordinator(&self, speaker_id: &SpeakerId) -> bool {
        self.coordinator_id() == *speaker_id
    }

    /// Get the number of members in this group now
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// println!("Group has {} members", group.member_count());
    /// ```
    pub fn member_count(&self) -> usize {
        self.member_ids().len()
    }

    /// Check if this is a standalone group (single speaker) now
    ///
    /// A standalone group contains only one speaker, which is also the coordinator.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if group.is_standalone() {
    ///     println!("This speaker is not grouped with others");
    /// }
    /// ```
    pub fn is_standalone(&self) -> bool {
        self.member_ids().len() == 1
    }

    // ========================================================================
    // Private helpers
    // ========================================================================

    /// Execute a UPnP operation against this group's coordinator now
    fn exec<Op: UPnPOperation>(
        &self,
        operation: Result<ComposableOperation<Op>, ValidationError>,
    ) -> Result<Op::Response, SdkError> {
        let op = operation?;
        let (_, coordinator_ip) = self.context.current_coordinator();
        self.api_client
            .execute_enhanced(&coordinator_ip.to_string(), op)
            .map_err(SdkError::ApiError)
    }

    // ========================================================================
    // GroupManagement — Group lifecycle
    // ========================================================================

    /// Add a speaker to this group
    ///
    /// Sends `SetAVTransportURI` to the member speaker with `x-rincon:{coordinator}`,
    /// naming the group's coordinator now, to join the coordinator's audio stream. This is the standard Sonos grouping mechanism.
    /// After calling this, re-fetch groups via `system.groups()` to see updated membership.
    pub fn add_speaker(&self, speaker: &Speaker) -> Result<(), SdkError> {
        let coordinator_id = self.coordinator_id();
        if speaker.id == coordinator_id {
            return Err(SdkError::InvalidOperation(
                "Cannot add coordinator to its own group".to_string(),
            ));
        }
        let rincon_uri = format!("x-rincon:{}", coordinator_id.as_str());
        let op = av_transport::set_av_transport_uri(rincon_uri, String::new()).build()?;
        self.api_client
            .execute_enhanced::<av_transport::SetAVTransportURIOperation>(
                &speaker.ip.to_string(),
                op,
            )
            .map_err(SdkError::ApiError)?;
        Ok(())
    }

    /// Remove a speaker from this group
    ///
    /// Sends `BecomeCoordinatorOfStandaloneGroup` to the member speaker, causing it
    /// to leave the group and become standalone. Cannot remove the coordinator.
    pub fn remove_speaker(&self, speaker: &Speaker) -> Result<(), SdkError> {
        if self.is_coordinator(&speaker.id) {
            return Err(SdkError::InvalidOperation(
                "Cannot remove coordinator from its own group; use delegate_coordination_to() first".to_string(),
            ));
        }
        let op = av_transport::become_coordinator_of_standalone_group().build()?;
        self.api_client
            .execute_enhanced::<av_transport::BecomeCoordinatorOfStandaloneGroupOperation>(
                &speaker.ip.to_string(),
                op,
            )
            .map_err(SdkError::ApiError)?;
        Ok(())
    }

    /// Dissolve this group by removing all non-coordinator members
    ///
    /// Removes the group's members now, including any that joined after this
    /// handle was made. Attempts to remove every non-coordinator member, even
    /// if some fail.
    /// Returns a [`GroupChangeResult`] showing which speakers were successfully
    /// removed and which failed. For standalone groups, returns an empty result.
    pub fn dissolve(&self) -> GroupChangeResult {
        let mut succeeded = Vec::new();
        let mut failed = Vec::new();

        for member in self.members() {
            if !self.is_coordinator(&member.id) {
                match self.remove_speaker(&member) {
                    Ok(()) => succeeded.push(member.id.clone()),
                    Err(e) => failed.push((member.id.clone(), e)),
                }
            }
        }

        GroupChangeResult { succeeded, failed }
    }

    // ========================================================================
    // GroupRenderingControl — Volume and mute
    // ========================================================================

    /// Set group volume (0-100)
    ///
    /// Updates the state cache to the new `GroupVolume` on success.
    pub fn set_volume(&self, volume: u16) -> Result<(), SdkError> {
        self.volume.set(GroupVolume(volume))
    }

    /// Adjust group volume relative to current level
    ///
    /// Returns the new absolute volume.
    pub fn set_relative_volume(
        &self,
        adjustment: i16,
    ) -> Result<SetRelativeGroupVolumeResponse, SdkError> {
        let response =
            self.exec(group_rendering_control::set_relative_group_volume(adjustment).build())?;
        self.state_manager
            .set_group_property(&self.id, GroupVolume(response.new_volume));
        Ok(response)
    }

    /// Set group mute state
    ///
    /// Updates the state cache to the new `GroupMute` value on success.
    pub fn set_mute(&self, muted: bool) -> Result<(), SdkError> {
        self.mute.set(GroupMute(muted))
    }

    /// Snapshot the current group volume (for later restore)
    pub fn snapshot_volume(&self) -> Result<(), SdkError> {
        self.exec(group_rendering_control::snapshot_group_volume().build())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonos_discovery::Device;

    fn create_test_state_manager_with_speakers(
        speakers: Vec<(&str, &str, &str)>,
    ) -> Arc<StateManager> {
        let manager = StateManager::new();
        let devices: Vec<Device> = speakers
            .into_iter()
            .map(|(id, name, ip)| Device {
                id: id.to_string(),
                name: name.to_string(),
                room_name: name.to_string(),
                ip_address: ip.to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            })
            .collect();
        manager.add_devices(devices).unwrap();
        Arc::new(manager)
    }

    #[test]
    fn test_group_from_info() {
        let state_manager = create_test_state_manager_with_speakers(vec![(
            "RINCON_111",
            "Living Room",
            "192.168.1.100",
        )]);
        let api_client = SonosClient::new();

        let group_info = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            SpeakerId::new("RINCON_111"),
            vec![SpeakerId::new("RINCON_111")],
        );

        let group = Group::from_info(group_info, state_manager, api_client).unwrap();

        assert_eq!(group.id.as_str(), "RINCON_111:1");
        assert_eq!(group.coordinator_id().as_str(), "RINCON_111");
        assert_eq!(group.member_ids().len(), 1);
    }

    #[test]
    fn test_group_from_info_returns_none_for_unknown_coordinator() {
        let state_manager = create_test_state_manager_with_speakers(vec![(
            "RINCON_111",
            "Living Room",
            "192.168.1.100",
        )]);
        let api_client = SonosClient::new();

        // Coordinator is not a registered speaker
        let group_info = GroupInfo::new(
            GroupId::new("RINCON_UNKNOWN:1"),
            SpeakerId::new("RINCON_UNKNOWN"),
            vec![SpeakerId::new("RINCON_UNKNOWN")],
        );

        let group = Group::from_info(group_info, state_manager, api_client);
        assert!(group.is_none());
    }

    #[test]
    fn test_coordinator_returns_correct_speaker() {
        let state_manager = create_test_state_manager_with_speakers(vec![
            ("RINCON_111", "Living Room", "192.168.1.100"),
            ("RINCON_222", "Kitchen", "192.168.1.101"),
        ]);
        let api_client = SonosClient::new();

        let group_info = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            SpeakerId::new("RINCON_111"),
            vec![SpeakerId::new("RINCON_111"), SpeakerId::new("RINCON_222")],
        );

        let group = Group::from_info(group_info, state_manager, api_client).unwrap();

        let coordinator = group.coordinator();
        assert!(coordinator.is_some());
        let coordinator = coordinator.unwrap();
        assert_eq!(coordinator.id.as_str(), "RINCON_111");
        assert_eq!(coordinator.name, "Living Room");
    }

    #[test]
    fn test_members_returns_all_members() {
        let state_manager = create_test_state_manager_with_speakers(vec![
            ("RINCON_111", "Living Room", "192.168.1.100"),
            ("RINCON_222", "Kitchen", "192.168.1.101"),
        ]);
        let api_client = SonosClient::new();

        let group_info = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            SpeakerId::new("RINCON_111"),
            vec![SpeakerId::new("RINCON_111"), SpeakerId::new("RINCON_222")],
        );

        let group = Group::from_info(group_info, state_manager, api_client).unwrap();

        let members = group.members();
        assert_eq!(members.len(), 2);

        let member_ids: Vec<_> = members.iter().map(|m| m.id.as_str()).collect();
        assert!(member_ids.contains(&"RINCON_111"));
        assert!(member_ids.contains(&"RINCON_222"));
    }

    #[test]
    fn test_speaker_lookup_follows_a_rename() {
        let state_manager = create_test_state_manager_with_speakers(vec![
            ("RINCON_111", "Living Room", "192.168.1.100"),
            ("RINCON_222", "Kitchen", "192.168.1.101"),
        ]);
        state_manager.set_property(
            &SpeakerId::new("RINCON_222"),
            sonos_state::RoomName::new("Pantry"),
        );
        let group_info = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            SpeakerId::new("RINCON_111"),
            vec![SpeakerId::new("RINCON_111"), SpeakerId::new("RINCON_222")],
        );
        let group = Group::from_info(group_info, state_manager, SonosClient::new()).unwrap();

        let pantry = group.speaker("pantry").unwrap();
        assert_eq!(pantry.id.as_str(), "RINCON_222");
        assert_eq!(group.speaker("Kitchen").unwrap().id, pantry.id);
    }

    #[test]
    fn test_is_coordinator_returns_correct_values() {
        let state_manager = create_test_state_manager_with_speakers(vec![
            ("RINCON_111", "Living Room", "192.168.1.100"),
            ("RINCON_222", "Kitchen", "192.168.1.101"),
        ]);
        let api_client = SonosClient::new();

        let group_info = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            SpeakerId::new("RINCON_111"),
            vec![SpeakerId::new("RINCON_111"), SpeakerId::new("RINCON_222")],
        );

        let group = Group::from_info(group_info, state_manager, api_client).unwrap();

        assert!(group.is_coordinator(&SpeakerId::new("RINCON_111")));
        assert!(!group.is_coordinator(&SpeakerId::new("RINCON_222")));
    }

    #[test]
    fn test_member_count() {
        let state_manager = create_test_state_manager_with_speakers(vec![
            ("RINCON_111", "Living Room", "192.168.1.100"),
            ("RINCON_222", "Kitchen", "192.168.1.101"),
        ]);
        let api_client = SonosClient::new();

        // Single member group
        let single_group = Group::from_info(
            GroupInfo::new(
                GroupId::new("RINCON_111:1"),
                SpeakerId::new("RINCON_111"),
                vec![SpeakerId::new("RINCON_111")],
            ),
            Arc::clone(&state_manager),
            api_client.clone(),
        )
        .unwrap();
        assert_eq!(single_group.member_count(), 1);

        // Multi-member group
        let multi_group = Group::from_info(
            GroupInfo::new(
                GroupId::new("RINCON_111:1"),
                SpeakerId::new("RINCON_111"),
                vec![SpeakerId::new("RINCON_111"), SpeakerId::new("RINCON_222")],
            ),
            state_manager,
            api_client,
        )
        .unwrap();
        assert_eq!(multi_group.member_count(), 2);
    }

    #[test]
    fn test_is_standalone() {
        let state_manager = create_test_state_manager_with_speakers(vec![
            ("RINCON_111", "Living Room", "192.168.1.100"),
            ("RINCON_222", "Kitchen", "192.168.1.101"),
        ]);
        let api_client = SonosClient::new();

        // Standalone group
        let standalone = Group::from_info(
            GroupInfo::new(
                GroupId::new("RINCON_111:1"),
                SpeakerId::new("RINCON_111"),
                vec![SpeakerId::new("RINCON_111")],
            ),
            Arc::clone(&state_manager),
            api_client.clone(),
        )
        .unwrap();
        assert!(standalone.is_standalone());

        // Non-standalone group
        let grouped = Group::from_info(
            GroupInfo::new(
                GroupId::new("RINCON_111:1"),
                SpeakerId::new("RINCON_111"),
                vec![SpeakerId::new("RINCON_111"), SpeakerId::new("RINCON_222")],
            ),
            state_manager,
            api_client,
        )
        .unwrap();
        assert!(!grouped.is_standalone());
    }

    #[test]
    fn test_group_volume_handle_accessible() {
        let state_manager = create_test_state_manager_with_speakers(vec![(
            "RINCON_111",
            "Living Room",
            "192.168.1.100",
        )]);
        let api_client = SonosClient::new();

        let group_info = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            SpeakerId::new("RINCON_111"),
            vec![SpeakerId::new("RINCON_111")],
        );

        let group = Group::from_info(group_info, state_manager, api_client).unwrap();

        // Volume handle should exist and return None initially
        assert!(group.volume.get().is_none());
        assert_eq!(group.volume.group_id().as_str(), "RINCON_111:1");
    }

    fn create_test_group() -> Group {
        let state_manager = create_test_state_manager_with_speakers(vec![(
            "RINCON_111",
            "Living Room",
            "192.168.1.100",
        )]);
        let api_client = SonosClient::new();

        let group_info = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            SpeakerId::new("RINCON_111"),
            vec![SpeakerId::new("RINCON_111")],
        );

        Group::from_info(group_info, state_manager, api_client).unwrap()
    }

    #[test]
    fn test_group_set_volume_rejects_over_100() {
        let group = create_test_group();
        let result = group.set_volume(150);
        assert!(matches!(result, Err(SdkError::ValidationFailed(_))));
    }

    /// Compile-time assertion that the GroupRenderingControl action signatures
    /// are correct.
    ///
    /// Never called: every call here would open a real TCP connection and wait
    /// out the SOAP client's 1.5 s connect timeout, yet the assertion is purely
    /// about types. Type-checking a never-called function still fails the build if a
    /// signature changes, at zero runtime cost. Actual behavior is covered by
    /// `test_group_set_volume_rejects_over_100`.
    #[allow(dead_code)]
    fn _assert_group_action_signatures(group: &Group) {
        fn assert_void(_r: Result<(), SdkError>) {}
        fn assert_response<T>(_r: Result<T, SdkError>) {}

        assert_void(group.set_volume(50));
        assert_response::<SetRelativeGroupVolumeResponse>(group.set_relative_volume(5));
        assert_void(group.set_mute(true));
        assert_void(group.snapshot_volume());
    }

    fn create_test_group_with_member() -> (Group, Speaker) {
        let state_manager = create_test_state_manager_with_speakers(vec![
            ("RINCON_111", "Living Room", "192.168.1.100"),
            ("RINCON_222", "Kitchen", "192.168.1.101"),
        ]);
        let api_client = SonosClient::new();

        let group_info = GroupInfo::new(
            GroupId::new("RINCON_111:1"),
            SpeakerId::new("RINCON_111"),
            vec![SpeakerId::new("RINCON_111"), SpeakerId::new("RINCON_222")],
        );

        let group =
            Group::from_info(group_info, Arc::clone(&state_manager), api_client.clone()).unwrap();
        let member = Speaker::new(
            SpeakerId::new("RINCON_222"),
            "Kitchen".to_string(),
            "192.168.1.101".parse().unwrap(),
            "Sonos One".to_string(),
            state_manager,
            api_client,
        );

        (group, member)
    }

    /// The group plays its coordinator's queue; a member's own `Q:0` is not it.
    #[test]
    fn test_a_member_reads_its_coordinators_queue() {
        use sonos_state::{Queue, QueueItem};

        let (group, member) = create_test_group_with_member();
        group.state_manager.initialize(sonos_state::Topology {
            speakers: vec![],
            groups: vec![GroupInfo::new(
                group.id.clone(),
                group.coordinator_id(),
                group.member_ids(),
            )],
        });
        let queue = Queue::new(vec![QueueItem::new(1)], 4);
        group
            .state_manager
            .set_property(&SpeakerId::new("RINCON_111"), queue.clone());

        assert_eq!(member.queue.get(), Some(queue));
    }

    #[test]
    fn test_add_speaker_rejects_coordinator_self_add() {
        let (group, _) = create_test_group_with_member();
        let coordinator = group.coordinator().unwrap();

        let result = group.add_speaker(&coordinator);
        assert!(matches!(result, Err(SdkError::InvalidOperation(_))));
    }

    #[test]
    fn test_remove_speaker_rejects_coordinator_removal() {
        let (group, _) = create_test_group_with_member();
        let coordinator = group.coordinator().unwrap();

        let result = group.remove_speaker(&coordinator);
        assert!(matches!(result, Err(SdkError::InvalidOperation(_))));
    }

    /// A Group made before coordination moved to Kitchen, with the group id
    /// unchanged. Its coordinator questions and actions follow the store.
    fn group_after_coordination_moved_to_kitchen() -> (Group, Speaker) {
        let (group, kitchen) = create_test_group_with_member();
        group.state_manager.initialize(sonos_state::Topology {
            speakers: vec![],
            groups: vec![GroupInfo::new(
                group.id.clone(),
                kitchen.id.clone(),
                group.member_ids(),
            )],
        });
        (group, kitchen)
    }

    #[test]
    fn test_coordinator_follows_the_store_after_coordination_moves() {
        let (group, kitchen) = group_after_coordination_moved_to_kitchen();

        assert_eq!(group.coordinator_id(), kitchen.id);
        assert_eq!(group.coordinator().unwrap().id, kitchen.id);
        assert!(group.is_coordinator(&kitchen.id));
        assert!(!group.is_coordinator(&SpeakerId::new("RINCON_111")));
    }

    #[test]
    fn test_add_and_remove_guard_the_current_coordinator() {
        let (group, kitchen) = group_after_coordination_moved_to_kitchen();

        assert!(matches!(
            group.add_speaker(&kitchen),
            Err(SdkError::InvalidOperation(_))
        ));
        assert!(matches!(
            group.remove_speaker(&kitchen),
            Err(SdkError::InvalidOperation(_))
        ));
    }

    /// Compile-time assertion that the group lifecycle signatures are correct.
    ///
    /// Never called, for the same reason as `_assert_group_action_signatures`.
    /// Actual behavior is covered by
    /// `test_add_speaker_rejects_coordinator_self_add`,
    /// `test_remove_speaker_rejects_coordinator_removal` and
    /// `test_dissolve_standalone_returns_empty_result`, all of which assert on
    /// paths that return before any network call.
    #[allow(dead_code)]
    fn _assert_group_lifecycle_signatures(group: &Group, member: &Speaker) {
        fn assert_void(_r: Result<(), SdkError>) {}
        fn assert_change_result(_r: GroupChangeResult) {}

        assert_void(group.add_speaker(member));
        assert_void(group.remove_speaker(member));
        assert_change_result(group.dissolve());
    }

    /// A Group made while Living Room was standalone, after Kitchen (at
    /// `kitchen_ip`) joined it under the same group id.
    fn group_after_kitchen_joined(kitchen_ip: &str) -> Group {
        let state_manager = create_test_state_manager_with_speakers(vec![
            ("RINCON_111", "Living Room", "192.168.1.100"),
            ("RINCON_222", "Kitchen", kitchen_ip),
        ]);
        let id = GroupId::new("RINCON_111:1");
        let living_room = SpeakerId::new("RINCON_111");
        let group = Group::from_info(
            GroupInfo::new(id.clone(), living_room.clone(), vec![living_room.clone()]),
            Arc::clone(&state_manager),
            SonosClient::new(),
        )
        .unwrap();
        state_manager.initialize(sonos_state::Topology {
            speakers: vec![],
            groups: vec![GroupInfo::new(
                id,
                living_room.clone(),
                vec![living_room, SpeakerId::new("RINCON_222")],
            )],
        });
        group
    }

    #[test]
    fn test_membership_follows_the_store() {
        let group = group_after_kitchen_joined("192.168.1.101");
        let kitchen = SpeakerId::new("RINCON_222");

        assert!(group.member_ids().contains(&kitchen));
        assert_eq!(group.member_count(), 2);
        assert!(!group.is_standalone());
        assert!(group.members().iter().any(|m| m.id == kitchen));
    }

    /// Kitchen is on loopback, where under the port lock nothing answers on 1400: the
    /// attempt fails at once, but it is made.
    #[test]
    fn test_dissolve_removes_a_member_that_joined_later() {
        let _port = crate::speaker_port();
        let group = group_after_kitchen_joined("127.0.0.1");

        let result = group.dissolve();
        let tried: Vec<_> = result
            .succeeded
            .iter()
            .chain(result.failed.iter().map(|(id, _)| id))
            .collect();
        assert_eq!(tried, vec![&SpeakerId::new("RINCON_222")]);
    }

    #[test]
    fn test_dissolve_standalone_returns_empty_result() {
        let group = create_test_group();
        let result = group.dissolve();
        assert!(result.is_success());
        assert!(result.succeeded.is_empty());
        assert!(result.failed.is_empty());
    }
}
