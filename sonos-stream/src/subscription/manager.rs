//! Subscription lifecycle management with SonosClient integration
//!
//! This module provides subscription management by integrating with SonosClient's
//! ManagedSubscription system and coordinating with the callback server for event routing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinSet;

use sonos_api::{ApiError, ManagedSubscription, Service, SonosClient};

use crate::error::{SubscriptionError, SubscriptionResult};
use crate::registry::{RegistrationId, SpeakerServicePair};

/// Run a blocking GENA call (SUBSCRIBE, RENEW, UNSUBSCRIBE) on tokio's blocking pool.
///
/// `SonosClient` speaks blocking `ureq`. Called inline from an `async fn`, one request to
/// an unreachable speaker holds the calling thread for the SOAP client's full connect or
/// read timeout. The event worker runs a single-threaded runtime that also serves the
/// NOTIFY callback server and forwards events, so an inline call froze event delivery for
/// every speaker, not just the unreachable one. The polling strategies already run their
/// SOAP calls this way.
async fn run_blocking<T, F>(call: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, ApiError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(call).await {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(join_error) => Err(format!("blocking SOAP task failed: {join_error}")),
    }
}

/// Wrapper around ManagedSubscription with additional context for event streaming
#[derive(Debug)]
pub struct ManagedSubscriptionWrapper {
    /// The actual SonosClient subscription. Shared so its blocking calls can be moved
    /// onto the blocking pool, which needs an owned, `'static` handle.
    subscription: Arc<ManagedSubscription>,

    /// Registration ID this subscription belongs to
    registration_id: RegistrationId,

    /// Speaker/service pair for this subscription
    speaker_service_pair: SpeakerServicePair,

    /// Timestamp of the last event received for this subscription
    last_event_time: Arc<Mutex<Option<SystemTime>>>,

    /// Whether polling is currently active for this subscription
    is_polling_active: Arc<AtomicBool>,

    /// Creation timestamp
    created_at: SystemTime,

    /// Number of renewal attempts
    renewal_count: Arc<Mutex<u32>>,
}

impl ManagedSubscriptionWrapper {
    /// Create a new wrapper around a ManagedSubscription
    pub fn new(
        subscription: ManagedSubscription,
        registration_id: RegistrationId,
        speaker_service_pair: SpeakerServicePair,
    ) -> Self {
        Self {
            subscription: Arc::new(subscription),
            registration_id,
            speaker_service_pair,
            last_event_time: Arc::new(Mutex::new(None)),
            is_polling_active: Arc::new(AtomicBool::new(false)),
            created_at: SystemTime::now(),
            renewal_count: Arc::new(Mutex::new(0)),
        }
    }

    /// Get the registration ID
    pub fn registration_id(&self) -> RegistrationId {
        self.registration_id
    }

    /// Get the speaker/service pair
    pub fn speaker_service_pair(&self) -> &SpeakerServicePair {
        &self.speaker_service_pair
    }

    /// Get the UPnP subscription ID
    pub fn subscription_id(&self) -> &str {
        self.subscription.subscription_id()
    }

    /// Check if the subscription is active
    pub fn is_active(&self) -> bool {
        self.subscription.is_active()
    }

    /// Check if the subscription needs renewal
    pub fn needs_renewal(&self) -> bool {
        self.subscription.needs_renewal()
    }

    /// Renew the subscription
    pub async fn renew(&self) -> SubscriptionResult<()> {
        let subscription = Arc::clone(&self.subscription);
        run_blocking(move || subscription.renew())
            .await
            .map_err(SubscriptionError::RenewalFailed)?;

        // Increment renewal count
        let mut count = self.renewal_count.lock().await;
        *count += 1;

        Ok(())
    }

    /// Unsubscribe and clean up
    ///
    /// `ManagedSubscription::unsubscribe` marks the subscription inactive before any I/O,
    /// so the `Drop` that runs when the last handle goes away sends nothing further.
    pub async fn unsubscribe(&self) -> SubscriptionResult<()> {
        let subscription = Arc::clone(&self.subscription);
        run_blocking(move || subscription.unsubscribe())
            .await
            .map_err(SubscriptionError::NetworkError)
    }

    /// Record that an event was received for this subscription
    pub async fn record_event_received(&self) {
        let mut last_event_time = self.last_event_time.lock().await;
        *last_event_time = Some(SystemTime::now());
    }

    /// Get the time of the last event received
    pub async fn last_event_time(&self) -> Option<SystemTime> {
        let last_event_time = self.last_event_time.lock().await;
        *last_event_time
    }

    /// Set whether polling is active for this subscription
    pub fn set_polling_active(&self, active: bool) {
        self.is_polling_active.store(active, Ordering::Relaxed);
    }

    /// Check if polling is active for this subscription
    pub fn is_polling_active(&self) -> bool {
        self.is_polling_active.load(Ordering::Relaxed)
    }

    /// Get creation timestamp
    pub fn created_at(&self) -> SystemTime {
        self.created_at
    }

    /// Get renewal count
    pub async fn renewal_count(&self) -> u32 {
        let count = self.renewal_count.lock().await;
        *count
    }
}

/// Manages subscriptions for registered speaker/service pairs
pub struct SubscriptionManager {
    /// SonosClient for creating and managing subscriptions
    sonos_client: SonosClient,

    /// Callback URL for UPnP event notifications
    callback_url: String,

    /// Active subscriptions indexed by registration ID
    active_subscriptions: Arc<RwLock<HashMap<RegistrationId, Arc<ManagedSubscriptionWrapper>>>>,
}

impl SubscriptionManager {
    /// Create a new SubscriptionManager
    pub fn new(callback_url: String) -> Self {
        Self {
            sonos_client: SonosClient::new(),
            callback_url,
            active_subscriptions: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Create a subscription for a speaker/service pair
    pub async fn create_subscription(
        &self,
        registration_id: RegistrationId,
        pair: SpeakerServicePair,
    ) -> SubscriptionResult<Arc<ManagedSubscriptionWrapper>> {
        let client = self.sonos_client.clone();
        let ip = pair.speaker_ip.to_string();
        let service = pair.service;
        let callback_url = self.callback_url.clone();

        let subscription = run_blocking(move || client.subscribe(&ip, service, &callback_url))
            .await
            .map_err(SubscriptionError::CreationFailed)?;

        // Wrap it with our additional context
        let wrapper = Arc::new(ManagedSubscriptionWrapper::new(
            subscription,
            registration_id,
            pair,
        ));

        // Store in our active subscriptions
        let mut subscriptions = self.active_subscriptions.write().await;
        subscriptions.insert(registration_id, Arc::clone(&wrapper));

        Ok(wrapper)
    }

    /// Remove a subscription
    pub async fn remove_subscription(
        &self,
        registration_id: RegistrationId,
    ) -> SubscriptionResult<()> {
        // Release the lock before the network call: event routing looks subscriptions up
        // by SID under the read lock and must not wait on a speaker that is not answering.
        let wrapper = self
            .active_subscriptions
            .write()
            .await
            .remove(&registration_id)
            .ok_or(SubscriptionError::InvalidState)?;

        wrapper.unsubscribe().await
    }

    /// Get a subscription by registration ID
    pub async fn get_subscription(
        &self,
        registration_id: RegistrationId,
    ) -> Option<Arc<ManagedSubscriptionWrapper>> {
        let subscriptions = self.active_subscriptions.read().await;
        subscriptions.get(&registration_id).cloned()
    }

    /// Get subscription by UPnP subscription ID (for event routing)
    pub async fn get_subscription_by_sid(
        &self,
        subscription_id: &str,
    ) -> Option<Arc<ManagedSubscriptionWrapper>> {
        let subscriptions = self.active_subscriptions.read().await;
        subscriptions
            .values()
            .find(|wrapper| wrapper.subscription_id() == subscription_id)
            .cloned()
    }

    /// List all active subscriptions
    pub async fn list_subscriptions(&self) -> Vec<Arc<ManagedSubscriptionWrapper>> {
        let subscriptions = self.active_subscriptions.read().await;
        subscriptions.values().cloned().collect()
    }

    /// Check for subscriptions that need renewal and renew them
    ///
    /// Renewals run concurrently, so a speaker that does not answer costs one timeout
    /// per check rather than one per subscription. The lock is released first, for the
    /// reason given in `remove_subscription`.
    ///
    /// The same SID is never renewed twice at once: each registration has one wrapper,
    /// and the renewal loop awaits this call before scheduling the next. A renewal can
    /// overlap an UNSUBSCRIBE for the same SID from `remove_subscription`; the worst
    /// outcome is the device rejecting the renewal of a SID it has just dropped.
    pub async fn check_renewals(&self) -> SubscriptionResult<usize> {
        let due: Vec<_> = self
            .active_subscriptions
            .read()
            .await
            .values()
            .filter(|wrapper| wrapper.needs_renewal())
            .cloned()
            .collect();

        let mut renewals = JoinSet::new();
        for wrapper in due {
            renewals.spawn(async move {
                let result = wrapper.renew().await;
                (wrapper, result)
            });
        }

        let mut renewed_count = 0;
        while let Some(joined) = renewals.join_next().await {
            let Ok((wrapper, result)) = joined else {
                // `renew` reports a failed blocking task as an error rather than
                // panicking, so a join error here means the task was cancelled.
                continue;
            };
            match result {
                Ok(()) => {
                    renewed_count += 1;
                    tracing::debug!(
                        speaker_ip = %wrapper.speaker_service_pair.speaker_ip,
                        service = ?wrapper.speaker_service_pair.service,
                        subscription_id = %wrapper.subscription_id(),
                        "renewed subscription"
                    );
                }
                Err(e) => {
                    // Retried on the next check. If it never recovers the
                    // event detector notices the silence and falls back to
                    // polling, so this is not the place to warn.
                    tracing::debug!(
                        speaker_ip = %wrapper.speaker_service_pair.speaker_ip,
                        service = ?wrapper.speaker_service_pair.service,
                        subscription_id = %wrapper.subscription_id(),
                        error = %e,
                        "failed to renew subscription, will retry"
                    );
                }
            }
        }

        Ok(renewed_count)
    }

    /// Record that an event was received for a subscription
    pub async fn record_event_received(&self, subscription_id: &str) {
        if let Some(wrapper) = self.get_subscription_by_sid(subscription_id).await {
            wrapper.record_event_received().await;
        }
    }

    /// Get statistics about managed subscriptions
    pub async fn stats(&self) -> SubscriptionStats {
        let subscriptions = self.active_subscriptions.read().await;
        let total_count = subscriptions.len();

        let mut service_counts = HashMap::new();
        let mut polling_count = 0;
        let mut renewal_count = 0;

        for wrapper in subscriptions.values() {
            *service_counts
                .entry(wrapper.speaker_service_pair.service)
                .or_insert(0) += 1;

            if wrapper.is_polling_active() {
                polling_count += 1;
            }

            renewal_count += wrapper.renewal_count().await;
        }

        SubscriptionStats {
            total_subscriptions: total_count,
            service_breakdown: service_counts,
            polling_active_count: polling_count,
            total_renewals: renewal_count,
        }
    }

    /// Shutdown all subscriptions
    ///
    /// Unsubscribes concurrently, so unreachable speakers cost one timeout in total
    /// rather than one each.
    pub async fn shutdown(&self) -> SubscriptionResult<()> {
        let drained: Vec<_> = self.active_subscriptions.write().await.drain().collect();

        let mut unsubscribes = JoinSet::new();
        for (registration_id, wrapper) in drained {
            unsubscribes.spawn(async move {
                let result = wrapper.unsubscribe().await;
                (registration_id, wrapper, result)
            });
        }

        while let Some(joined) = unsubscribes.join_next().await {
            let Ok((registration_id, wrapper, result)) = joined else {
                continue;
            };
            match result {
                Ok(()) => {
                    tracing::debug!(%registration_id, "unsubscribed");
                }
                Err(e) => {
                    // Normal at shutdown: the speaker may be gone or unreachable,
                    // and its subscription expires on its own.
                    tracing::debug!(
                        %registration_id,
                        subscription_id = %wrapper.subscription_id(),
                        error = %e,
                        "failed to unsubscribe at shutdown"
                    );
                }
            }
        }

        Ok(())
    }
}

/// Statistics about subscription manager state
#[derive(Debug)]
pub struct SubscriptionStats {
    pub total_subscriptions: usize,
    pub service_breakdown: HashMap<Service, usize>,
    pub polling_active_count: usize,
    pub total_renewals: u32,
}

impl std::fmt::Display for SubscriptionStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "Subscription Manager Stats:")?;
        writeln!(f, "  Total subscriptions: {}", self.total_subscriptions)?;
        writeln!(f, "  Polling active: {}", self.polling_active_count)?;
        writeln!(f, "  Total renewals: {}", self.total_renewals)?;
        writeln!(f, "  Service breakdown:")?;
        for (service, count) in &self.service_breakdown {
            writeln!(f, "    {service:?}: {count}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_subscription_wrapper_creation() {
        // Note: We can't easily test ManagedSubscription creation without actual devices
        // So we'll test the basic wrapper functionality that doesn't require network calls
        let _reg_id = RegistrationId::new(1);
        let pair = SpeakerServicePair::new("192.168.1.100".parse().unwrap(), Service::AVTransport);

        // Basic tests for the pair functionality
        assert_eq!(pair.speaker_ip.to_string(), "192.168.1.100");
        assert_eq!(pair.service, Service::AVTransport);
    }

    #[tokio::test]
    async fn test_subscription_manager_creation() {
        let manager = SubscriptionManager::new("http://192.168.1.50:3400/callback".to_string());

        // Test initial state
        assert_eq!(manager.list_subscriptions().await.len(), 0);
    }

    #[tokio::test]
    async fn test_subscription_stats() {
        let manager = SubscriptionManager::new("http://192.168.1.50:3400/callback".to_string());

        let stats = manager.stats().await;
        assert_eq!(stats.total_subscriptions, 0);
        assert_eq!(stats.polling_active_count, 0);
    }
}
