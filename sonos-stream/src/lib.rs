//! Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Not intended for direct use.
//!
//! # Sonos Stream - Event Streaming and Subscription Management
//!
//! This crate provides a modern event streaming and subscription management system for Sonos devices.
//! It integrates with SonosClient's subscription lifecycle management, provides transparent event/polling
//! fallback, and exposes events through an optimized iterator interface designed for state management.
//!
//! ## Key Features
//!
//! - **Transparent Event/Polling Switching**: Automatically switches between UPnP events and polling
//!   based on firewall detection and event availability
//! - **Proactive Firewall Detection**: Uses existing callback-server infrastructure to immediately
//!   detect firewall blocking and start polling without delay
//! - **Optimal State Management**: Provides both sync and async iterator interfaces, with sync being
//!   best practice for local state management
//! - **Changes Only Pattern**: Events contain only deltas, consumers handle initial state via queries
//! - **Intelligent Fallback**: Automatically falls back to polling when events are unavailable
//! - **Resource Efficient**: Shares HTTP clients and connection pools across operations
//!
//! ## Basic Usage
//!
//! ```rust,ignore
//! use sonos_stream::{EventBroker, BrokerConfig, Service};
//!
//! let mut broker = EventBroker::new(BrokerConfig::default()).await?;
//!
//! // Register speakers with automatic duplicate protection
//! let reg1 = broker.register_speaker_service("192.168.1.100".parse()?, Service::AVTransport).await?;
//!
//! // Process events with optimal sync iterator for state management
//! let mut events = broker.event_iterator();
//! for event in events.iter() {
//!     // Handle events - transparent switching between UPnP events and polling
//! }
//! ```
//!
//! ## Architecture
//!
//! The crate is structured around several key components:
//!
//! - [`EventBroker`] - Main interface for registration and event streaming
//! - [`registry`] - Speaker/service pair registration with duplicate protection
//! - [`subscription`] - Integration with SonosClient's ManagedSubscription lifecycle
//! - [`polling`] - Intelligent polling system with service-specific strategies
//! - [`events`] - Event processing, enrichment, and iterator interfaces

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

pub mod broker;
pub mod config;
pub mod error;
pub mod events;
pub mod polling;
pub mod registry;
pub mod subscription;

// Re-export main types for easy access
pub use broker::{EventBroker, PollingReason, RegistrationResult};
pub use config::BrokerConfig;
pub use error::{BrokerError, PollingError, RegistryError, SubscriptionError};
pub use events::iterator::EventIterator;
pub use events::types::{EnrichedEvent, EventData, EventSource};
pub use registry::{RegistrationId, SpeakerServicePair};

// Re-export types from dependencies that users commonly need
pub use callback_server::firewall_detection::FirewallStatus;
pub use sonos_api::Service;

/// Held by every test that binds a fake speaker on `127.0.0.1:1400`. The SOAP client
/// always targets port 1400, so those tests cannot pick their own port, and run in
/// parallel all but one would find it taken and skip.
#[cfg(test)]
pub(crate) static SPEAKER_PORT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod fake_speaker;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crate_exports() {
        // Ensure all main types are properly exported
        let _config = BrokerConfig::default();

        // Test that we can create RegistrationId and SpeakerServicePair
        let _reg_id = RegistrationId::new(1);
        let _pair = SpeakerServicePair {
            speaker_ip: "192.168.1.100".parse().unwrap(),
            service: Service::AVTransport,
        };
    }
}
