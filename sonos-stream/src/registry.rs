//! Speaker and service registration with duplicate protection
//!
//! This module provides thread-safe registration and management of speaker/service
//! pairs, ensuring that duplicate registrations are prevented and providing
//! efficient lookup capabilities.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::RwLock;

use crate::error::{RegistryError, RegistryResult};

/// Unique identifier for a speaker/service registration
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RegistrationId(u64);

impl RegistrationId {
    /// Create a new RegistrationId with the given value
    pub fn new(id: u64) -> Self {
        Self(id)
    }
}

impl std::fmt::Display for RegistrationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "reg-{}", self.0)
    }
}

/// A speaker and service type pair
#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub(crate) struct SpeakerServicePair {
    /// IP address of the speaker
    pub(crate) speaker_ip: IpAddr,
    /// UPnP service type
    pub(crate) service: sonos_api::Service,
}

impl SpeakerServicePair {
    /// Create a new SpeakerServicePair
    pub(crate) fn new(speaker_ip: IpAddr, service: sonos_api::Service) -> Self {
        Self {
            speaker_ip,
            service,
        }
    }
}

/// Both directions of the registration mapping, kept under one lock so they never
/// disagree.
#[derive(Default)]
struct Registrations {
    by_id: HashMap<RegistrationId, SpeakerServicePair>,
    by_pair: HashMap<SpeakerServicePair, RegistrationId>,
}

/// Thread-safe registry for speaker/service pairs with duplicate protection
///
/// This registry maintains bidirectional mappings between registration IDs and
/// speaker/service pairs, allowing for efficient lookups in both directions
/// while preventing duplicate registrations.
pub(crate) struct SpeakerServiceRegistry {
    registrations: RwLock<Registrations>,

    /// Atomic counter for generating unique registration IDs
    next_id: AtomicU64,

    /// Maximum number of registrations allowed
    max_registrations: usize,
}

impl SpeakerServiceRegistry {
    /// Create a new registry with the specified maximum registrations
    pub(crate) fn new(max_registrations: usize) -> Self {
        Self {
            registrations: RwLock::new(Registrations::default()),
            next_id: AtomicU64::new(1),
            max_registrations,
        }
    }

    /// Register a speaker/service pair, also reporting whether it already existed.
    ///
    /// Returns `(id, was_duplicate)`: for a pair that is already registered, the
    /// existing ID and `true`. The verdict is decided under the write lock that
    /// performs the insert. That is what makes it race-free: a "check, then register"
    /// pair in the caller would report two genuinely concurrent first-registrations as
    /// both new.
    pub(crate) async fn register(
        &self,
        speaker_ip: IpAddr,
        service: sonos_api::Service,
    ) -> RegistryResult<(RegistrationId, bool)> {
        let pair = SpeakerServicePair::new(speaker_ip, service);
        let mut registrations = self.registrations.write().await;

        if let Some(existing_id) = registrations.by_pair.get(&pair) {
            return Ok((*existing_id, true));
        }

        if registrations.by_id.len() >= self.max_registrations {
            return Err(RegistryError::RegistryFull {
                max_registrations: self.max_registrations,
            });
        }

        let registration_id = RegistrationId::new(self.next_id.fetch_add(1, Ordering::Relaxed));
        registrations.by_id.insert(registration_id, pair.clone());
        registrations.by_pair.insert(pair, registration_id);

        Ok((registration_id, false))
    }

    /// Unregister a registration ID and return the associated pair
    pub(crate) async fn unregister(
        &self,
        registration_id: RegistrationId,
    ) -> RegistryResult<SpeakerServicePair> {
        let mut registrations = self.registrations.write().await;

        let pair = registrations
            .by_id
            .remove(&registration_id)
            .ok_or(RegistryError::NotFound(registration_id))?;
        registrations.by_pair.remove(&pair);

        Ok(pair)
    }

    /// Get the speaker/service pair for a registration ID
    pub(crate) async fn get_pair(
        &self,
        registration_id: RegistrationId,
    ) -> Option<SpeakerServicePair> {
        self.registrations
            .read()
            .await
            .by_id
            .get(&registration_id)
            .cloned()
    }

    /// How many registrations are for `speaker_ip`.
    pub(crate) async fn count_for_speaker(&self, speaker_ip: IpAddr) -> usize {
        self.registrations
            .read()
            .await
            .by_id
            .values()
            .filter(|pair| pair.speaker_ip == speaker_ip)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn test_register_reports_duplicate_only_for_repeats() {
        let registry = SpeakerServiceRegistry::new(100);
        let ip: IpAddr = "203.0.113.50".parse().unwrap();
        let service = sonos_api::Service::AVTransport;

        let (first_id, first_was_duplicate) = registry.register(ip, service).await.unwrap();
        assert!(
            !first_was_duplicate,
            "a first registration is not a duplicate"
        );

        let (second_id, second_was_duplicate) = registry.register(ip, service).await.unwrap();
        assert!(second_was_duplicate, "a repeat registration is a duplicate");
        assert_eq!(
            first_id, second_id,
            "the duplicate must return the pre-existing ID"
        );
        assert_eq!(registry.count_for_speaker(ip).await, 1);

        // A different service on the same speaker is a distinct pair, not a duplicate.
        let (other_id, other_service_was_duplicate) = registry
            .register(ip, sonos_api::Service::RenderingControl)
            .await
            .unwrap();
        assert!(
            !other_service_was_duplicate,
            "a different service on the same speaker is a new registration"
        );
        assert_ne!(other_id, first_id);
        assert_eq!(registry.count_for_speaker(ip).await, 2);
    }

    #[tokio::test]
    async fn test_unregistration() {
        let registry = SpeakerServiceRegistry::new(100);
        let ip: IpAddr = "192.168.1.100".parse().unwrap();
        let service = sonos_api::Service::AVTransport;

        let (reg_id, _) = registry.register(ip, service).await.unwrap();
        assert_eq!(
            registry.get_pair(reg_id).await,
            Some(SpeakerServicePair::new(ip, service))
        );

        let pair = registry.unregister(reg_id).await.unwrap();
        assert_eq!(pair, SpeakerServicePair::new(ip, service));
        assert_eq!(registry.get_pair(reg_id).await, None);
        assert_eq!(registry.count_for_speaker(ip).await, 0);
        assert!(matches!(
            registry.unregister(reg_id).await,
            Err(RegistryError::NotFound(_))
        ));

        // The pair is free again: registering it is not a duplicate.
        let (_, was_duplicate) = registry.register(ip, service).await.unwrap();
        assert!(!was_duplicate);
    }

    #[tokio::test]
    async fn test_registration_limit() {
        let registry = SpeakerServiceRegistry::new(2);
        let ip1: IpAddr = "192.168.1.100".parse().unwrap();
        let ip2: IpAddr = "192.168.1.101".parse().unwrap();
        let ip3: IpAddr = "192.168.1.102".parse().unwrap();
        let service = sonos_api::Service::AVTransport;

        // First two should succeed
        assert!(registry.register(ip1, service).await.is_ok());
        assert!(registry.register(ip2, service).await.is_ok());

        // Third should fail
        let result = registry.register(ip3, service).await;
        assert!(matches!(result, Err(RegistryError::RegistryFull { .. })));
    }

    #[tokio::test]
    async fn test_concurrent_access() {
        let registry = Arc::new(SpeakerServiceRegistry::new(100));
        let ip: IpAddr = "192.168.1.100".parse().unwrap();
        let service = sonos_api::Service::AVTransport;

        // Simulate concurrent registration attempts
        let mut handles = tokio::task::JoinSet::new();
        for _ in 0..10 {
            let registry = Arc::clone(&registry);
            handles.spawn(async move { registry.register(ip, service).await.unwrap() });
        }
        let mut results = Vec::new();
        while let Some(joined) = handles.join_next().await {
            results.push(joined.unwrap());
        }

        // All return the same ID, and exactly one saw the pair as new.
        assert!(results.iter().all(|(id, _)| *id == results[0].0));
        assert_eq!(results.iter().filter(|(_, dup)| !dup).count(), 1);
        assert_eq!(registry.count_for_speaker(ip).await, 1);
    }
}
