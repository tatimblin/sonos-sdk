//! Queue service subscription helpers
//!
//! The Queue service's own actions are not wrapped: the queue is read with
//! `ContentDirectory` `Browse` and edited with the AVTransport queue
//! operations.

/// Service constant for Queue
pub const SERVICE: crate::Service = crate::Service::Queue;

/// Subscribe to Queue events
pub fn subscribe(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe(ip, SERVICE, callback_url)
}

/// Subscribe to Queue events with custom timeout
pub fn subscribe_with_timeout(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
    timeout_seconds: u32,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe_with_timeout(ip, SERVICE, callback_url, timeout_seconds)
}
