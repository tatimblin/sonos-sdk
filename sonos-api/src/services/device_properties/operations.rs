//! DeviceProperties service operations

use crate::operation::{define_operation_with_response, define_upnp_operation, response_text};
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
// STATUS LIGHT AND BUTTON LOCK
// =============================================================================
//
// Both are `On`/`Off` strings on the wire, read and written here as `bool`.
// Neither is evented: setting one sends a NOTIFY in which no variable changed.

/// Whether an `On`/`Off` out-argument says `On`.
fn is_on(xml: &str, name: &str) -> bool {
    response_text(xml, name).is_some_and(|s| s.trim() == "On")
}

fn on_off(on: bool) -> &'static str {
    if on {
        "On"
    } else {
        "Off"
    }
}

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct GetLEDStateOperationRequest {
    pub instance_id: u32,
}

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GetLEDStateResponse {
    /// `true` when the status light is on.
    pub current_led_state: bool,
}

pub struct GetLEDStateOperation;

impl crate::operation::UPnPOperation for GetLEDStateOperation {
    type Request = GetLEDStateOperationRequest;
    type Response = GetLEDStateResponse;

    const SERVICE: crate::service::Service = crate::service::Service::DeviceProperties;
    const ACTION: &'static str = "GetLEDState";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        request.validate(crate::operation::ValidationLevel::Basic)?;
        Ok(format!("<InstanceID>{}</InstanceID>", request.instance_id))
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        Ok(GetLEDStateResponse {
            current_led_state: is_on(xml, "CurrentLEDState"),
        })
    }
}

pub fn get_led_state_operation() -> crate::operation::OperationBuilder<GetLEDStateOperation> {
    crate::operation::OperationBuilder::new(GetLEDStateOperationRequest { instance_id: 0 })
}

impl Validate for GetLEDStateOperationRequest {}

pub use get_led_state_operation as get_led_state;

define_upnp_operation! {
    operation: SetLEDStateOperation,
    action: "SetLEDState",
    service: DeviceProperties,
    request: {
        desired_led_state: bool,
    },
    response: (),
    payload: |req| format!(
        "<InstanceID>{}</InstanceID><DesiredLEDState>{}</DesiredLEDState>",
        req.instance_id,
        on_off(req.desired_led_state)
    ),
    parse: |_xml| Ok(()),
}

impl Validate for SetLEDStateOperationRequest {}

pub use set_l_e_d_state_operation as set_led_state;

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct GetButtonLockStateOperationRequest {
    pub instance_id: u32,
}

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GetButtonLockStateResponse {
    /// `true` when the speaker's physical buttons are locked.
    pub current_button_lock_state: bool,
}

pub struct GetButtonLockStateOperation;

impl crate::operation::UPnPOperation for GetButtonLockStateOperation {
    type Request = GetButtonLockStateOperationRequest;
    type Response = GetButtonLockStateResponse;

    const SERVICE: crate::service::Service = crate::service::Service::DeviceProperties;
    const ACTION: &'static str = "GetButtonLockState";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        request.validate(crate::operation::ValidationLevel::Basic)?;
        Ok(format!("<InstanceID>{}</InstanceID>", request.instance_id))
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        Ok(GetButtonLockStateResponse {
            current_button_lock_state: is_on(xml, "CurrentButtonLockState"),
        })
    }
}

pub fn get_button_lock_state_operation(
) -> crate::operation::OperationBuilder<GetButtonLockStateOperation> {
    crate::operation::OperationBuilder::new(GetButtonLockStateOperationRequest { instance_id: 0 })
}

impl Validate for GetButtonLockStateOperationRequest {}

pub use get_button_lock_state_operation as get_button_lock_state;

define_upnp_operation! {
    operation: SetButtonLockStateOperation,
    action: "SetButtonLockState",
    service: DeviceProperties,
    request: {
        desired_button_lock_state: bool,
    },
    response: (),
    payload: |req| format!(
        "<InstanceID>{}</InstanceID><DesiredButtonLockState>{}</DesiredButtonLockState>",
        req.instance_id,
        on_off(req.desired_button_lock_state)
    ),
    parse: |_xml| Ok(()),
}

impl Validate for SetButtonLockStateOperationRequest {}

pub use set_button_lock_state_operation as set_button_lock_state;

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

    #[test]
    fn get_led_state_reads_on_and_off() {
        // As a Playbar answered, 2026-12-09.
        let led = |state: &str| {
            let xml = format!(
                r#"<u:GetLEDStateResponse xmlns:u="urn:schemas-upnp-org:service:DeviceProperties:1"><CurrentLEDState>{state}</CurrentLEDState></u:GetLEDStateResponse>"#
            );
            GetLEDStateOperation::parse_response(&xml)
                .unwrap()
                .current_led_state
        };
        assert!(led("On"));
        assert!(!led("Off"));
    }

    #[test]
    fn get_button_lock_state_reads_on_and_off() {
        let locked = |state: &str| {
            let xml = format!(
                r#"<u:GetButtonLockStateResponse xmlns:u="urn:schemas-upnp-org:service:DeviceProperties:1"><CurrentButtonLockState>{state}</CurrentButtonLockState></u:GetButtonLockStateResponse>"#
            );
            GetButtonLockStateOperation::parse_response(&xml)
                .unwrap()
                .current_button_lock_state
        };
        assert!(locked("On"));
        assert!(!locked("Off"));
    }

    #[test]
    fn setters_send_on_or_off() {
        let led = |on| {
            SetLEDStateOperation::build_payload(set_led_state(on).build().unwrap().request())
                .unwrap()
        };
        assert_eq!(
            led(true),
            "<InstanceID>0</InstanceID><DesiredLEDState>On</DesiredLEDState>"
        );
        assert_eq!(
            led(false),
            "<InstanceID>0</InstanceID><DesiredLEDState>Off</DesiredLEDState>"
        );

        let lock = |on| {
            SetButtonLockStateOperation::build_payload(
                set_button_lock_state(on).build().unwrap().request(),
            )
            .unwrap()
        };
        assert_eq!(
            lock(true),
            "<InstanceID>0</InstanceID><DesiredButtonLockState>On</DesiredButtonLockState>"
        );
        assert_eq!(
            lock(false),
            "<InstanceID>0</InstanceID><DesiredButtonLockState>Off</DesiredButtonLockState>"
        );
    }

    #[test]
    fn status_light_and_button_lock_actions() {
        assert_eq!(get_led_state().build().unwrap().action(), "GetLEDState");
        assert_eq!(set_led_state(true).build().unwrap().action(), "SetLEDState");
        assert_eq!(
            get_button_lock_state().build().unwrap().action(),
            "GetButtonLockState"
        );
        assert_eq!(
            set_button_lock_state(true).build().unwrap().action(),
            "SetButtonLockState"
        );
        assert_eq!(GetLEDStateOperation::SERVICE, SERVICE);
        assert_eq!(GetButtonLockStateOperation::SERVICE, SERVICE);
    }
}
