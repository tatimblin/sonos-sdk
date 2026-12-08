//! Error types for the sonos-stream crate

/// Main error type for the EventBroker
#[derive(Debug, thiserror::Error)]
pub(crate) enum BrokerError {
    #[error("Registry error: {0}")]
    Registry(#[from] RegistryError),

    #[error("Polling error: {0}")]
    Polling(#[from] PollingError),

    #[error("Callback server error: {0}")]
    CallbackServer(String),

    #[error("Event iterator already created")]
    EventIteratorTaken,
}

/// Errors related to speaker/service registry operations
#[derive(Debug, thiserror::Error)]
pub(crate) enum RegistryError {
    #[error("Registration not found: {0}")]
    NotFound(crate::RegistrationId),

    #[error("Registry is full (max registrations: {max_registrations})")]
    RegistryFull { max_registrations: usize },
}

/// Errors related to polling operations
#[derive(Debug, thiserror::Error)]
pub(crate) enum PollingError {
    #[error("Network error during polling: {0}")]
    Network(String),

    #[error("Polling task failed: {0}")]
    TaskFailed(String),

    #[error("Too many polling tasks (max: {max_concurrent_tasks})")]
    TooManyTasks { max_concurrent_tasks: usize },
}

/// Errors related to subscription management
#[derive(Debug, thiserror::Error)]
pub(crate) enum SubscriptionError {
    #[error("Subscription failed to create: {0}")]
    CreationFailed(String),

    #[error("Subscription renewal failed: {0}")]
    RenewalFailed(String),

    #[error("Unsubscribe failed: {0}")]
    UnsubscribeFailed(String),

    #[error("No subscription for this registration")]
    NotFound,
}

/// Errors related to event processing
#[derive(Debug, thiserror::Error)]
pub(crate) enum EventProcessingError {
    #[error("Event parsing failed: {0}")]
    Parsing(String),

    #[error("No subscription found for SID: {0}")]
    UnknownSubscription(String),

    #[error("Channel closed")]
    ChannelClosed,
}

/// Result type alias for BrokerError
pub(crate) type BrokerResult<T> = Result<T, BrokerError>;

/// Result type alias for RegistryError
pub(crate) type RegistryResult<T> = Result<T, RegistryError>;

/// Result type alias for SubscriptionError
pub(crate) type SubscriptionResult<T> = Result<T, SubscriptionError>;

/// Result type alias for PollingError
pub(crate) type PollingResult<T> = Result<T, PollingError>;

/// Result type alias for EventProcessingError
pub(crate) type EventProcessingResult<T> = Result<T, EventProcessingError>;

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;

    #[test]
    fn test_error_chaining() {
        let registry_err = RegistryError::NotFound(crate::RegistrationId::new(1));
        let broker_err = BrokerError::Registry(registry_err);

        assert!(broker_err.to_string().contains("Registry error"));
        assert!(broker_err.source().is_some());
    }
}
