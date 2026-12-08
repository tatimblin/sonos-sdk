//! ZoneGroupTopology service for topology operations and events
//!
//! This service handles zone group topology operations and related events
//! (zone group changes, speaker joining/leaving groups, etc.).
//!
//! # Control Operations
//! ```rust,ignore
//! use sonos_api::services::zone_group_topology;
//!
//! let topology_op = zone_group_topology::get_zone_group_state().build()?;
//! let response = client.execute_enhanced("192.168.1.100", topology_op)?;
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = zone_group_topology::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::zone_group_topology::ZoneGroupTopologyEvent;
//!
//! let state = ZoneGroupTopologyEvent::from_xml(xml_content)?.into_state();
//! ```

pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event types
pub use events::{
    parse_zone_group_state_xml, NetworkInfo, SatelliteInfo, ZoneGroupInfo, ZoneGroupMemberInfo,
    ZoneGroupTopologyEvent,
};
pub use state::ZoneGroupTopologyState;
