//! AudioIn service operations

use crate::operation::{define_operation_with_response, define_upnp_operation, ValidationError};
use crate::Validate;

// =============================================================================
// GET LINE IN LEVEL
// =============================================================================

define_operation_with_response! {
    operation: GetLineInLevelOperation,
    action: "GetLineInLevel",
    service: AudioIn,
    request: {},
    response: GetLineInLevelResponse {
        current_left_line_in_level: i32,
        current_right_line_in_level: i32,
    },
    xml_mapping: {
        current_left_line_in_level: "CurrentLeftLineInLevel",
        current_right_line_in_level: "CurrentRightLineInLevel",
    },
}

impl Validate for GetLineInLevelOperationRequest {}

pub use get_line_in_level_operation as get_line_in_level;

// =============================================================================
// SET LINE IN LEVEL
// =============================================================================

/// The line-in levels the Sonos app offers ("Line-In Source Level" 1 to 10).
/// The service description gives no range, so this is the app's.
pub const LINE_IN_LEVEL_RANGE: std::ops::RangeInclusive<i32> = 1..=10;

define_upnp_operation! {
    operation: SetLineInLevelOperation,
    action: "SetLineInLevel",
    service: AudioIn,
    request: {
        desired_left_line_in_level: i32,
        desired_right_line_in_level: i32,
    },
    response: (),
    payload: |req| {
        format!(
            "<InstanceID>{}</InstanceID><DesiredLeftLineInLevel>{}</DesiredLeftLineInLevel><DesiredRightLineInLevel>{}</DesiredRightLineInLevel>",
            req.instance_id, req.desired_left_line_in_level, req.desired_right_line_in_level
        )
    },
    parse: |_xml| Ok(()),
}

impl Validate for SetLineInLevelOperationRequest {
    fn validate_basic(&self) -> Result<(), ValidationError> {
        for (parameter, level) in [
            (
                "desired_left_line_in_level",
                self.desired_left_line_in_level,
            ),
            (
                "desired_right_line_in_level",
                self.desired_right_line_in_level,
            ),
        ] {
            if !LINE_IN_LEVEL_RANGE.contains(&level) {
                return Err(ValidationError::range_error(
                    parameter,
                    LINE_IN_LEVEL_RANGE.start(),
                    LINE_IN_LEVEL_RANGE.end(),
                    level,
                ));
            }
        }
        Ok(())
    }
}

pub use set_line_in_level_operation as set_line_in_level;

// =============================================================================
// SERVICE CONSTANT AND SUBSCRIPTION HELPERS
// =============================================================================

/// Service constant for AudioIn
pub const SERVICE: crate::Service = crate::Service::AudioIn;

/// Subscribe to AudioIn events
pub fn subscribe(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe(ip, SERVICE, callback_url)
}

/// Subscribe to AudioIn events with custom timeout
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
    fn get_line_in_level_reads_both_channels() {
        // As Kitchen (Connect:Amp) answered, with the right channel changed.
        let xml = r#"<u:GetLineInLevelResponse xmlns:u="urn:schemas-upnp-org:service:AudioIn:1"><CurrentLeftLineInLevel>1</CurrentLeftLineInLevel><CurrentRightLineInLevel>3</CurrentRightLineInLevel></u:GetLineInLevelResponse>"#;

        let response = GetLineInLevelOperation::parse_response(xml).unwrap();

        assert_eq!(response.current_left_line_in_level, 1);
        assert_eq!(response.current_right_line_in_level, 3);
    }

    #[test]
    fn get_line_in_level_is_an_audio_in_action() {
        let op = get_line_in_level().build().unwrap();
        assert_eq!(op.action(), "GetLineInLevel");
        assert_eq!(GetLineInLevelOperation::SERVICE, SERVICE);
        assert_eq!(SERVICE, crate::Service::AudioIn);
    }

    #[test]
    fn set_line_in_level_sends_both_channels() {
        let op = set_line_in_level(2, 10).build().unwrap();

        assert_eq!(op.action(), "SetLineInLevel");
        assert_eq!(
            SetLineInLevelOperation::build_payload(op.request()).unwrap(),
            "<InstanceID>0</InstanceID><DesiredLeftLineInLevel>2</DesiredLeftLineInLevel><DesiredRightLineInLevel>10</DesiredRightLineInLevel>"
        );
    }

    #[test]
    fn set_line_in_level_refuses_a_level_outside_1_to_10() {
        for (left, right) in [(0, 1), (1, 0), (11, 1), (1, 11)] {
            assert!(
                set_line_in_level(left, right).build().is_err(),
                "{left}/{right} should be refused"
            );
        }
        assert!(set_line_in_level(1, 10).build().is_ok());
    }
}
