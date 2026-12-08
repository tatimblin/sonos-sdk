//! Managed UPnP subscription with lifecycle management
//!
//! This module provides a higher-level subscription API that handles the complete
//! lifecycle of UPnP subscriptions with manual renewal and proper cleanup.

use crate::services::events::{
    RenewOperation, RenewRequest, RenewResponse, SubscribeOperation, SubscribeRequest,
    UnsubscribeOperation, UnsubscribeRequest, UnsubscribeResponse,
};
use crate::soap::SoapClient;
use crate::{ApiError, Result, Service};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// A managed UPnP subscription with lifecycle management
///
/// This struct wraps the low-level subscription operations and provides:
/// - Expiration tracking
/// - Manual renewal with proper state updates
/// - Proper cleanup on drop
/// - Thread-safe state management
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
/// // Check if renewal is needed
/// if subscription.needs_renewal() {
///     subscription.renew()?;
/// }
///
/// // Clean up when done
/// subscription.unsubscribe()?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct ManagedSubscription {
    /// UPnP subscription ID (SID) returned by the device
    sid: String,
    /// Device IP address
    device_ip: String,
    /// Service being subscribed to
    service: Service,
    /// Subscription state (protected by mutex)
    state: Arc<Mutex<SubscriptionState>>,
    /// SOAP client for making requests
    soap_client: SoapClient,
}

#[derive(Debug)]
struct SubscriptionState {
    /// When this subscription expires
    expires_at: SystemTime,
    /// Whether the subscription is currently active
    active: bool,
    /// Timeout duration for this subscription
    timeout_seconds: u32,
}

impl SubscriptionState {
    /// The timeout the device granted on the last SUBSCRIBE or RENEW.
    fn granted(&self) -> Duration {
        Duration::from_secs(u64::from(self.timeout_seconds))
    }

    /// Time left before `expires_at`, or zero once it has passed.
    fn remaining(&self) -> Duration {
        self.expires_at
            .duration_since(SystemTime::now())
            .unwrap_or(Duration::ZERO)
    }
}

/// How long until a subscription is due for renewal, from plain values.
///
/// GENA convention is to renew once half the granted lifetime has passed, which leaves
/// the other half for a renewal that fails or is slow to be retried before the device
/// drops the subscription. A fixed margin does not scale: a 300 s margin made any grant
/// of 300 s or less due the moment it was created.
///
/// - Returns `Duration::ZERO` when at most `granted / 2` remains, including when nothing
///   remains, and for a grant of zero.
/// - `remaining` is capped at `granted`, so one computed delay is never longer than half
///   the grant. More than the grant can only mean the wall clock went backwards after the
///   subscription was made. The cap does not fix that case: `expires_at` is wall-clock time
///   and only a renewal moves it, so every later check sees the same inflated `remaining`
///   and renewal waits until the wall clock catches up. If the device drops the SID in the
///   meantime, the next RENEW fails with 412 and the subscription manager resubscribes.
fn renewal_delay(granted: Duration, remaining: Duration) -> Duration {
    remaining.min(granted).saturating_sub(granted / 2)
}

impl ManagedSubscription {
    /// Create a new managed subscription by performing the initial subscribe operation
    pub(crate) fn create(
        device_ip: String,
        service: Service,
        callback_url: String,
        timeout_seconds: u32,
        soap_client: SoapClient,
    ) -> Result<Self> {
        let request = SubscribeRequest {
            callback_url,
            timeout_seconds,
        };

        let response = SubscribeOperation::execute(&soap_client, &device_ip, service, &request)?;

        let state = SubscriptionState {
            expires_at: SystemTime::now() + Duration::from_secs(response.timeout_seconds as u64),
            active: true,
            timeout_seconds: response.timeout_seconds,
        };

        Ok(Self {
            sid: response.sid,
            device_ip,
            service,
            state: Arc::new(Mutex::new(state)),
            soap_client,
        })
    }

    /// Send a UPnP unsubscribe request (internal use only)
    fn unsubscribe_internal(
        soap_client: &SoapClient,
        device_ip: &str,
        service: Service,
        request: &UnsubscribeRequest,
    ) -> Result<UnsubscribeResponse> {
        UnsubscribeOperation::execute(soap_client, device_ip, service, request)
    }

    /// Send a UPnP renewal request (internal use only)
    fn renew_internal(
        soap_client: &SoapClient,
        device_ip: &str,
        service: Service,
        request: &RenewRequest,
    ) -> Result<RenewResponse> {
        RenewOperation::execute(soap_client, device_ip, service, request)
    }

    /// Get the subscription ID
    pub fn subscription_id(&self) -> &str {
        &self.sid
    }

    /// Check if the subscription is still active and not expired
    pub fn is_active(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.active && SystemTime::now() < state.expires_at
    }

    /// Check if the subscription needs renewal
    ///
    /// Returns true if the subscription is active and at most half of its granted
    /// timeout remains (900 s of the default 1800 s grant). See [`Self::renewal_due_in`]
    /// for how the grant is read.
    pub fn needs_renewal(&self) -> bool {
        self.time_until_renewal().is_some()
    }

    /// Get the time until renewal is needed
    ///
    /// Despite the name, this returns the time left until the subscription *expires*,
    /// and only once renewal is due: `Some(time_until_expiry)` when at most half of the
    /// granted timeout remains (`Some(Duration::ZERO)` once expired), `None` while
    /// renewal is not yet due or the subscription is inactive. To learn when renewal
    /// will become due, use [`Self::renewal_due_in`].
    pub fn time_until_renewal(&self) -> Option<Duration> {
        let state = self.state.lock().unwrap();

        if !state.active {
            return None;
        }

        let time_until_expiry = state.remaining();
        if renewal_delay(state.granted(), time_until_expiry).is_zero() {
            Some(time_until_expiry)
        } else {
            None
        }
    }

    /// How long until this subscription is due for renewal.
    ///
    /// `Some(Duration::ZERO)` once it is due (at most half of the granted timeout is
    /// left, or it has expired), `None` if the subscription is inactive. A renewal loop
    /// can sleep this long instead of polling [`Self::needs_renewal`] on a fixed
    /// interval.
    ///
    /// The grant is the timeout the device returned on the last SUBSCRIBE or RENEW.
    /// When the device answers `TIMEOUT: Second-infinite`, or sends no usable
    /// `TIMEOUT` header, the SOAP client records the requested timeout instead, so such a
    /// subscription is renewed at half of what was asked for. Renewing a subscription
    /// that would never have expired costs one request and does no harm.
    pub fn renewal_due_in(&self) -> Option<Duration> {
        let state = self.state.lock().unwrap();
        state
            .active
            .then(|| renewal_delay(state.granted(), state.remaining()))
    }

    /// Get when the subscription expires
    pub fn expires_at(&self) -> SystemTime {
        let state = self.state.lock().unwrap();
        state.expires_at
    }

    /// Manually renew the subscription
    ///
    /// This sends a renewal request to the device and updates the internal
    /// expiration time based on the response.
    ///
    /// # Returns
    /// `Ok(())` if renewal succeeded, `Err(ApiError)` if it failed.
    ///
    /// # Errors
    /// - `ApiError::SubscriptionError` if the subscription was already cancelled
    /// - `ApiError::HttpStatus(412)` if the speaker no longer knows the SID, for
    ///   example after a reboot: subscribe again
    /// - Network or device errors from the renewal request
    pub fn renew(&self) -> Result<()> {
        let current_timeout = {
            let state = self.state.lock().unwrap();
            if !state.active {
                return Err(ApiError::subscription_expired());
            }
            state.timeout_seconds
        };

        let request = RenewRequest {
            sid: self.sid.clone(),
            timeout_seconds: current_timeout,
        };

        let response =
            Self::renew_internal(&self.soap_client, &self.device_ip, self.service, &request)?;

        // Update state with new expiration time
        {
            let mut state = self.state.lock().unwrap();
            state.expires_at =
                SystemTime::now() + Duration::from_secs(response.timeout_seconds as u64);
            state.timeout_seconds = response.timeout_seconds;
        }

        Ok(())
    }

    /// Unsubscribe and clean up the subscription
    ///
    /// This sends an unsubscribe request to the device and marks the
    /// subscription as inactive. After calling this method, the subscription
    /// should not be used for any further operations.
    ///
    /// # Returns
    /// `Ok(())` if unsubscribe succeeded, `Err(ApiError)` if it failed.
    /// Note that the subscription is marked inactive regardless of the result.
    pub fn unsubscribe(&self) -> Result<()> {
        // Mark as inactive first
        {
            let mut state = self.state.lock().unwrap();
            state.active = false;
        }

        // Send unsubscribe request
        let request = UnsubscribeRequest {
            sid: self.sid.clone(),
        };

        Self::unsubscribe_internal(&self.soap_client, &self.device_ip, self.service, &request)
            .map(|_| ())
    }
}

impl Drop for ManagedSubscription {
    fn drop(&mut self) {
        // Mark as inactive
        if let Ok(mut state) = self.state.lock() {
            if state.active {
                state.active = false;

                // Attempt to unsubscribe, but don't panic if it fails
                let request = UnsubscribeRequest {
                    sid: self.sid.clone(),
                };

                if let Err(e) = Self::unsubscribe_internal(
                    &self.soap_client,
                    &self.device_ip,
                    self.service,
                    &request,
                ) {
                    // Routine: the speaker may be offline, or have already
                    // expired the SID. It times the subscription out either way.
                    tracing::debug!(
                        sid = %self.sid,
                        ip = %self.device_ip,
                        service = ?self.service,
                        error = %e,
                        "unsubscribe on drop failed"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn renewal_is_due_at_half_the_grant() {
        // The default grant: due once 900 s remain, not 300 s.
        assert_eq!(renewal_delay(secs(1800), secs(1800)), secs(900));
        assert_eq!(renewal_delay(secs(1800), secs(901)), secs(1));
        assert_eq!(renewal_delay(secs(1800), secs(900)), Duration::ZERO);
        assert_eq!(renewal_delay(secs(1800), secs(299)), Duration::ZERO);

        // A short grant is not due at once.
        assert_eq!(renewal_delay(secs(60), secs(60)), secs(30));
        assert_eq!(renewal_delay(secs(60), secs(31)), secs(1));
        assert_eq!(renewal_delay(secs(60), secs(30)), Duration::ZERO);

        // Sub-second precision survives halving an odd grant.
        assert_eq!(renewal_delay(secs(1), secs(1)), Duration::from_millis(500));
        assert_eq!(
            renewal_delay(secs(1), Duration::from_millis(500)),
            Duration::ZERO
        );
    }

    #[test]
    fn renewal_delay_edge_cases() {
        // Expired.
        assert_eq!(renewal_delay(secs(1800), Duration::ZERO), Duration::ZERO);
        // More left than granted (the wall clock went backwards): capped at half the grant.
        assert_eq!(renewal_delay(secs(60), secs(3600)), secs(30));
        // A zero grant is always due, and does not underflow.
        assert_eq!(
            renewal_delay(Duration::ZERO, Duration::ZERO),
            Duration::ZERO
        );
        assert_eq!(renewal_delay(Duration::ZERO, secs(10)), Duration::ZERO);
    }

    /// A subscription granted `granted` seconds with `remaining` seconds left, built
    /// without a network round trip.
    fn subscription(granted: u32, remaining: u64) -> ManagedSubscription {
        ManagedSubscription {
            sid: "uuid:test".to_string(),
            device_ip: "127.0.0.1".to_string(),
            service: Service::AVTransport,
            state: Arc::new(Mutex::new(SubscriptionState {
                expires_at: SystemTime::now() + secs(remaining),
                active: true,
                timeout_seconds: granted,
            })),
            soap_client: SoapClient::get().clone(),
        }
    }

    /// Deactivate so `Drop` sends no UNSUBSCRIBE.
    fn disarm(subscription: &ManagedSubscription) {
        subscription.state.lock().unwrap().active = false;
    }

    #[test]
    fn needs_renewal_flips_at_half_the_grant() {
        // 31 s of a 60 s grant left: inside the old 300 s threshold, but not yet due.
        let early = subscription(60, 31);
        assert!(!early.needs_renewal());
        assert_eq!(early.time_until_renewal(), None);
        let due_in = early.renewal_due_in().unwrap();
        assert!(due_in > Duration::ZERO && due_in <= secs(1), "{due_in:?}");

        let due = subscription(60, 29);
        assert!(due.needs_renewal());
        let until_expiry = due.time_until_renewal().unwrap();
        assert!(until_expiry > secs(28) && until_expiry <= secs(29));
        assert_eq!(due.renewal_due_in(), Some(Duration::ZERO));

        disarm(&early);
        disarm(&due);
        assert_eq!(due.renewal_due_in(), None, "inactive is never due");
        assert!(!due.needs_renewal());
    }
}
