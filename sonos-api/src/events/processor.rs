//! Service-agnostic entry point for parsing UPnP event notifications
//!
//! Dispatches a NOTIFY body to the event type of the service it came from.

use crate::{Result, Service};
use std::any::Any;

/// Parses UPnP event notifications from any supported service
pub struct EventProcessor;

impl Default for EventProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl EventProcessor {
    /// Create a new event processor
    pub fn new() -> Self {
        Self
    }

    /// Parse a UPnP event notification body for `service`.
    ///
    /// Returns the service's event type, boxed: `AVTransportEvent`,
    /// `RenderingControlEvent`, `GroupRenderingControlEvent`,
    /// `ZoneGroupTopologyEvent`, `GroupManagementEvent`,
    /// `DevicePropertiesEvent`, `AlarmClockEvent`, `HTControlEvent`,
    /// `ContentDirectoryEvent`, `AudioInEvent` or `QueueEvent`. Downcast on
    /// `service`.
    pub fn process_upnp_event(
        &self,
        service: Service,
        event_xml: &str,
    ) -> Result<Box<dyn Any + Send + Sync>> {
        match service {
            Service::AVTransport => {
                let event = crate::services::av_transport::AVTransportEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
            Service::RenderingControl => {
                let event =
                    crate::services::rendering_control::RenderingControlEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
            Service::GroupRenderingControl => {
                let event =
                    crate::services::group_rendering_control::GroupRenderingControlEvent::from_xml(
                        event_xml,
                    )?;
                Ok(Box::new(event))
            }
            Service::ZoneGroupTopology => {
                let event = crate::services::zone_group_topology::ZoneGroupTopologyEvent::from_xml(
                    event_xml,
                )?;
                Ok(Box::new(event))
            }
            Service::GroupManagement => {
                let event =
                    crate::services::group_management::GroupManagementEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
            Service::DeviceProperties => {
                let event =
                    crate::services::device_properties::DevicePropertiesEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
            Service::AlarmClock => {
                let event = crate::services::alarm_clock::AlarmClockEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
            Service::HTControl => {
                let event = crate::services::ht_control::HTControlEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
            Service::ContentDirectory => {
                let event =
                    crate::services::content_directory::ContentDirectoryEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
            Service::AudioIn => {
                let event = crate::services::audio_in::AudioInEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
            Service::Queue => {
                let event = crate::services::queue::QueueEvent::from_xml(event_xml)?;
                Ok(Box::new(event))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_event_parsing_functionality() {
        let processor = EventProcessor::new();

        // Test AVTransport parsing
        let av_xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;TransportState val="PLAYING"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let result = processor.process_upnp_event(Service::AVTransport, av_xml);

        assert!(result.is_ok());

        // Test RenderingControl parsing
        let rc_xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;Volume val="50"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let result = processor.process_upnp_event(Service::RenderingControl, rc_xml);

        assert!(result.is_ok());

        // Test GroupRenderingControl parsing (direct properties, NOT LastChange)
        let grc_xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><GroupVolume>14</GroupVolume></e:property><e:property><GroupMute>0</GroupMute></e:property><e:property><GroupVolumeChangeable>1</GroupVolumeChangeable></e:property></e:propertyset>"#;

        let result = processor.process_upnp_event(Service::GroupRenderingControl, grc_xml);

        assert!(result.is_ok());
        let grc_event = result
            .unwrap()
            .downcast::<crate::services::group_rendering_control::GroupRenderingControlEvent>()
            .expect("Should downcast to GroupRenderingControlEvent");
        assert_eq!(grc_event.group_volume(), Some(14));
        assert_eq!(grc_event.group_mute(), Some(false));
        assert_eq!(grc_event.group_volume_changeable(), Some(true));
    }
}
