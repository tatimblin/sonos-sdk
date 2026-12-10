//! HTControl service operations

use crate::operation::{define_operation_with_response, define_upnp_operation, response_text};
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
// SET IR REPEATER STATE
// =============================================================================

define_upnp_operation! {
    operation: SetIRRepeaterStateOperation,
    action: "SetIRRepeaterState",
    service: HTControl,
    request: {
        desired_ir_repeater_state: String,
    },
    response: (),
    payload: |req| format!(
        "<InstanceID>{}</InstanceID><DesiredIRRepeaterState>{}</DesiredIRRepeaterState>",
        req.instance_id,
        req.desired_ir_repeater_state
    ),
    parse: |_xml| Ok(()),
}

impl Validate for SetIRRepeaterStateOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        match self.desired_ir_repeater_state.as_str() {
            "On" | "Off" | "Disabled" => Ok(()),
            other => Err(crate::operation::ValidationError::Custom {
                parameter: "desired_ir_repeater_state".to_string(),
                message: format!(
                    "Invalid IR repeater state '{other}'. Must be On, Off or Disabled"
                ),
            }),
        }
    }
}

pub use set_i_r_repeater_state_operation as set_ir_repeater_state;

// =============================================================================
// LED FEEDBACK
// =============================================================================
//
// `On`/`Off` on the wire, read and written here as `bool`. Not evented:
// setting it sends no NOTIFY at all.

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct GetLEDFeedbackStateOperationRequest {
    pub instance_id: u32,
}

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GetLEDFeedbackStateResponse {
    /// `true` when the status light flashes to acknowledge a remote command.
    pub led_feedback_state: bool,
}

pub struct GetLEDFeedbackStateOperation;

impl crate::operation::UPnPOperation for GetLEDFeedbackStateOperation {
    type Request = GetLEDFeedbackStateOperationRequest;
    type Response = GetLEDFeedbackStateResponse;

    const SERVICE: crate::service::Service = crate::service::Service::HTControl;
    const ACTION: &'static str = "GetLEDFeedbackState";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        request.validate(crate::operation::ValidationLevel::Basic)?;
        Ok(format!("<InstanceID>{}</InstanceID>", request.instance_id))
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        Ok(GetLEDFeedbackStateResponse {
            led_feedback_state: response_text(xml, "LEDFeedbackState")
                .is_some_and(|s| s.trim() == "On"),
        })
    }
}

pub fn get_led_feedback_state_operation(
) -> crate::operation::OperationBuilder<GetLEDFeedbackStateOperation> {
    crate::operation::OperationBuilder::new(GetLEDFeedbackStateOperationRequest { instance_id: 0 })
}

impl Validate for GetLEDFeedbackStateOperationRequest {}

pub use get_led_feedback_state_operation as get_led_feedback_state;

define_upnp_operation! {
    operation: SetLEDFeedbackStateOperation,
    action: "SetLEDFeedbackState",
    service: HTControl,
    request: {
        led_feedback_state: bool,
    },
    response: (),
    payload: |req| format!(
        "<InstanceID>{}</InstanceID><LEDFeedbackState>{}</LEDFeedbackState>",
        req.instance_id,
        if req.led_feedback_state { "On" } else { "Off" }
    ),
    parse: |_xml| Ok(()),
}

impl Validate for SetLEDFeedbackStateOperationRequest {}

pub use set_l_e_d_feedback_state_operation as set_led_feedback_state;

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

    #[test]
    fn set_ir_repeater_state_sends_the_mode() {
        let payload = |mode: &str| {
            SetIRRepeaterStateOperation::build_payload(
                set_ir_repeater_state(mode.to_string())
                    .build()
                    .unwrap()
                    .request(),
            )
            .unwrap()
        };
        assert_eq!(
            payload("Off"),
            "<InstanceID>0</InstanceID><DesiredIRRepeaterState>Off</DesiredIRRepeaterState>"
        );
        assert_eq!(
            set_ir_repeater_state("On".to_string())
                .build()
                .unwrap()
                .action(),
            "SetIRRepeaterState"
        );
    }

    #[test]
    fn set_ir_repeater_state_rejects_an_unknown_mode() {
        assert!(set_ir_repeater_state("on".to_string()).build().is_err());
    }

    #[test]
    fn get_led_feedback_state_reads_on_and_off() {
        // As a Playbar answered, 2026-12-09: the out-argument has no
        // `Current` prefix.
        let feedback = |state: &str| {
            let xml = format!(
                r#"<u:GetLEDFeedbackStateResponse xmlns:u="urn:schemas-upnp-org:service:HTControl:1"><LEDFeedbackState>{state}</LEDFeedbackState></u:GetLEDFeedbackStateResponse>"#
            );
            GetLEDFeedbackStateOperation::parse_response(&xml)
                .unwrap()
                .led_feedback_state
        };
        assert!(feedback("On"));
        assert!(!feedback("Off"));
    }

    #[test]
    fn set_led_feedback_state_sends_on_or_off() {
        let payload = |on| {
            SetLEDFeedbackStateOperation::build_payload(
                set_led_feedback_state(on).build().unwrap().request(),
            )
            .unwrap()
        };
        assert_eq!(
            payload(true),
            "<InstanceID>0</InstanceID><LEDFeedbackState>On</LEDFeedbackState>"
        );
        assert_eq!(
            payload(false),
            "<InstanceID>0</InstanceID><LEDFeedbackState>Off</LEDFeedbackState>"
        );
        assert_eq!(
            get_led_feedback_state().build().unwrap().action(),
            "GetLEDFeedbackState"
        );
        assert_eq!(
            set_led_feedback_state(true).build().unwrap().action(),
            "SetLEDFeedbackState"
        );
        assert_eq!(GetLEDFeedbackStateOperation::SERVICE, SERVICE);
    }
}
