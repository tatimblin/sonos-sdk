//! Turns a parsed UPnP NOTIFY into the [`EventData`] for its service.
//!
//! Parsing is sonos-api's event processor; this converts its per-service event type
//! into the state type a poll also produces, so the consumer sees one type whatever
//! the source.

use crate::events::types::EventData;

/// Convert sonos-api's parsed event for `service` into its state.
pub(crate) fn convert_api_event_data(
    service: sonos_api::Service,
    api_event_data: Box<dyn std::any::Any + Send + Sync>,
) -> Result<EventData, String> {
    use sonos_api::services::{
        av_transport::AVTransportEvent, group_management::GroupManagementEvent,
        group_rendering_control::GroupRenderingControlEvent,
        rendering_control::RenderingControlEvent, zone_group_topology::ZoneGroupTopologyEvent,
    };

    let mismatch = |_| format!("Failed to downcast {service:?} event");

    Ok(match service {
        sonos_api::Service::AVTransport => EventData::AVTransport(
            api_event_data
                .downcast::<AVTransportEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::RenderingControl => EventData::RenderingControl(
            api_event_data
                .downcast::<RenderingControlEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::GroupRenderingControl => EventData::GroupRenderingControl(
            api_event_data
                .downcast::<GroupRenderingControlEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::ZoneGroupTopology => EventData::ZoneGroupTopology(
            api_event_data
                .downcast::<ZoneGroupTopologyEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::GroupManagement => EventData::GroupManagement(
            api_event_data
                .downcast::<GroupManagementEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        // New-service wildcard: `Service` is #[non_exhaustive], so rustc does not flag a
        // new service here. Give it an `EventData` variant and an arm above; until then
        // its NOTIFYs are logged at `warn` and dropped.
        _ => return Err(format!("no EventData for {service:?}: add an arm here")),
    })
}
