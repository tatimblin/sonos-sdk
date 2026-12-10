//! HTControl service operations

use crate::operation::define_operation_with_response;
use crate::Validate;

// =============================================================================
// GET IR REPEATER STATE
// =============================================================================

define_operation_with_response! {
    operation: GetIRRepeaterStateOperation,
    action: "GetIRRepeaterState",
    service: HTControl,
    request: {},
    response: GetIRRepeaterStateResponse {
        current_ir_repeater_state: String,
    },
    xml_mapping: {
        current_ir_repeater_state: "CurrentIRRepeaterState",
    },
}

impl Validate for GetIRRepeaterStateOperationRequest {}

pub use get_i_r_repeater_state_operation as get_ir_repeater_state;

// =============================================================================
// SERVICE CONSTANT AND SUBSCRIPTION HELPERS
// =============================================================================

/// Service constant for HTControl
pub const SERVICE: crate::Service = crate::Service::HTControl;

/// Subscribe to HTControl events
pub fn subscribe(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe(ip, SERVICE, callback_url)
}

/// Subscribe to HTControl events with custom timeout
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
    fn get_ir_repeater_state_reads_the_mode() {
        // As a Playbar answered, 2026-12-09.
        let xml = r#"<u:GetIRRepeaterStateResponse xmlns:u="urn:schemas-upnp-org:service:HTControl:1"><CurrentIRRepeaterState>On</CurrentIRRepeaterState></u:GetIRRepeaterStateResponse>"#;

        let response = GetIRRepeaterStateOperation::parse_response(xml).unwrap();

        assert_eq!(response.current_ir_repeater_state, "On");
    }

    #[test]
    fn get_ir_repeater_state_is_an_ht_control_action() {
        let op = get_ir_repeater_state().build().unwrap();
        assert_eq!(op.action(), "GetIRRepeaterState");
        assert_eq!(GetIRRepeaterStateOperation::SERVICE, SERVICE);
        assert_eq!(SERVICE, crate::Service::HTControl);
    }
}
