//! DeviceProperties service operations

use crate::operation::define_operation_with_response;
use crate::Validate;

// =============================================================================
// GET ZONE ATTRIBUTES
// =============================================================================

define_operation_with_response! {
    operation: GetZoneAttributesOperation,
    action: "GetZoneAttributes",
    service: DeviceProperties,
    request: {},
    response: GetZoneAttributesResponse {
        current_zone_name: String,
        current_icon: String,
        current_configuration: String,
    },
    xml_mapping: {
        current_zone_name: "CurrentZoneName",
        current_icon: "CurrentIcon",
        current_configuration: "CurrentConfiguration",
    },
}

impl Validate for GetZoneAttributesOperationRequest {}

pub use get_zone_attributes_operation as get_zone_attributes;

// =============================================================================
// SERVICE CONSTANT AND SUBSCRIPTION HELPERS
// =============================================================================

/// Service constant for DeviceProperties
pub const SERVICE: crate::Service = crate::Service::DeviceProperties;

/// Subscribe to DeviceProperties events
pub fn subscribe(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe(ip, SERVICE, callback_url)
}

/// Subscribe to DeviceProperties events with custom timeout
pub fn subscribe_with_timeout(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
    timeout_seconds: u32,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe_with_timeout(ip, SERVICE, callback_url, timeout_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::UPnPOperation;

    #[test]
    fn get_zone_attributes_reads_each_argument() {
        // As a Playbar answered, 2026-12-09.
        let xml = r#"<u:GetZoneAttributesResponse xmlns:u="urn:schemas-upnp-org:service:DeviceProperties:1"><CurrentZoneName>Basement</CurrentZoneName><CurrentIcon></CurrentIcon><CurrentConfiguration>1</CurrentConfiguration><CurrentTargetRoomName></CurrentTargetRoomName></u:GetZoneAttributesResponse>"#;

        let response = GetZoneAttributesOperation::parse_response(xml).unwrap();

        assert_eq!(response.current_zone_name, "Basement");
        assert_eq!(response.current_icon, "");
        assert_eq!(response.current_configuration, "1");
    }

    #[test]
    fn get_zone_attributes_is_a_device_properties_action() {
        let op = get_zone_attributes().build().unwrap();
        assert_eq!(op.action(), "GetZoneAttributes");
        assert_eq!(GetZoneAttributesOperation::SERVICE, SERVICE);
        assert_eq!(SERVICE, crate::Service::DeviceProperties);
    }
}
