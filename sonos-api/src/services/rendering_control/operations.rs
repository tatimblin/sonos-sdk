//! RenderingControl service operations
//!
//! This module provides operations for controlling audio rendering settings on individual
//! Sonos speakers. All operations use the `UPnPOperation` trait pattern.
//!
//! # Operations
//! - `get_volume` / `set_volume` - Get/set volume level (0-100)
//! - `set_relative_volume` - Adjust volume relatively (-100 to +100)
//! - `get_mute` / `set_mute` - Get/set mute state
//! - `get_bass` / `set_bass` - Get/set bass level (-10 to +10)
//! - `get_treble` / `set_treble` - Get/set treble level (-10 to +10)
//! - `get_loudness` / `set_loudness` - Get/set loudness compensation
//! - `get_output_fixed` - Whether the line-out is fixed (volume changes ignored)
//! - `get_room_calibration_status` / `set_room_calibration_status` - Get whether
//!   Trueplay is on and calibrated / turn it on or off
//! - `get_eq` / `set_eq` - Get/set a home theater setting ([`EqType`]): sub and
//!   surround levels, night mode, speech enhancement, audio delay

use crate::operation::{define_operation_with_response, define_upnp_operation};
use crate::operation::{parse_sonos_bool, response_text, validate_channel};
use crate::Validate;

// Operation with complex response parsing and channel validation
define_operation_with_response! {
    operation: GetVolumeOperation,
    action: "GetVolume",
    service: RenderingControl,
    request: {
        channel: String,
    },
    response: GetVolumeResponse {
        current_volume: u8,
    },
    xml_mapping: {
        current_volume: "CurrentVolume",
    },
}

// Custom validation implementation for GetVolumeOperation (channel validation)
impl Validate for GetVolumeOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        validate_channel(&self.channel)
    }
}

// Operation with volume range validation and channel validation
define_upnp_operation! {
    operation: SetVolumeOperation,
    action: "SetVolume",
    service: RenderingControl,
    request: {
        channel: String,
        desired_volume: u8,
    },
    response: (),
    payload: |req| {
        format!(
            "<InstanceID>{}</InstanceID><Channel>{}</Channel><DesiredVolume>{}</DesiredVolume>",
            req.instance_id, req.channel, req.desired_volume
        )
    },
    parse: |_xml| Ok(()),
}

// Custom validation implementation for SetVolumeOperation (range + channel validation)
impl Validate for SetVolumeOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        if self.desired_volume > 100 {
            return Err(crate::operation::ValidationError::range_error(
                "desired_volume",
                0,
                100,
                self.desired_volume,
            ));
        }
        validate_channel(&self.channel)
    }
}

// Operation with adjustment range validation, channel validation, and response parsing
define_operation_with_response! {
    operation: SetRelativeVolumeOperation,
    action: "SetRelativeVolume",
    service: RenderingControl,
    request: {
        channel: String,
        adjustment: i8,
    },
    response: SetRelativeVolumeResponse {
        new_volume: u8,
    },
    xml_mapping: {
        new_volume: "NewVolume",
    },
}

// Custom validation implementation for SetRelativeVolumeOperation (range + channel validation)
impl Validate for SetRelativeVolumeOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        // i8 range is already enforced by type, but we can check reasonable bounds
        if self.adjustment < -100 || self.adjustment > 100 {
            return Err(crate::operation::ValidationError::range_error(
                "adjustment",
                -100,
                100,
                self.adjustment,
            ));
        }
        validate_channel(&self.channel)
    }
}

// =============================================================================
// GET MUTE
// =============================================================================

// Manual implementation because Sonos returns "0"/"1" for bools, not "true"/"false",
// and the define_operation_with_response! macro's .parse::<bool>() only handles "true"/"false".
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct GetMuteOperationRequest {
    pub channel: String,
    pub instance_id: u32,
}

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GetMuteResponse {
    pub current_mute: bool,
}

pub struct GetMuteOperation;

impl crate::operation::UPnPOperation for GetMuteOperation {
    type Request = GetMuteOperationRequest;
    type Response = GetMuteResponse;

    const SERVICE: crate::service::Service = crate::service::Service::RenderingControl;
    const ACTION: &'static str = "GetMute";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        request.validate(crate::operation::ValidationLevel::Basic)?;
        Ok(format!(
            "<InstanceID>{}</InstanceID><Channel>{}</Channel>",
            request.instance_id, request.channel
        ))
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        Ok(GetMuteResponse {
            current_mute: parse_sonos_bool(xml, "CurrentMute"),
        })
    }
}

pub fn get_mute_operation(channel: String) -> crate::operation::OperationBuilder<GetMuteOperation> {
    let request = GetMuteOperationRequest {
        channel,
        instance_id: 0,
    };
    crate::operation::OperationBuilder::new(request)
}

impl Validate for GetMuteOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        validate_channel(&self.channel)
    }
}

pub use get_mute_operation as get_mute;

// =============================================================================
// SET MUTE
// =============================================================================

define_upnp_operation! {
    operation: SetMuteOperation,
    action: "SetMute",
    service: RenderingControl,
    request: {
        channel: String,
        desired_mute: bool,
    },
    response: (),
    payload: |req| {
        format!(
            "<InstanceID>{}</InstanceID><Channel>{}</Channel><DesiredMute>{}</DesiredMute>",
            req.instance_id, req.channel, if req.desired_mute { "1" } else { "0" }
        )
    },
    parse: |_xml| Ok(()),
}

impl Validate for SetMuteOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        validate_channel(&self.channel)
    }
}

pub use set_mute_operation as set_mute;

// =============================================================================
// GET BASS
// =============================================================================

define_operation_with_response! {
    operation: GetBassOperation,
    action: "GetBass",
    service: RenderingControl,
    request: {},
    response: GetBassResponse {
        current_bass: i8,
    },
    xml_mapping: {
        current_bass: "CurrentBass",
    },
}

impl Validate for GetBassOperationRequest {}

pub use get_bass_operation as get_bass;

// =============================================================================
// SET BASS
// =============================================================================

define_upnp_operation! {
    operation: SetBassOperation,
    action: "SetBass",
    service: RenderingControl,
    request: {
        desired_bass: i8,
    },
    response: (),
    payload: |req| {
        format!(
            "<InstanceID>{}</InstanceID><DesiredBass>{}</DesiredBass>",
            req.instance_id, req.desired_bass
        )
    },
    parse: |_xml| Ok(()),
}

impl Validate for SetBassOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        if self.desired_bass < -10 || self.desired_bass > 10 {
            return Err(crate::operation::ValidationError::range_error(
                "desired_bass",
                -10,
                10,
                self.desired_bass,
            ));
        }
        Ok(())
    }
}

pub use set_bass_operation as set_bass;

// =============================================================================
// GET TREBLE
// =============================================================================

define_operation_with_response! {
    operation: GetTrebleOperation,
    action: "GetTreble",
    service: RenderingControl,
    request: {},
    response: GetTrebleResponse {
        current_treble: i8,
    },
    xml_mapping: {
        current_treble: "CurrentTreble",
    },
}

impl Validate for GetTrebleOperationRequest {}

pub use get_treble_operation as get_treble;

// =============================================================================
// SET TREBLE
// =============================================================================

define_upnp_operation! {
    operation: SetTrebleOperation,
    action: "SetTreble",
    service: RenderingControl,
    request: {
        desired_treble: i8,
    },
    response: (),
    payload: |req| {
        format!(
            "<InstanceID>{}</InstanceID><DesiredTreble>{}</DesiredTreble>",
            req.instance_id, req.desired_treble
        )
    },
    parse: |_xml| Ok(()),
}

impl Validate for SetTrebleOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        if self.desired_treble < -10 || self.desired_treble > 10 {
            return Err(crate::operation::ValidationError::range_error(
                "desired_treble",
                -10,
                10,
                self.desired_treble,
            ));
        }
        Ok(())
    }
}

pub use set_treble_operation as set_treble;

// =============================================================================
// GET LOUDNESS
// =============================================================================

// Manual implementation for bool "0"/"1" parsing (same reason as GetMute).
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct GetLoudnessOperationRequest {
    pub channel: String,
    pub instance_id: u32,
}

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GetLoudnessResponse {
    pub current_loudness: bool,
}

pub struct GetLoudnessOperation;

impl crate::operation::UPnPOperation for GetLoudnessOperation {
    type Request = GetLoudnessOperationRequest;
    type Response = GetLoudnessResponse;

    const SERVICE: crate::service::Service = crate::service::Service::RenderingControl;
    const ACTION: &'static str = "GetLoudness";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        request.validate(crate::operation::ValidationLevel::Basic)?;
        Ok(format!(
            "<InstanceID>{}</InstanceID><Channel>{}</Channel>",
            request.instance_id, request.channel
        ))
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        Ok(GetLoudnessResponse {
            current_loudness: parse_sonos_bool(xml, "CurrentLoudness"),
        })
    }
}

pub fn get_loudness_operation(
    channel: String,
) -> crate::operation::OperationBuilder<GetLoudnessOperation> {
    let request = GetLoudnessOperationRequest {
        channel,
        instance_id: 0,
    };
    crate::operation::OperationBuilder::new(request)
}

impl Validate for GetLoudnessOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        validate_channel(&self.channel)
    }
}

pub use get_loudness_operation as get_loudness;

// =============================================================================
// SET LOUDNESS
// =============================================================================

define_upnp_operation! {
    operation: SetLoudnessOperation,
    action: "SetLoudness",
    service: RenderingControl,
    request: {
        channel: String,
        desired_loudness: bool,
    },
    response: (),
    payload: |req| {
        format!(
            "<InstanceID>{}</InstanceID><Channel>{}</Channel><DesiredLoudness>{}</DesiredLoudness>",
            req.instance_id, req.channel, if req.desired_loudness { "1" } else { "0" }
        )
    },
    parse: |_xml| Ok(()),
}

impl Validate for SetLoudnessOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        validate_channel(&self.channel)
    }
}

pub use set_loudness_operation as set_loudness;

// =============================================================================
// GET OUTPUT FIXED
// =============================================================================

// Manual implementation for bool "0"/"1" parsing (same reason as GetMute).
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct GetOutputFixedOperationRequest {
    pub instance_id: u32,
}

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GetOutputFixedResponse {
    /// `true` when the line-out is fixed: the speaker ignores volume changes
    /// and leaves volume to the amplifier it feeds.
    pub current_fixed: bool,
}

pub struct GetOutputFixedOperation;

impl crate::operation::UPnPOperation for GetOutputFixedOperation {
    type Request = GetOutputFixedOperationRequest;
    type Response = GetOutputFixedResponse;

    const SERVICE: crate::service::Service = crate::service::Service::RenderingControl;
    const ACTION: &'static str = "GetOutputFixed";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        request.validate(crate::operation::ValidationLevel::Basic)?;
        Ok(format!("<InstanceID>{}</InstanceID>", request.instance_id))
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        Ok(GetOutputFixedResponse {
            current_fixed: parse_sonos_bool(xml, "CurrentFixed"),
        })
    }
}

pub fn get_output_fixed_operation() -> crate::operation::OperationBuilder<GetOutputFixedOperation> {
    let request = GetOutputFixedOperationRequest { instance_id: 0 };
    crate::operation::OperationBuilder::new(request)
}

impl Validate for GetOutputFixedOperationRequest {}

pub use get_output_fixed_operation as get_output_fixed;

// =============================================================================
// GET / SET ROOM CALIBRATION STATUS (Trueplay)
// =============================================================================

// Manual implementation for bool "0"/"1" parsing (same reason as GetMute).
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct GetRoomCalibrationStatusOperationRequest {
    pub instance_id: u32,
}

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GetRoomCalibrationStatusResponse {
    /// `true` while the speaker applies its Trueplay tuning
    /// (`SonarEnabled` in events).
    pub room_calibration_enabled: bool,
    /// `true` when the speaker holds a Trueplay calibration
    /// (`SonarCalibrationAvailable` in events).
    pub room_calibration_available: bool,
}

pub struct GetRoomCalibrationStatusOperation;

impl crate::operation::UPnPOperation for GetRoomCalibrationStatusOperation {
    type Request = GetRoomCalibrationStatusOperationRequest;
    type Response = GetRoomCalibrationStatusResponse;

    const SERVICE: crate::service::Service = crate::service::Service::RenderingControl;
    const ACTION: &'static str = "GetRoomCalibrationStatus";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        request.validate(crate::operation::ValidationLevel::Basic)?;
        Ok(format!("<InstanceID>{}</InstanceID>", request.instance_id))
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        Ok(GetRoomCalibrationStatusResponse {
            room_calibration_enabled: parse_sonos_bool(xml, "RoomCalibrationEnabled"),
            room_calibration_available: parse_sonos_bool(xml, "RoomCalibrationAvailable"),
        })
    }
}

pub fn get_room_calibration_status_operation(
) -> crate::operation::OperationBuilder<GetRoomCalibrationStatusOperation> {
    let request = GetRoomCalibrationStatusOperationRequest { instance_id: 0 };
    crate::operation::OperationBuilder::new(request)
}

impl Validate for GetRoomCalibrationStatusOperationRequest {}

pub use get_room_calibration_status_operation as get_room_calibration_status;

define_upnp_operation! {
    operation: SetRoomCalibrationStatusOperation,
    action: "SetRoomCalibrationStatus",
    service: RenderingControl,
    request: {
        room_calibration_enabled: bool,
    },
    response: (),
    payload: |req| {
        format!(
            "<InstanceID>{}</InstanceID><RoomCalibrationEnabled>{}</RoomCalibrationEnabled>",
            req.instance_id, if req.room_calibration_enabled { "1" } else { "0" }
        )
    },
    parse: |_xml| Ok(()),
}

impl Validate for SetRoomCalibrationStatusOperationRequest {}

pub use set_room_calibration_status_operation as set_room_calibration_status;

// =============================================================================
// GET / SET EQ (home theater settings)
// =============================================================================

/// A home theater setting read with `GetEQ` and written with `SetEQ`.
///
/// Sonos doesn't document these; the names come from its controller and are
/// confirmed against a Playbar (firmware 17.2). A soundbar answers every type,
/// including the sub ones when no sub is bonded, so whether a setting applies
/// has to come from the topology.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EqType {
    /// Sub on (1) or off (0).
    SubEnable,
    /// Sub level, -15 to +15.
    SubGain,
    /// Surrounds on (1) or off (0).
    SurroundEnable,
    /// Surround level for TV, -15 to +15.
    SurroundLevel,
    /// Surround level for music, -15 to +15.
    MusicSurroundLevel,
    /// Surrounds for music: ambient (0) or full (1).
    SurroundMode,
    /// Night mode on (1) or off (0).
    NightMode,
    /// Speech enhancement level: 0 is off. Most soundbars use only 0 and 1
    /// (on); newer ones report 1 to 4 (low to max). A Playbar stores 2 to 4
    /// as given.
    DialogLevel,
    /// The separate speech enhancement switch of newer soundbars, 1 or 0.
    /// The Playbar and Amp always answer 0 and refuse `SetEQ` with UPnP 501.
    SpeechEnhanceEnabled,
    /// Audio delay (lip sync), 0 to 5.
    AudioDelay,
    /// Height (Atmos) channel level, -10 to +10. Players without height
    /// drivers answer it too; satellites answer UPnP error 803.
    HeightChannelLevel,
}

impl EqType {
    /// The `EQType` value sent to the speaker.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SubEnable => "SubEnable",
            Self::SubGain => "SubGain",
            Self::SurroundEnable => "SurroundEnable",
            Self::SurroundLevel => "SurroundLevel",
            Self::MusicSurroundLevel => "MusicSurroundLevel",
            Self::SurroundMode => "SurroundMode",
            Self::NightMode => "NightMode",
            Self::DialogLevel => "DialogLevel",
            Self::SpeechEnhanceEnabled => "SpeechEnhanceEnabled",
            Self::AudioDelay => "AudioDelay",
            Self::HeightChannelLevel => "HeightChannelLevel",
        }
    }

    /// The values `SetEQ` accepts for this type.
    pub fn range(self) -> std::ops::RangeInclusive<i32> {
        match self {
            Self::SubGain | Self::SurroundLevel | Self::MusicSurroundLevel => -15..=15,
            Self::HeightChannelLevel => -10..=10,
            Self::AudioDelay => 0..=5,
            Self::DialogLevel => 0..=4,
            Self::SubEnable
            | Self::SurroundEnable
            | Self::SurroundMode
            | Self::NightMode
            | Self::SpeechEnhanceEnabled => 0..=1,
        }
    }
}

impl std::fmt::Display for EqType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct GetEQOperationRequest {
    pub eq_type: EqType,
    pub instance_id: u32,
}

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct GetEQResponse {
    pub current_value: i32,
}

pub struct GetEQOperation;

impl crate::operation::UPnPOperation for GetEQOperation {
    type Request = GetEQOperationRequest;
    type Response = GetEQResponse;

    const SERVICE: crate::service::Service = crate::service::Service::RenderingControl;
    const ACTION: &'static str = "GetEQ";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        Ok(format!(
            "<InstanceID>{}</InstanceID><EQType>{}</EQType>",
            request.instance_id, request.eq_type
        ))
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        let text = response_text(xml, "CurrentValue").ok_or_else(|| {
            crate::error::ApiError::ParseError("GetEQ response has no CurrentValue".to_string())
        })?;
        let current_value = text.trim().parse().map_err(|_| {
            crate::error::ApiError::ParseError(format!(
                "GetEQ CurrentValue {text:?} is not a number"
            ))
        })?;
        Ok(GetEQResponse { current_value })
    }
}

pub fn get_eq_operation(eq_type: EqType) -> crate::operation::OperationBuilder<GetEQOperation> {
    crate::operation::OperationBuilder::new(GetEQOperationRequest {
        eq_type,
        instance_id: 0,
    })
}

impl Validate for GetEQOperationRequest {}

pub use get_eq_operation as get_eq;

#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct SetEQOperationRequest {
    pub eq_type: EqType,
    pub desired_value: i32,
    pub instance_id: u32,
}

pub struct SetEQOperation;

impl crate::operation::UPnPOperation for SetEQOperation {
    type Request = SetEQOperationRequest;
    type Response = ();

    const SERVICE: crate::service::Service = crate::service::Service::RenderingControl;
    const ACTION: &'static str = "SetEQ";

    fn build_payload(request: &Self::Request) -> Result<String, crate::operation::ValidationError> {
        request.validate(crate::operation::ValidationLevel::Basic)?;
        Ok(format!(
            "<InstanceID>{}</InstanceID><EQType>{}</EQType><DesiredValue>{}</DesiredValue>",
            request.instance_id, request.eq_type, request.desired_value
        ))
    }

    fn parse_response(_xml: &str) -> Result<Self::Response, crate::error::ApiError> {
        Ok(())
    }
}

pub fn set_eq_operation(
    eq_type: EqType,
    desired_value: i32,
) -> crate::operation::OperationBuilder<SetEQOperation> {
    crate::operation::OperationBuilder::new(SetEQOperationRequest {
        eq_type,
        desired_value,
        instance_id: 0,
    })
}

impl Validate for SetEQOperationRequest {
    fn validate_basic(&self) -> Result<(), crate::operation::ValidationError> {
        let range = self.eq_type.range();
        if !range.contains(&self.desired_value) {
            return Err(crate::operation::ValidationError::range_error(
                self.eq_type.as_str(),
                range.start(),
                range.end(),
                self.desired_value,
            ));
        }
        Ok(())
    }
}

pub use set_eq_operation as set_eq;

// Legacy convenience functions for backward compatibility
pub use get_volume_operation as get_volume;
pub use set_relative_volume_operation as set_relative_volume;
pub use set_volume_operation as set_volume;

/// Service identifier for RenderingControl
pub const SERVICE: crate::Service = crate::Service::RenderingControl;

/// Subscribe to RenderingControl events
///
/// This is a convenience function that subscribes to RenderingControl service events.
/// Events include volume changes, mute state changes, etc.
///
/// # Arguments
/// * `client` - The SonosClient to use for the subscription
/// * `ip` - The IP address of the Sonos device
/// * `callback_url` - URL where the device will send event notifications
///
/// # Returns
/// A managed subscription for RenderingControl events
///
/// # Example
/// ```rust,ignore
/// use sonos_api::{SonosClient, services::rendering_control};
///
/// let client = SonosClient::new();
/// let subscription = rendering_control::subscribe(
///     &client,
///     "192.168.1.100",
///     "http://192.168.1.50:8080/callback"
/// )?;
///
/// // Now RenderingControl events will be sent to your callback URL
/// // Execute control operations separately:
/// let vol_op = rendering_control::set_volume("Master".to_string(), 50).build()?;
/// client.execute_enhanced("192.168.1.100", vol_op)?;
/// ```
pub fn subscribe(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe(ip, SERVICE, callback_url)
}

/// Subscribe to RenderingControl events with custom timeout
///
/// Same as `subscribe()` but allows specifying a custom timeout.
///
/// # Arguments
/// * `client` - The SonosClient to use for the subscription
/// * `ip` - The IP address of the Sonos device
/// * `callback_url` - URL where the device will send event notifications
/// * `timeout_seconds` - How long the subscription should last
///
/// # Returns
/// A managed subscription for RenderingControl events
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
    fn test_volume_operations() {
        let get_vol = get_volume_operation("Master".to_string()).build().unwrap();
        assert_eq!(get_vol.request().channel, "Master");

        let set_vol = set_volume_operation("Master".to_string(), 75)
            .build()
            .unwrap();
        assert_eq!(set_vol.request().desired_volume, 75);
    }

    #[test]
    fn test_volume_validation() {
        let request = SetVolumeOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
            desired_volume: 150, // Invalid volume
        };
        assert!(request.validate_basic().is_err());

        let request = SetVolumeOperationRequest {
            instance_id: 0,
            channel: "Invalid".to_string(), // Invalid channel
            desired_volume: 50,
        };
        assert!(request.validate_basic().is_err());
    }

    #[test]
    fn test_relative_volume_validation() {
        let request = SetRelativeVolumeOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
            adjustment: 100, // Maximum valid adjustment within validation range
        };
        assert!(request.validate_basic().is_ok());

        // Test with invalid channel
        let request = SetRelativeVolumeOperationRequest {
            instance_id: 0,
            channel: "Invalid".to_string(),
            adjustment: 10,
        };
        assert!(request.validate_basic().is_err());
    }

    #[test]
    fn test_service_constant() {
        // Verify that SERVICE constant is correctly set
        assert_eq!(SERVICE, crate::Service::RenderingControl);
    }

    #[test]
    fn test_get_volume_payload() {
        let request = GetVolumeOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
        };
        let payload = GetVolumeOperation::build_payload(&request).unwrap();

        // Verify correct Sonos XML format with capitalized element names
        assert!(payload.contains("<InstanceID>0</InstanceID>"));
        assert!(payload.contains("<Channel>Master</Channel>"));
        assert_eq!(
            payload,
            "<InstanceID>0</InstanceID><Channel>Master</Channel>"
        );
    }

    /// Negative control: single-word request fields still get their element name
    /// derived by the macro, so adding the optional `request_xml_mapping:` block did
    /// not regress the call sites that were already correct.
    #[test]
    fn test_set_relative_volume_payload_element_names() {
        let request = SetRelativeVolumeOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
            adjustment: -5,
        };
        let payload = SetRelativeVolumeOperation::build_payload(&request).unwrap();
        assert_eq!(
            payload,
            "<InstanceID>0</InstanceID><Channel>Master</Channel><Adjustment>-5</Adjustment>"
        );
    }

    // =========================================================================
    // Mute operation tests
    // =========================================================================

    #[test]
    fn test_get_mute_builder() {
        let op = get_mute_operation("Master".to_string()).build().unwrap();
        assert_eq!(op.request().channel, "Master");
        assert_eq!(op.request().instance_id, 0);
    }

    #[test]
    fn test_get_mute_payload() {
        let request = GetMuteOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
        };
        let payload = GetMuteOperation::build_payload(&request).unwrap();
        assert_eq!(
            payload,
            "<InstanceID>0</InstanceID><Channel>Master</Channel>"
        );
    }

    #[test]
    fn test_get_mute_parse_response_true() {
        let xml_str = r#"<GetMuteResponse><CurrentMute>1</CurrentMute></GetMuteResponse>"#;
        let response = GetMuteOperation::parse_response(xml_str).unwrap();
        assert!(response.current_mute);
    }

    #[test]
    fn test_get_mute_parse_response_false() {
        let xml_str = r#"<GetMuteResponse><CurrentMute>0</CurrentMute></GetMuteResponse>"#;
        let response = GetMuteOperation::parse_response(xml_str).unwrap();
        assert!(!response.current_mute);
    }

    #[test]
    fn test_get_mute_rejects_invalid_channel() {
        let request = GetMuteOperationRequest {
            instance_id: 0,
            channel: "Invalid".to_string(),
        };
        assert!(request.validate_basic().is_err());
    }

    #[test]
    fn test_set_mute_builder() {
        let op = set_mute_operation("Master".to_string(), true)
            .build()
            .unwrap();
        assert!(op.request().desired_mute);
        assert_eq!(op.request().channel, "Master");
    }

    #[test]
    fn test_set_mute_payload_true() {
        let request = SetMuteOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
            desired_mute: true,
        };
        let payload = SetMuteOperation::build_payload(&request).unwrap();
        assert!(payload.contains("<DesiredMute>1</DesiredMute>"));
    }

    #[test]
    fn test_set_mute_payload_false() {
        let request = SetMuteOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
            desired_mute: false,
        };
        let payload = SetMuteOperation::build_payload(&request).unwrap();
        assert!(payload.contains("<DesiredMute>0</DesiredMute>"));
    }

    #[test]
    fn test_set_mute_rejects_invalid_channel() {
        let request = SetMuteOperationRequest {
            instance_id: 0,
            channel: "Invalid".to_string(),
            desired_mute: true,
        };
        assert!(request.validate_basic().is_err());
    }

    // =========================================================================
    // Bass operation tests
    // =========================================================================

    #[test]
    fn test_get_bass_builder() {
        let op = get_bass_operation().build().unwrap();
        assert_eq!(op.request().instance_id, 0);
    }

    #[test]
    fn test_get_bass_payload() {
        let request = GetBassOperationRequest { instance_id: 0 };
        let payload = GetBassOperation::build_payload(&request).unwrap();
        assert_eq!(payload, "<InstanceID>0</InstanceID>");
    }

    #[test]
    fn test_set_bass_builder() {
        let op = set_bass_operation(5).build().unwrap();
        assert_eq!(op.request().desired_bass, 5);
    }

    #[test]
    fn test_set_bass_payload() {
        let request = SetBassOperationRequest {
            instance_id: 0,
            desired_bass: -5,
        };
        let payload = SetBassOperation::build_payload(&request).unwrap();
        assert!(payload.contains("<DesiredBass>-5</DesiredBass>"));
    }

    #[test]
    fn test_set_bass_validation() {
        // Valid range
        let request = SetBassOperationRequest {
            instance_id: 0,
            desired_bass: -10,
        };
        assert!(request.validate_basic().is_ok());
        let request = SetBassOperationRequest {
            instance_id: 0,
            desired_bass: 10,
        };
        assert!(request.validate_basic().is_ok());

        // Out of range
        let request = SetBassOperationRequest {
            instance_id: 0,
            desired_bass: -11,
        };
        assert!(request.validate_basic().is_err());
        let request = SetBassOperationRequest {
            instance_id: 0,
            desired_bass: 11,
        };
        assert!(request.validate_basic().is_err());
    }

    // =========================================================================
    // Treble operation tests
    // =========================================================================

    #[test]
    fn test_get_treble_builder() {
        let op = get_treble_operation().build().unwrap();
        assert_eq!(op.request().instance_id, 0);
    }

    #[test]
    fn test_get_treble_payload() {
        let request = GetTrebleOperationRequest { instance_id: 0 };
        let payload = GetTrebleOperation::build_payload(&request).unwrap();
        assert_eq!(payload, "<InstanceID>0</InstanceID>");
    }

    #[test]
    fn test_set_treble_builder() {
        let op = set_treble_operation(-3).build().unwrap();
        assert_eq!(op.request().desired_treble, -3);
    }

    #[test]
    fn test_set_treble_payload() {
        let request = SetTrebleOperationRequest {
            instance_id: 0,
            desired_treble: 7,
        };
        let payload = SetTrebleOperation::build_payload(&request).unwrap();
        assert!(payload.contains("<DesiredTreble>7</DesiredTreble>"));
    }

    #[test]
    fn test_set_treble_validation() {
        let request = SetTrebleOperationRequest {
            instance_id: 0,
            desired_treble: -10,
        };
        assert!(request.validate_basic().is_ok());
        let request = SetTrebleOperationRequest {
            instance_id: 0,
            desired_treble: 10,
        };
        assert!(request.validate_basic().is_ok());

        let request = SetTrebleOperationRequest {
            instance_id: 0,
            desired_treble: -11,
        };
        assert!(request.validate_basic().is_err());
        let request = SetTrebleOperationRequest {
            instance_id: 0,
            desired_treble: 11,
        };
        assert!(request.validate_basic().is_err());
    }

    // =========================================================================
    // Loudness operation tests
    // =========================================================================

    #[test]
    fn test_get_eq_payload() {
        let op = get_eq_operation(EqType::MusicSurroundLevel)
            .build()
            .unwrap();
        assert_eq!(
            GetEQOperation::build_payload(op.request()).unwrap(),
            "<InstanceID>0</InstanceID><EQType>MusicSurroundLevel</EQType>"
        );
    }

    #[test]
    fn test_get_eq_parses_current_value() {
        // As the Playbar answers GetEQ for SurroundLevel.
        let xml = r#"<u:GetEQResponse xmlns:u="urn:schemas-upnp-org:service:RenderingControl:1"><CurrentValue>8</CurrentValue></u:GetEQResponse>"#;
        assert_eq!(
            GetEQOperation::parse_response(xml).unwrap().current_value,
            8
        );
        let negative = r#"<GetEQResponse><CurrentValue>-3</CurrentValue></GetEQResponse>"#;
        assert_eq!(
            GetEQOperation::parse_response(negative)
                .unwrap()
                .current_value,
            -3
        );
    }

    #[test]
    fn test_get_eq_rejects_missing_or_garbled_value() {
        assert!(GetEQOperation::parse_response("<GetEQResponse/>").is_err());
        let garbled = r#"<GetEQResponse><CurrentValue>loud</CurrentValue></GetEQResponse>"#;
        assert!(GetEQOperation::parse_response(garbled).is_err());
    }

    #[test]
    fn test_set_eq_payload() {
        let op = set_eq_operation(EqType::SubGain, -4).build().unwrap();
        assert_eq!(
            SetEQOperation::build_payload(op.request()).unwrap(),
            "<InstanceID>0</InstanceID><EQType>SubGain</EQType><DesiredValue>-4</DesiredValue>"
        );
    }

    #[test]
    fn test_set_eq_validates_each_types_range() {
        assert!(set_eq_operation(EqType::SurroundLevel, 15).build().is_ok());
        assert!(set_eq_operation(EqType::SurroundLevel, 16).build().is_err());
        assert!(set_eq_operation(EqType::SubGain, -16).build().is_err());
        assert!(set_eq_operation(EqType::NightMode, 1).build().is_ok());
        assert!(set_eq_operation(EqType::NightMode, 2).build().is_err());
        assert!(set_eq_operation(EqType::AudioDelay, 5).build().is_ok());
        assert!(set_eq_operation(EqType::AudioDelay, -1).build().is_err());
        assert!(set_eq_operation(EqType::HeightChannelLevel, -10)
            .build()
            .is_ok());
        assert!(set_eq_operation(EqType::HeightChannelLevel, 11)
            .build()
            .is_err());
        assert!(set_eq_operation(EqType::DialogLevel, 4).build().is_ok());
        assert!(set_eq_operation(EqType::DialogLevel, 5).build().is_err());
        assert!(set_eq_operation(EqType::SpeechEnhanceEnabled, 2)
            .build()
            .is_err());
    }

    #[test]
    fn test_get_loudness_builder() {
        let op = get_loudness_operation("Master".to_string())
            .build()
            .unwrap();
        assert_eq!(op.request().channel, "Master");
        assert_eq!(op.request().instance_id, 0);
    }

    #[test]
    fn test_get_loudness_payload() {
        let request = GetLoudnessOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
        };
        let payload = GetLoudnessOperation::build_payload(&request).unwrap();
        assert_eq!(
            payload,
            "<InstanceID>0</InstanceID><Channel>Master</Channel>"
        );
    }

    #[test]
    fn test_get_loudness_parse_response_true() {
        let xml_str =
            r#"<GetLoudnessResponse><CurrentLoudness>1</CurrentLoudness></GetLoudnessResponse>"#;
        let response = GetLoudnessOperation::parse_response(xml_str).unwrap();
        assert!(response.current_loudness);
    }

    #[test]
    fn test_get_loudness_parse_response_false() {
        let xml_str =
            r#"<GetLoudnessResponse><CurrentLoudness>0</CurrentLoudness></GetLoudnessResponse>"#;
        let response = GetLoudnessOperation::parse_response(xml_str).unwrap();
        assert!(!response.current_loudness);
    }

    #[test]
    fn test_get_loudness_rejects_invalid_channel() {
        let request = GetLoudnessOperationRequest {
            instance_id: 0,
            channel: "Invalid".to_string(),
        };
        assert!(request.validate_basic().is_err());
    }

    #[test]
    fn test_get_output_fixed_payload() {
        let op = get_output_fixed_operation().build().unwrap();
        let payload = GetOutputFixedOperation::build_payload(op.request()).unwrap();
        assert_eq!(payload, "<InstanceID>0</InstanceID>");
    }

    /// The response element is `CurrentFixed`, as a Playbar answered live.
    #[test]
    fn test_get_output_fixed_parse_response() {
        let fixed = |val: &str| {
            let xml = format!(
                "<u:GetOutputFixedResponse><CurrentFixed>{val}</CurrentFixed></u:GetOutputFixedResponse>"
            );
            GetOutputFixedOperation::parse_response(&xml)
                .unwrap()
                .current_fixed
        };
        assert!(fixed("1"));
        assert!(!fixed("0"));
    }

    /// The response shape a Playbar with Trueplay on, and a Roam with no
    /// calibration, answered live.
    #[test]
    fn test_get_room_calibration_status_parse_response() {
        let status = |enabled: &str, available: &str| {
            let xml = format!(
                "<u:GetRoomCalibrationStatusResponse><RoomCalibrationEnabled>{enabled}</RoomCalibrationEnabled><RoomCalibrationAvailable>{available}</RoomCalibrationAvailable></u:GetRoomCalibrationStatusResponse>"
            );
            let r = GetRoomCalibrationStatusOperation::parse_response(&xml).unwrap();
            (r.room_calibration_enabled, r.room_calibration_available)
        };
        assert_eq!(status("1", "1"), (true, true));
        assert_eq!(status("0", "1"), (false, true));
        assert_eq!(status("0", "0"), (false, false));
    }

    #[test]
    fn test_room_calibration_status_payloads() {
        let get = get_room_calibration_status_operation().build().unwrap();
        assert_eq!(
            GetRoomCalibrationStatusOperation::build_payload(get.request()).unwrap(),
            "<InstanceID>0</InstanceID>"
        );
        let set = |enabled| {
            let op = set_room_calibration_status_operation(enabled)
                .build()
                .unwrap();
            SetRoomCalibrationStatusOperation::build_payload(op.request()).unwrap()
        };
        assert_eq!(
            set(true),
            "<InstanceID>0</InstanceID><RoomCalibrationEnabled>1</RoomCalibrationEnabled>"
        );
        assert_eq!(
            set(false),
            "<InstanceID>0</InstanceID><RoomCalibrationEnabled>0</RoomCalibrationEnabled>"
        );
    }

    #[test]
    fn test_set_loudness_builder() {
        let op = set_loudness_operation("Master".to_string(), true)
            .build()
            .unwrap();
        assert!(op.request().desired_loudness);
        assert_eq!(op.request().channel, "Master");
    }

    #[test]
    fn test_set_loudness_payload_true() {
        let request = SetLoudnessOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
            desired_loudness: true,
        };
        let payload = SetLoudnessOperation::build_payload(&request).unwrap();
        assert!(payload.contains("<DesiredLoudness>1</DesiredLoudness>"));
    }

    #[test]
    fn test_set_loudness_payload_false() {
        let request = SetLoudnessOperationRequest {
            instance_id: 0,
            channel: "Master".to_string(),
            desired_loudness: false,
        };
        let payload = SetLoudnessOperation::build_payload(&request).unwrap();
        assert!(payload.contains("<DesiredLoudness>0</DesiredLoudness>"));
    }

    #[test]
    fn test_set_loudness_rejects_invalid_channel() {
        let request = SetLoudnessOperationRequest {
            instance_id: 0,
            channel: "Invalid".to_string(),
            desired_loudness: true,
        };
        assert!(request.validate_basic().is_err());
    }
}
