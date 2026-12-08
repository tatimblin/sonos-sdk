//! Event processing and streaming
//!
//! This module handles event processing, enrichment, and provides the iterator interface
//! for consuming events. It supports both UPnP events and synthetic polling events,
//! providing transparent switching between event sources.

pub(crate) mod iterator;
pub(crate) mod processor;
pub mod types;

pub use types::{
    // Re-export sonos-api state types for convenience
    AVTransportState,
    EnrichedEvent,
    EventData,
    EventSource,
    GroupManagementState,
    GroupRenderingControlState,
    NetworkInfo,
    RenderingControlState,
    SatelliteInfo,
    // Re-export topology sub-types
    ZoneGroupInfo,
    ZoneGroupMemberInfo,
    ZoneGroupTopologyState,
};
