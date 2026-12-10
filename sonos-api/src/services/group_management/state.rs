//! Canonical GroupManagement service state type.
//!
//! Used by UPnP event streaming (via `into_state()`).
//! No `poll()` function — GroupManagement is an action-only service with no Get operations.

use serde::{Deserialize, Serialize};

/// Complete GroupManagement service state.
///
/// Canonical type used by UPnP event streaming.
/// GroupManagement has no Get operations, so polling returns a stable empty state.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `GroupManagementState::default()` (every field
/// empty) and set the fields you need:
///
/// ```
/// use sonos_api::services::group_management::state::GroupManagementState;
///
/// let mut state = GroupManagementState::default();
/// state.local_group_uuid = Some("RINCON_1:1".to_string());
/// ```
///
/// A struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::group_management::state::GroupManagementState;
///
/// let state = GroupManagementState {
///     local_group_uuid: Some("RINCON_1:1".to_string()),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct GroupManagementState {
    /// Whether the group coordinator is local to this device
    pub group_coordinator_is_local: Option<bool>,

    /// UUID of the local group
    pub local_group_uuid: Option<String>,

    /// Whether volume should be reset after ungrouping
    pub reset_volume_after: Option<bool>,

    /// Virtual line-in group identifier
    pub virtual_line_in_group_id: Option<String>,

    /// Volume AV transport URI for the group
    pub volume_av_transport_uri: Option<String>,
}
