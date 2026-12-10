use crate::soap::SoapError;
use thiserror::Error;

/// High-level API errors for Sonos operations
///
/// This enum provides domain-specific error types that abstract away the underlying
/// SOAP communication details and provide meaningful error information for common
/// failure scenarios when controlling Sonos devices.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ApiError {
    /// Network communication error
    ///
    /// This error occurs when there are network-level issues communicating
    /// with the device, such as connection timeouts, DNS resolution failures,
    /// or the device being unreachable.
    ///
    /// After a connect to a device times out or finds it unreachable, requests
    /// to that device fail with this error at once, without network traffic,
    /// for the next 30 seconds; the message then says the device is unreachable.
    #[error("Network error: {0}")]
    NetworkError(String),

    /// Response parsing error
    ///
    /// This error occurs when the device returns a valid response but
    /// the response content cannot be parsed into the expected format.
    /// This covers XML parsing errors, unexpected response formats, and event parsing issues.
    #[error("Parse error: {0}")]
    ParseError(String),

    /// SOAP fault returned by device
    ///
    /// This error occurs when the device returns a SOAP fault response,
    /// indicating that the request was malformed or the operation failed.
    #[error("SOAP fault: error code {0}")]
    SoapFault(u16),

    /// Invalid parameter value
    ///
    /// This error is returned when an operation parameter has an invalid value.
    /// This covers volume out of range, invalid device states, malformed URLs, etc.
    #[error("Invalid parameter: {0}")]
    InvalidParameter(String),

    /// Subscription operation failed
    ///
    /// This error occurs when UPnP subscription operations (create, renew, unsubscribe) fail.
    /// This covers subscription failures, renewal failures, expired subscriptions, etc.
    #[error("Subscription error: {0}")]
    SubscriptionError(String),

    /// A UPnP event request (SUBSCRIBE, renewal or UNSUBSCRIBE) was answered
    /// with an HTTP error status.
    ///
    /// `412 Precondition Failed` on a renewal means the speaker no longer knows
    /// the subscription ID, typically because it rebooted, so the caller should
    /// subscribe again. SOAP control calls never return this variant: a device
    /// refusal there is a [`SoapFault`](Self::SoapFault).
    #[error("HTTP status {0}")]
    HttpStatus(u16),
}

impl ApiError {
    /// Create a subscription expired error (used by subscription management)
    pub fn subscription_expired() -> Self {
        Self::SubscriptionError("Subscription expired".to_string())
    }
}

/// Type alias for results that can return an ApiError
pub type Result<T> = std::result::Result<T, ApiError>;

/// Convert from the transport's error to ApiError
impl From<SoapError> for ApiError {
    fn from(error: SoapError) -> Self {
        match error {
            SoapError::Network(msg) => ApiError::NetworkError(msg),
            SoapError::Status(status) => ApiError::HttpStatus(status),
            SoapError::Parse(msg) => ApiError::ParseError(msg),
            // The device's `<errorDescription>` is intentionally dropped here:
            // widening the public `SoapFault` variant to carry it would be a
            // breaking change. It is logged by the SOAP layer at `debug`.
            SoapError::Fault { code, .. } => ApiError::SoapFault(code),
        }
    }
}

/// Convert from ValidationError to ApiError
impl From<crate::operation::ValidationError> for ApiError {
    fn from(validation_error: crate::operation::ValidationError) -> Self {
        match validation_error {
            crate::operation::ValidationError::InvalidValue {
                parameter,
                value,
                reason,
            } => ApiError::InvalidParameter(format!(
                "Invalid value '{value}' for parameter '{parameter}': {reason}"
            )),
            crate::operation::ValidationError::RangeError {
                parameter,
                value,
                min,
                max,
            } => ApiError::InvalidParameter(format!(
                "Parameter '{parameter}' value {value} is out of range [{min}, {max}]"
            )),
            crate::operation::ValidationError::Custom { parameter, message } => {
                ApiError::InvalidParameter(format!("Parameter '{parameter}': {message}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_subscription_expired() {
        let error = ApiError::subscription_expired();
        assert!(matches!(error, ApiError::SubscriptionError(_)));
        let error_str = format!("{error}");
        assert!(error_str.contains("expired"));
    }

    #[test]
    fn test_soap_error_conversion() {
        let soap_error = SoapError::Network("connection timeout".to_string());
        let api_error: ApiError = soap_error.into();
        assert!(matches!(api_error, ApiError::NetworkError(_)));

        let soap_error = SoapError::Parse("invalid XML".to_string());
        let api_error: ApiError = soap_error.into();
        assert!(matches!(api_error, ApiError::ParseError(_)));

        let api_error: ApiError = SoapError::Status(412).into();
        assert!(matches!(api_error, ApiError::HttpStatus(412)));

        let soap_error = SoapError::Fault {
            code: 500,
            description: None,
        };
        let api_error: ApiError = soap_error.into();
        assert!(matches!(api_error, ApiError::SoapFault(500)));

        // A described fault still maps to the code; description is dropped.
        let soap_error = SoapError::Fault {
            code: 402,
            description: Some("Invalid Args".to_string()),
        };
        let api_error: ApiError = soap_error.into();
        assert!(matches!(api_error, ApiError::SoapFault(402)));
    }

    #[test]
    fn test_error_display() {
        let network_err = ApiError::NetworkError("connection failed".to_string());
        assert_eq!(format!("{network_err}"), "Network error: connection failed");

        let parse_err = ApiError::ParseError("invalid XML".to_string());
        assert_eq!(format!("{parse_err}"), "Parse error: invalid XML");

        let soap_fault = ApiError::SoapFault(500);
        assert_eq!(format!("{soap_fault}"), "SOAP fault: error code 500");
    }
}
