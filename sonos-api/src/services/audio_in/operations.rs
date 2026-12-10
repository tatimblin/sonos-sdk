//! AudioIn service operations

use crate::operation::define_operation_with_response;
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
}
