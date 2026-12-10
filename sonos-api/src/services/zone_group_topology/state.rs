//! Canonical ZoneGroupTopology service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use super::events::ZoneGroupInfo;
use crate::SonosClient;

/// Complete ZoneGroupTopology service state.
///
/// Canonical type used by both UPnP event streaming and polling.
/// Reuses existing public types from events.rs for zone group data.
///
/// `#[non_exhaustive]`, so a new topology variable is not a breaking change.
/// Outside this crate, build one with [`ZoneGroupTopologyState::new`]; a
/// struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::zone_group_topology::ZoneGroupTopologyState;
///
/// let state = ZoneGroupTopologyState { zone_groups: vec![] };
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ZoneGroupTopologyState {
    /// Complete zone group topology data
    pub zone_groups: Vec<ZoneGroupInfo>,
    /// The `AvailableSoftwareUpdate` variable: the newest firmware the
    /// household can install, as raw `UpdateItem` XML
    /// (`<UpdateItem Type="Software" Version="98.1-83231" .../>`), or `""`
    /// when there is none. Every speaker reports the same value.
    ///
    /// `None` when this state does not say: a NOTIFY that carries other
    /// variables only, or a [`poll`], since no read-only action returns it.
    pub available_software_update: Option<String>,
}

impl ZoneGroupTopologyState {
    pub fn new(zone_groups: Vec<ZoneGroupInfo>) -> Self {
        Self {
            zone_groups,
            available_software_update: None,
        }
    }
}

/// Poll a speaker for complete ZoneGroupTopology state.
///
/// Calls GetZoneGroupState and parses the raw XML into structured topology data.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<ZoneGroupTopologyState> {
    let response = client.execute_enhanced(ip, super::get_zone_group_state_operation().build()?)?;

    let zone_groups = super::events::parse_zone_group_state_xml(&response.zone_group_state)?;

    Ok(ZoneGroupTopologyState::new(zone_groups))
}
