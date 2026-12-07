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

use callback_server::router::EventRouter;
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

/// What to do about a subscription whose RENEW failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenewalFailureAction {
    /// Try the RENEW again on the next check. The failure may be transient (the speaker
    /// was briefly unreachable) and the SID is still worth keeping.
    Retry,
    /// The SID is dead. Drop it and SUBSCRIBE afresh.
    Resubscribe,
}

/// Decide whether a failed RENEW is worth retrying or the SID has to be replaced.
///
/// A device that has forgotten a SID (it rebooted, or the host slept past the timeout)
/// answers every RENEW with `412 Precondition Failed`, so retrying can never succeed.
/// Once the subscription has expired the SID is gone too, whatever the error said.
fn renewal_failure_action(error_msg: &str, expired: bool) -> RenewalFailureAction {
    if expired || is_precondition_failed(error_msg) {
        RenewalFailureAction::Resubscribe
    } else {
        RenewalFailureAction::Retry
    }
}

/// Whether an error message reports HTTP 412 Precondition Failed.
///
/// The status reaches this crate only as text: soap-client formats it into
/// `SoapError::Network("SUBSCRIBE renewal failed: HTTP 412")`, which sonos-api carries as
/// `ApiError::NetworkError(String)`. Giving either public enum a typed variant would be a
/// semver break, so the match lives here, in one place. The digit check stops a longer
/// number such as `HTTP 4120` from matching.
fn is_precondition_failed(error_msg: &str) -> bool {
    const MARKER: &str = "HTTP 412";
    error_msg.match_indices(MARKER).any(|(i, _)| {
        !error_msg[i + MARKER.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    })
}

/// The result of [`SubscriptionManager::resubscribe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResubscribeOutcome {
    /// The registration now holds a fresh subscription under `new_sid`.
    Replaced {
        /// The SID that was dropped.
        old_sid: String,
        /// The SID that replaced it.
        new_sid: String,
    },
    /// The registration was removed, or its subscription replaced, while the SUBSCRIBE
    /// was in flight. The new subscription was cancelled rather than stored.
    Gone,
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

    /// Whether the subscription's lifetime has run out, so the device has dropped the SID.
    fn is_expired(&self) -> bool {
        self.subscription.expires_at() <= SystemTime::now()
    }

    /// A wrapper for `subscription` that takes over from `self` for the same registration.
    ///
    /// The polling flag is shared rather than copied, so a `set_polling_active` that lands
    /// on the old wrapper while the swap is in progress is not lost. Everything else starts
    /// fresh: `renewal_count` counts renewals of one SID, and the new SID has had none.
    fn successor(&self, subscription: ManagedSubscription) -> Self {
        Self {
            is_polling_active: Arc::clone(&self.is_polling_active),
            ..Self::new(
                subscription,
                self.registration_id,
                self.speaker_service_pair.clone(),
            )
        }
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

    /// Router to keep in step when a resubscribe replaces a SID, so NOTIFYs for the new
    /// SID are forwarded and the old one is released. `None` outside a broker.
    event_router: Option<Arc<EventRouter>>,
}

impl SubscriptionManager {
    /// Create a new SubscriptionManager
    pub fn new(callback_url: String) -> Self {
        Self {
            sonos_client: SonosClient::new(),
            callback_url,
            active_subscriptions: Arc::new(RwLock::new(HashMap::new())),
            event_router: None,
        }
    }

    /// Keep `router` in step with SID changes this manager makes.
    ///
    /// A resubscribe registers the new SID and unregisters the old one, and
    /// `remove_subscription` unregisters the SID it removed. Without a router the
    /// manager still swaps SIDs, but NOTIFYs for a new SID are never forwarded.
    pub fn with_event_router(mut self, router: Arc<EventRouter>) -> Self {
        self.event_router = Some(router);
        self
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

        // Release the SID actually removed. The broker also releases the SID it read
        // before calling this, but a resubscribe in between would have swapped in a new
        // one, which only this sees.
        if let Some(router) = &self.event_router {
            router.unregister(wrapper.subscription_id()).await;
        }

        wrapper.unsubscribe().await
    }

    /// Replace a registration's subscription with a fresh SUBSCRIBE.
    ///
    /// For a SID the device no longer recognises. [`Self::check_renewals`] calls this
    /// when a RENEW comes back 412 or the subscription has expired. Returns
    /// [`ResubscribeOutcome::Gone`] if the registration was removed or its subscription
    /// replaced while the SUBSCRIBE was in flight; the new subscription is then
    /// cancelled.
    pub async fn resubscribe(
        &self,
        registration_id: RegistrationId,
    ) -> SubscriptionResult<ResubscribeOutcome> {
        let Some(old) = self.get_subscription(registration_id).await else {
            return Ok(ResubscribeOutcome::Gone);
        };
        self.replace_subscription(old).await
    }

    /// Replace `old` with a fresh subscription, if it is still the registration's current
    /// one once the SUBSCRIBE returns.
    ///
    /// Callers should not run this twice at once for the same registration. Both would
    /// SUBSCRIBE, one would win the swap and the other would cancel its own SID, so
    /// nothing leaks, but the device sees a wasted SUBSCRIBE. `check_renewals` meets this
    /// because the renewal loop awaits each check before starting the next.
    async fn replace_subscription(
        &self,
        old: Arc<ManagedSubscriptionWrapper>,
    ) -> SubscriptionResult<ResubscribeOutcome> {
        let client = self.sonos_client.clone();
        let ip = old.speaker_service_pair.speaker_ip.to_string();
        let service = old.speaker_service_pair.service;
        let callback_url = self.callback_url.clone();

        // The lock is not held across the SUBSCRIBE, for the reason given in
        // `remove_subscription`.
        let subscription = run_blocking(move || client.subscribe(&ip, service, &callback_url))
            .await
            .map_err(SubscriptionError::CreationFailed)?;

        let mut subscriptions = self.active_subscriptions.write().await;
        let still_current = subscriptions
            .get(&old.registration_id)
            .is_some_and(|current| Arc::ptr_eq(current, &old));

        if !still_current {
            drop(subscriptions);
            // Cancel the new SID off the runtime thread. The closure owns the
            // subscription, so its `Drop` runs on the blocking pool too.
            if let Err(e) = run_blocking(move || subscription.unsubscribe()).await {
                tracing::debug!(
                    registration_id = %old.registration_id,
                    error = %e,
                    "failed to cancel the new subscription of a removed registration"
                );
            }
            return Ok(ResubscribeOutcome::Gone);
        }

        let new_wrapper = Arc::new(old.successor(subscription));
        subscriptions.insert(old.registration_id, Arc::clone(&new_wrapper));
        // Swap the router while the map is still locked. A concurrent
        // `remove_subscription` then either ran first (so the swap above did not happen)
        // or runs after, sees the new SID and releases it.
        if let Some(router) = &self.event_router {
            router
                .register(new_wrapper.subscription_id().to_string())
                .await;
            router.unregister(old.subscription_id()).await;
        }
        drop(subscriptions);

        // Best-effort: the device has most likely forgotten the old SID already. What
        // matters is that `unsubscribe` marks it inactive before any I/O, so dropping the
        // last handle later sends nothing, whichever thread that happens on.
        if let Err(e) = old.unsubscribe().await {
            tracing::debug!(
                subscription_id = %old.subscription_id(),
                error = %e,
                "failed to unsubscribe a replaced subscription"
            );
        }

        tracing::warn!(
            speaker_ip = %old.speaker_service_pair.speaker_ip,
            service = ?old.speaker_service_pair.service,
            old_sid = %old.subscription_id(),
            new_sid = %new_wrapper.subscription_id(),
            "speaker dropped its event subscription; resubscribed"
        );

        Ok(ResubscribeOutcome::Replaced {
            old_sid: old.subscription_id().to_string(),
            new_sid: new_wrapper.subscription_id().to_string(),
        })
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
    /// A RENEW that fails with HTTP 412, or after the subscription has expired, means the
    /// device has forgotten the SID (it rebooted, or the host slept past the timeout).
    /// Retrying could never succeed, so those registrations are resubscribed instead, also
    /// concurrently. Any other failure is retried on the next check. The count returned
    /// includes successful resubscribes.
    ///
    /// The same SID is never renewed twice at once, and the same registration is never
    /// resubscribed twice at once: each registration has one wrapper, and the renewal
    /// loop awaits this call before scheduling the next. A renewal can overlap an
    /// UNSUBSCRIBE for the same SID from `remove_subscription`; the worst outcome is the
    /// device rejecting the renewal of a SID it has just dropped, and a resubscribe that
    /// loses that race cancels its new SID.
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
        let mut dead = Vec::new();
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
                    let action = renewal_failure_action(&e.to_string(), wrapper.is_expired());
                    // Debug either way. A retry may simply succeed next time, and a
                    // resubscribe warns once it has replaced the SID.
                    tracing::debug!(
                        speaker_ip = %wrapper.speaker_service_pair.speaker_ip,
                        service = ?wrapper.speaker_service_pair.service,
                        subscription_id = %wrapper.subscription_id(),
                        error = %e,
                        ?action,
                        "failed to renew subscription"
                    );
                    if action == RenewalFailureAction::Resubscribe {
                        dead.push(wrapper);
                    }
                }
            }
        }

        // Joined on this task rather than spawned, since a `JoinSet` would need `'static`
        // handles to the manager. The SUBSCRIBEs themselves still run on the blocking pool.
        let resubscribes = dead.into_iter().map(|wrapper| async move {
            let result = self.replace_subscription(Arc::clone(&wrapper)).await;
            (wrapper, result)
        });
        for (wrapper, result) in futures::future::join_all(resubscribes).await {
            match result {
                Ok(ResubscribeOutcome::Replaced { .. }) => renewed_count += 1,
                Ok(ResubscribeOutcome::Gone) => {}
                Err(e) => {
                    // Retried on the next check: the dead SID stays in place and its next
                    // RENEW fails the same way. Debug, not warn, because the event detector
                    // notices the silence and polling covers the gap meanwhile.
                    tracing::debug!(
                        speaker_ip = %wrapper.speaker_service_pair.speaker_ip,
                        service = ?wrapper.speaker_service_pair.service,
                        subscription_id = %wrapper.subscription_id(),
                        error = %e,
                        "failed to resubscribe, will retry"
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

    #[test]
    fn test_renewal_failure_action() {
        use RenewalFailureAction::{Resubscribe, Retry};
        // The exact text a 412 reaches this crate as.
        let gone = "Network error: SUBSCRIBE renewal failed: HTTP 412";
        assert_eq!(renewal_failure_action(gone, false), Resubscribe);
        assert_eq!(
            renewal_failure_action("SUBSCRIBE failed: HTTP 412", false),
            Resubscribe
        );

        let transient = "Network error: SUBSCRIBE renewal failed: Connection refused";
        assert_eq!(renewal_failure_action(transient, false), Retry);
        assert_eq!(renewal_failure_action("HTTP 500", false), Retry);
        assert_eq!(renewal_failure_action("HTTP 4120", false), Retry);

        // Once expired the SID is gone whatever the error said.
        assert_eq!(renewal_failure_action(transient, true), Resubscribe);
    }

    /// A scripted speaker on `127.0.0.1:1400`, answering one GENA request per connection.
    ///
    /// A SUBSCRIBE without a `SID` header gets the next SID from `sids`; the first is
    /// granted 60 s, which is inside the 300 s renewal threshold, so it is due for renewal
    /// at once. A RENEW (a SUBSCRIBE carrying a `SID`) gets `412 Precondition Failed`, as
    /// from a speaker that rebooted. An UNSUBSCRIBE gets `200`. Each request is logged as
    /// `"METHOD sid"`.
    struct FakeSpeaker {
        log: Arc<std::sync::Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeSpeaker {
        /// `None` when port 1400 is taken, in which case the caller skips.
        fn bind(sids: &[&str]) -> Option<Self> {
            use std::io::{BufRead, BufReader, Write};

            let listener = std::net::TcpListener::bind("127.0.0.1:1400").ok()?;
            let log = Arc::new(std::sync::Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let mut sids: std::collections::VecDeque<String> =
                sids.iter().map(|s| s.to_string()).collect();
            let mut granted = 60;

            let thread = std::thread::spawn({
                let log = Arc::clone(&log);
                let stop = Arc::clone(&stop);
                move || {
                    for stream in listener.incoming() {
                        if stop.load(Ordering::SeqCst) {
                            return;
                        }
                        let Ok(mut stream) = stream else { continue };
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut method = String::new();
                        let mut sid = None;
                        let mut line = String::new();
                        while reader.read_line(&mut line).unwrap_or(0) > 0 {
                            let trimmed = line.trim_end();
                            if trimmed.is_empty() {
                                break;
                            }
                            if method.is_empty() {
                                method = trimmed.split(' ').next().unwrap_or("").to_string();
                            } else if let Some((name, value)) = trimmed.split_once(':') {
                                if name.eq_ignore_ascii_case("SID") {
                                    sid = Some(value.trim().to_string());
                                }
                            }
                            line.clear();
                        }

                        let response = match (method.as_str(), &sid) {
                            ("SUBSCRIBE", None) => {
                                let new_sid = sids.pop_front().expect("unscripted SUBSCRIBE");
                                let response = format!(
                                    "HTTP/1.1 200 OK\r\nSID: {new_sid}\r\n\
                                     TIMEOUT: Second-{granted}\r\n"
                                );
                                granted = 1800;
                                sid = Some(new_sid);
                                response
                            }
                            ("SUBSCRIBE", Some(_)) => "HTTP/1.1 412 Precondition Failed\r\n".into(),
                            _ => "HTTP/1.1 200 OK\r\n".into(),
                        };
                        log.lock()
                            .unwrap()
                            .push(format!("{method} {}", sid.as_deref().unwrap_or("-")));
                        let _ = stream.write_all(
                            format!("{response}Content-Length: 0\r\nConnection: close\r\n\r\n")
                                .as_bytes(),
                        );
                    }
                }
            });

            Some(Self {
                log,
                stop,
                thread: Some(thread),
            })
        }

        fn requests(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl Drop for FakeSpeaker {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            // Wake the blocked `accept` so the thread sees the flag.
            let _ = std::net::TcpStream::connect("127.0.0.1:1400");
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// A manager wired to a router of its own, plus the receiver the router forwards to.
    fn manager_with_router() -> (
        SubscriptionManager,
        Arc<EventRouter>,
        tokio::sync::mpsc::UnboundedReceiver<callback_server::router::NotificationPayload>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let router = Arc::new(EventRouter::new(tx));
        let manager = SubscriptionManager::new("http://127.0.0.1:3400/callback".to_string())
            .with_event_router(Arc::clone(&router));
        (manager, router, rx)
    }

    /// Whether `router` forwards a NOTIFY for `sid` (rather than buffering it as unknown).
    async fn routes(
        router: &EventRouter,
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<callback_server::router::NotificationPayload>,
        sid: &str,
    ) -> bool {
        router.route_event(sid.to_string(), String::new()).await;
        rx.try_recv().is_ok()
    }

    /// A speaker that has forgotten the SID answers RENEW with 412. `check_renewals` must
    /// then resubscribe and swap the new SID in everywhere the old one was, rather than
    /// retrying the dead RENEW forever and leaving the registration on polling.
    #[tokio::test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    async fn test_renewal_412_resubscribes_and_swaps_sid() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let Some(speaker) = FakeSpeaker::bind(&["uuid:first", "uuid:second"]) else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no fake speaker can be bound");
            return;
        };
        let (manager, router, mut rx) = manager_with_router();
        let registration_id = RegistrationId::new(1);
        let pair = SpeakerServicePair::new("127.0.0.1".parse().unwrap(), Service::AVTransport);

        let first = manager
            .create_subscription(registration_id, pair)
            .await
            .expect("the fake speaker accepts the SUBSCRIBE");
        assert_eq!(first.subscription_id(), "uuid:first");
        assert!(
            first.needs_renewal(),
            "precondition: a 60s grant is due at once"
        );
        // The broker registers each new SID with the router; do the same.
        router.register("uuid:first".to_string()).await;
        first.set_polling_active(true);
        drop(first);

        manager.check_renewals().await.expect("check_renewals");

        let current = manager
            .get_subscription(registration_id)
            .await
            .expect("the registration keeps a subscription");
        assert_eq!(current.subscription_id(), "uuid:second");
        assert!(manager
            .get_subscription_by_sid("uuid:first")
            .await
            .is_none());
        assert!(
            current.is_polling_active(),
            "the polling flag carries over, or stats lose track of the fallback"
        );
        assert!(
            routes(&router, &mut rx, "uuid:second").await,
            "the router must forward NOTIFYs for the new SID"
        );
        assert!(
            !routes(&router, &mut rx, "uuid:first").await,
            "the router must release the old SID"
        );
        assert_eq!(
            speaker.requests(),
            [
                "SUBSCRIBE uuid:first",
                "SUBSCRIBE uuid:first", // the RENEW, answered 412
                "SUBSCRIBE uuid:second",
                "UNSUBSCRIBE uuid:first",
            ]
        );

        manager.shutdown().await.expect("shutdown");
    }

    /// If the registration is removed while the replacement SUBSCRIBE is in flight, the
    /// new subscription must be cancelled rather than stored, or it would resurrect a
    /// registration nobody can unregister any more.
    ///
    /// Driven deterministically: the stale wrapper is exactly what an in-flight
    /// resubscribe holds when `remove_subscription` runs during its SUBSCRIBE.
    #[tokio::test]
    #[allow(clippy::print_stderr)] // reports a skip under --nocapture
    async fn test_resubscribe_after_removal_cancels_new_subscription() {
        let _port = crate::SPEAKER_PORT_LOCK.lock().await;
        let Some(speaker) = FakeSpeaker::bind(&["uuid:first", "uuid:second"]) else {
            eprintln!("skipped: 127.0.0.1:1400 is in use, so no fake speaker can be bound");
            return;
        };
        let (manager, router, mut rx) = manager_with_router();
        let registration_id = RegistrationId::new(1);
        let pair = SpeakerServicePair::new("127.0.0.1".parse().unwrap(), Service::AVTransport);

        let stale = manager
            .create_subscription(registration_id, pair)
            .await
            .expect("the fake speaker accepts the SUBSCRIBE");
        router.register("uuid:first".to_string()).await;
        manager
            .remove_subscription(registration_id)
            .await
            .expect("remove");
        assert!(
            !routes(&router, &mut rx, "uuid:first").await,
            "remove_subscription releases the SID it removed"
        );

        let outcome = manager
            .replace_subscription(stale)
            .await
            .expect("the SUBSCRIBE itself succeeds");

        assert_eq!(outcome, ResubscribeOutcome::Gone);
        assert!(manager.get_subscription(registration_id).await.is_none());
        assert!(!routes(&router, &mut rx, "uuid:second").await);
        assert_eq!(
            speaker.requests(),
            [
                "SUBSCRIBE uuid:first",
                "UNSUBSCRIBE uuid:first",
                "SUBSCRIBE uuid:second",
                "UNSUBSCRIBE uuid:second",
            ]
        );
    }
}
