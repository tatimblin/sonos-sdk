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
        alarm_clock::AlarmClockEvent, audio_in::AudioInEvent, av_transport::AVTransportEvent,
        content_directory::ContentDirectoryEvent, device_properties::DevicePropertiesEvent,
        group_management::GroupManagementEvent,
        group_rendering_control::GroupRenderingControlEvent, ht_control::HTControlEvent,
        queue::QueueEvent, rendering_control::RenderingControlEvent,
        zone_group_topology::ZoneGroupTopologyEvent,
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
        sonos_api::Service::DeviceProperties => EventData::DeviceProperties(
            api_event_data
                .downcast::<DevicePropertiesEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::AlarmClock => EventData::AlarmClock(
            api_event_data
                .downcast::<AlarmClockEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::HTControl => EventData::HTControl(
            api_event_data
                .downcast::<HTControlEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::ContentDirectory => EventData::ContentDirectory(
            api_event_data
                .downcast::<ContentDirectoryEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::AudioIn => EventData::AudioIn(
            api_event_data
                .downcast::<AudioInEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::Queue => EventData::Queue(
            api_event_data
                .downcast::<QueueEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        // New-service wildcard: `Service` is #[non_exhaustive], so rustc does not flag a
        // new service here. Give it an `EventData` variant and an arm above; until then
        // its NOTIFYs are logged at `warn` and dropped.
        _ => return Err(format!("no EventData for {service:?}: add an arm here")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonos_api::events::EventProcessor;
    use sonos_api::Service;

    #[test]
    fn device_properties_notify_becomes_its_state() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><ZoneName>Basement</ZoneName></e:property><e:property><Invisible>0</Invisible></e:property></e:propertyset>"#;
        let parsed = EventProcessor::new()
            .process_upnp_event(Service::DeviceProperties, body)
            .unwrap();

        let data = convert_api_event_data(Service::DeviceProperties, parsed).unwrap();

        let EventData::DeviceProperties(state) = data else {
            panic!("expected DeviceProperties, got {data:?}");
        };
        assert_eq!(state.zone_name.as_deref(), Some("Basement"));
        assert_eq!(state.invisible, Some(false));
    }

    #[test]
    fn alarm_clock_notify_becomes_its_state() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><AlarmListVersion>RINCON_5CAAFDAE58BD01400:3</AlarmListVersion></e:property></e:propertyset>"#;
        let parsed = EventProcessor::new()
            .process_upnp_event(Service::AlarmClock, body)
            .unwrap();

        let data = convert_api_event_data(Service::AlarmClock, parsed).unwrap();

        let EventData::AlarmClock(state) = data else {
            panic!("expected AlarmClock, got {data:?}");
        };
        assert_eq!(
            state.alarm_list_version.as_deref(),
            Some("RINCON_5CAAFDAE58BD01400:3")
        );
    }

    #[test]
    fn ht_control_notify_becomes_its_state() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><TOSLinkConnected>1</TOSLinkConnected></e:property><e:property><IRRepeaterState>Off</IRRepeaterState></e:property></e:propertyset>"#;
        let parsed = EventProcessor::new()
            .process_upnp_event(Service::HTControl, body)
            .unwrap();

        let data = convert_api_event_data(Service::HTControl, parsed).unwrap();

        let EventData::HTControl(state) = data else {
            panic!("expected HTControl, got {data:?}");
        };
        assert_eq!(state.toslink_connected, Some(true));
        assert_eq!(state.ir_repeater_state.as_deref(), Some("Off"));
    }

    #[test]
    fn content_directory_notify_becomes_its_state() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><FavoritesUpdateID>RINCON_5CAAFDAE58BD01400,6</FavoritesUpdateID></e:property></e:propertyset>"#;
        let parsed = EventProcessor::new()
            .process_upnp_event(Service::ContentDirectory, body)
            .unwrap();

        let data = convert_api_event_data(Service::ContentDirectory, parsed).unwrap();

        let EventData::ContentDirectory(state) = data else {
            panic!("expected ContentDirectory, got {data:?}");
        };
        assert_eq!(
            state.favorites_update_id.as_deref(),
            Some("RINCON_5CAAFDAE58BD01400,6")
        );
    }

    #[test]
    fn audio_in_notify_becomes_its_state() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LineInConnected Instance="0">1</LineInConnected></e:property><e:property><LeftLineInLevel>2</LeftLineInLevel></e:property><e:property><RightLineInLevel>3</RightLineInLevel></e:property></e:propertyset>"#;
        let parsed = EventProcessor::new()
            .process_upnp_event(Service::AudioIn, body)
            .unwrap();

        let data = convert_api_event_data(Service::AudioIn, parsed).unwrap();

        let EventData::AudioIn(state) = data else {
            panic!("expected AudioIn, got {data:?}");
        };
        assert_eq!(state.line_in_connected, Some(true));
        assert_eq!(state.left_line_in_level, Some(2));
        assert_eq!(state.right_line_in_level, Some(3));
    }

    #[test]
    fn queue_notify_becomes_its_state() {
        let body = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event xmlns=&quot;urn:schemas-sonos-com:metadata-1-0/Queue/&quot;&gt;&lt;QueueID val=&quot;0&quot;&gt;&lt;UpdateID val=&quot;2&quot;/&gt;&lt;/QueueID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;
        let parsed = EventProcessor::new()
            .process_upnp_event(Service::Queue, body)
            .unwrap();

        let data = convert_api_event_data(Service::Queue, parsed).unwrap();

        let EventData::Queue(state) = data else {
            panic!("expected Queue, got {data:?}");
        };
        assert_eq!(state.update_id, Some(2));
    }
}
