use std::net::IpAddr;

use crate::operation::{ComposableOperation, UPnPOperation};
use crate::soap::{device_url, SoapClient};
use crate::{ManagedSubscription, Result, Service};

/// A client for executing Sonos operations against actual devices
///
/// This client bridges the gap between the stateless operation definitions
/// and actual network requests to Sonos speakers. It uses the crate's private
/// `soap` module to handle the underlying SOAP communication.
///
/// # Subscription Management
///
/// The primary API for managing UPnP event subscriptions is `create_managed_subscription()`,
/// which returns a `ManagedSubscription` that handles all lifecycle management:
///
/// ```rust,no_run
/// use sonos_api::{SonosClient, Service};
///
/// # fn main() -> sonos_api::Result<()> {
/// let client = SonosClient::new();
/// let subscription = client.create_managed_subscription(
///     "192.168.1.100",
///     Service::AVTransport,
///     "http://callback.url",
///     1800
/// )?;
///
/// // Subscription handles renewal and cleanup automatically
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct SonosClient {
    soap_client: SoapClient,
}

impl SonosClient {
    /// Create a new Sonos client using the shared SOAP client
    ///
    /// This uses the global shared SOAP client instance for maximum resource efficiency.
    /// All SonosClient instances created this way share the same underlying HTTP client
    /// and connection pool, reducing memory usage and improving performance.
    pub fn new() -> Self {
        Self {
            soap_client: SoapClient::get().clone(),
        }
    }

    /// Record that the speaker at `ip` is reachable now.
    ///
    /// Every client shares a memo of speakers whose connect recently failed: for
    /// 30 s after that, requests to one fail at once with
    /// [`ApiError::NetworkError`](crate::ApiError::NetworkError) instead of waiting
    /// out another connect timeout. Call this when something other than this
    /// client proves the speaker is back, such as a device description fetched
    /// from it or an event it sent, so its requests go out again at once.
    pub fn mark_reachable(&self, ip: IpAddr) {
        self.soap_client.mark_reachable(ip);
    }

    /// A client that sends every request, even to a speaker the unreachable memo
    /// (see [`mark_reachable`](Self::mark_reachable)) would fail at once. What
    /// its requests find out still updates the memo for every client.
    ///
    /// For a caller that paces its own retries to a missing speaker and must
    /// notice the moment it answers again, such as a loop that polls or
    /// resubscribes.
    pub fn always_attempting(&self) -> Self {
        Self {
            soap_client: self.soap_client.always_attempt(),
        }
    }

    /// Put the speaker at `ip` in the unreachable memo, as a connect timeout
    /// would. Only with the `test-support` feature.
    #[cfg(feature = "test-support")]
    pub fn mark_unreachable(&self, ip: IpAddr) {
        self.soap_client.mark_unreachable(ip);
    }

    /// Whether requests to the speaker at `ip` currently fail at once because of
    /// the unreachable memo. Only with the `test-support` feature.
    #[cfg(feature = "test-support")]
    pub fn is_skipping(&self, ip: IpAddr) -> bool {
        self.soap_client.is_skipping(ip)
    }

    /// Execute an enhanced UPnP operation with composability features
    ///
    /// This method executes a ComposableOperation built with an operation
    /// builder. The request is validated before anything is sent.
    ///
    /// # Arguments
    /// * `ip` - The IP address of the Sonos device
    /// * `operation` - A ComposableOperation instance
    ///
    /// # Returns
    /// The parsed response data or an error
    ///
    /// # Example
    /// ```rust,ignore
    /// use sonos_api::services::av_transport;
    ///
    /// let client = SonosClient::new();
    /// let play_op = av_transport::play("1".to_string()).build()?;
    ///
    /// let response = client.execute_enhanced("192.168.1.100", play_op)?;
    /// ```
    pub fn execute_enhanced<Op: UPnPOperation>(
        &self,
        ip: &str,
        operation: ComposableOperation<Op>,
    ) -> Result<Op::Response> {
        // Build payload (includes validation). A rejected argument surfaces as
        // `ApiError::InvalidParameter` via `From<ValidationError>`.
        let payload = operation.build_payload()?;

        let service_info = Op::SERVICE.info();

        let xml = self.soap_client.call(
            &device_url(ip, service_info.endpoint),
            service_info.service_uri,
            Op::ACTION,
            &payload,
        )?;

        operation.parse_response(&xml)
    }

    /// Subscribe to UPnP events from a service
    ///
    /// This creates a subscription to the specified service's event endpoint.
    /// The device will then stream events (state changes) to the provided callback URL.
    /// This is separate from control operations - subscriptions go to `/Event` endpoints
    /// while control operations go to `/Control` endpoints.
    ///
    /// # Arguments
    /// * `ip` - The IP address of the Sonos device
    /// * `service` - The service to subscribe to (e.g., Service::AVTransport)
    /// * `callback_url` - URL where the device will send event notifications
    ///
    /// # Returns
    /// A managed subscription that handles lifecycle, renewal, and cleanup
    ///
    /// # Example
    /// ```rust,ignore
    /// use sonos_api::{SonosClient, Service};
    ///
    /// let client = SonosClient::new();
    ///
    /// // Subscribe to AVTransport events (play/pause state changes, etc.)
    /// let subscription = client.subscribe(
    ///     "192.168.1.100",
    ///     Service::AVTransport,
    ///     "http://192.168.1.50:8080/callback"
    /// )?;
    ///
    /// // Now execute control operations separately
    /// let play_op = av_transport::play("1".to_string()).build()?;
    /// client.execute_enhanced("192.168.1.100", play_op)?;
    ///
    /// // The subscription will receive events about the state changes
    /// ```
    pub fn subscribe(
        &self,
        ip: &str,
        service: Service,
        callback_url: &str,
    ) -> Result<ManagedSubscription> {
        self.create_managed_subscription(ip, service, callback_url, 1800)
    }

    /// Subscribe to UPnP events with custom timeout
    ///
    /// Same as `subscribe()` but allows specifying a custom timeout for the subscription.
    ///
    /// # Arguments
    /// * `ip` - The IP address of the Sonos device
    /// * `service` - The service to subscribe to
    /// * `callback_url` - URL where the device will send event notifications
    /// * `timeout_seconds` - How long the subscription should last (max: 86400 = 24 hours)
    ///
    /// # Returns
    /// A managed subscription that handles lifecycle, renewal, and cleanup
    pub fn subscribe_with_timeout(
        &self,
        ip: &str,
        service: Service,
        callback_url: &str,
        timeout_seconds: u32,
    ) -> Result<ManagedSubscription> {
        self.create_managed_subscription(ip, service, callback_url, timeout_seconds)
    }

    /// Create a managed subscription with lifecycle management
    ///
    /// This method creates a UPnP subscription and returns a `ManagedSubscription`
    /// that provides lifecycle management methods.
    ///
    /// # Arguments
    /// * `ip` - The IP address of the Sonos device
    /// * `service` - The service to subscribe to
    /// * `callback_url` - The URL where events should be sent
    /// * `timeout_seconds` - Initial timeout for the subscription
    ///
    /// # Returns
    /// A `ManagedSubscription` that provides renewal and cleanup methods
    ///
    /// # Example
    /// ```rust,no_run
    /// use sonos_api::{SonosClient, Service};
    ///
    /// # fn main() -> sonos_api::Result<()> {
    /// let client = SonosClient::new();
    /// let subscription = client.create_managed_subscription(
    ///     "192.168.1.100",
    ///     Service::AVTransport,
    ///     "http://192.168.1.50:8080/callback",
    ///     1800
    /// )?;
    ///
    /// // Check if renewal is needed and renew if so
    /// if subscription.needs_renewal() {
    ///     subscription.renew()?;
    /// }
    ///
    /// // Clean up when done
    /// subscription.unsubscribe()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn create_managed_subscription(
        &self,
        ip: &str,
        service: Service,
        callback_url: &str,
        timeout_seconds: u32,
    ) -> Result<ManagedSubscription> {
        ManagedSubscription::create(
            ip.to_string(),
            service,
            callback_url.to_string(),
            timeout_seconds,
            self.soap_client.clone(),
        )
    }
}

impl Default for SonosClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::ValidationLevel;
    use crate::services::rendering_control;
    use crate::ApiError;

    /// Skipping validation at build time only defers it: `execute_enhanced`
    /// rejects the request before any network traffic, as `InvalidParameter`.
    #[test]
    fn test_execute_enhanced_reports_invalid_request_as_invalid_parameter() {
        let op = rendering_control::set_volume_operation("Master".to_string(), 150)
            .with_validation(ValidationLevel::None)
            .build()
            .expect("validation is skipped at build time");

        // TEST-NET-1 is never routed, so reaching the network would fail as a
        // NetworkError, not the error asserted here.
        let err = SonosClient::new()
            .execute_enhanced("192.0.2.1", op)
            .unwrap_err();
        assert!(
            matches!(err, ApiError::InvalidParameter(ref msg) if msg.contains("150")),
            "got {err:?}"
        );
    }
}
