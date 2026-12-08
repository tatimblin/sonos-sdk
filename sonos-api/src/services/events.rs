//! UPnP event subscription operations
//!
//! The GENA SUBSCRIBE / renew / UNSUBSCRIBE calls behind `ManagedSubscription`.
//! These use the HTTP-based subscription protocol rather than SOAP.

use crate::{Result, Service};

/// Subscribe operation for UPnP event subscriptions
///
/// This operation handles creating new UPnP event subscriptions for any service.
/// Unlike regular SOAP operations, this uses HTTP SUBSCRIBE method instead of POST.
pub(crate) struct SubscribeOperation;

/// Request for Subscribe operation
#[derive(Debug, Clone)]
pub(crate) struct SubscribeRequest {
    /// The callback URL where events should be sent
    pub(crate) callback_url: String,
    /// Requested subscription timeout in seconds
    pub(crate) timeout_seconds: u32,
}

/// Response for Subscribe operation
#[derive(Debug, Clone)]
pub(crate) struct SubscribeResponse {
    /// Subscription ID returned by the device
    pub(crate) sid: String,
    /// Actual timeout granted by the device (in seconds)
    pub(crate) timeout_seconds: u32,
}

impl SubscribeOperation {
    /// Execute a subscription request for a specific service
    ///
    /// This method uses the soap-client's subscribe functionality to create
    /// a UPnP event subscription for the specified service.
    ///
    /// # Arguments
    /// * `soap_client` - The SOAP client to use for the request
    /// * `ip` - Device IP address
    /// * `service` - The service to subscribe to
    /// * `request` - The subscription request parameters
    ///
    /// # Returns
    /// The subscription response containing SID and timeout
    pub(crate) fn execute(
        soap_client: &soap_client::SoapClient,
        ip: &str,
        service: Service,
        request: &SubscribeRequest,
    ) -> Result<SubscribeResponse> {
        let service_info = service.info();

        let subscription_response = soap_client.subscribe(
            ip,
            1400, // Standard Sonos port
            service_info.event_endpoint,
            &request.callback_url,
            request.timeout_seconds,
        )?;

        Ok(SubscribeResponse {
            sid: subscription_response.sid,
            timeout_seconds: subscription_response.timeout_seconds,
        })
    }
}

/// Unsubscribe operation for UPnP event subscriptions
///
/// This operation handles canceling existing UPnP event subscriptions for any service.
/// Unlike regular SOAP operations, this uses HTTP UNSUBSCRIBE method instead of POST.
pub(crate) struct UnsubscribeOperation;

/// Request for Unsubscribe operation
#[derive(Debug, Clone)]
pub(crate) struct UnsubscribeRequest {
    /// The subscription ID to cancel
    pub(crate) sid: String,
}

/// Response for Unsubscribe operation (empty - success is indicated by no error)
#[derive(Debug, Clone)]
pub(crate) struct UnsubscribeResponse;

impl UnsubscribeOperation {
    /// Execute an unsubscribe request for a specific service
    ///
    /// This method uses the soap-client's unsubscribe functionality to cancel
    /// an existing UPnP event subscription for the specified service.
    ///
    /// # Arguments
    /// * `soap_client` - The SOAP client to use for the request
    /// * `ip` - Device IP address
    /// * `service` - The service to unsubscribe from
    /// * `request` - The unsubscribe request parameters
    ///
    /// # Returns
    /// An empty response on success, or an error if the operation failed
    pub(crate) fn execute(
        soap_client: &soap_client::SoapClient,
        ip: &str,
        service: Service,
        request: &UnsubscribeRequest,
    ) -> Result<UnsubscribeResponse> {
        let service_info = service.info();

        soap_client.unsubscribe(
            ip,
            1400, // Standard Sonos port
            service_info.event_endpoint,
            &request.sid,
        )?;

        Ok(UnsubscribeResponse)
    }
}

/// Renew operation for UPnP event subscriptions
///
/// This operation handles renewing existing UPnP event subscriptions for any service.
/// Unlike regular SOAP operations, this uses HTTP SUBSCRIBE method with SID header.
pub(crate) struct RenewOperation;

/// Request for Renew operation
#[derive(Debug, Clone)]
pub(crate) struct RenewRequest {
    /// The subscription ID to renew
    pub(crate) sid: String,
    /// Requested renewal timeout in seconds
    pub(crate) timeout_seconds: u32,
}

/// Response for Renew operation
#[derive(Debug, Clone)]
pub(crate) struct RenewResponse {
    /// The actual timeout granted by the device (in seconds)
    pub(crate) timeout_seconds: u32,
}

impl RenewOperation {
    /// Execute a subscription renewal request for a specific service
    ///
    /// This method uses the soap-client's renew_subscription functionality to
    /// extend an existing UPnP event subscription for the specified service.
    ///
    /// # Arguments
    /// * `soap_client` - The SOAP client to use for the request
    /// * `ip` - Device IP address
    /// * `service` - The service to renew subscription for
    /// * `request` - The renewal request parameters
    ///
    /// # Returns
    /// The renewal response containing the actual timeout granted
    pub(crate) fn execute(
        soap_client: &soap_client::SoapClient,
        ip: &str,
        service: Service,
        request: &RenewRequest,
    ) -> Result<RenewResponse> {
        let service_info = service.info();

        let actual_timeout_seconds = soap_client.renew_subscription(
            ip,
            1400, // Standard Sonos port
            service_info.event_endpoint,
            &request.sid,
            request.timeout_seconds,
        )?;

        Ok(RenewResponse {
            timeout_seconds: actual_timeout_seconds,
        })
    }
}
