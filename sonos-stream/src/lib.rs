//! Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Not intended for direct use.
//!
//! # Sonos Stream - Event Streaming and Subscription Management
//!
//! Subscribes to Sonos UPnP services and turns what comes back into one stream of
//! [`EnrichedEvent`]s, polling instead wherever events do not arrive.
//!
//! ## Key Features
//!
//! - **Transparent Event/Polling Switching**: a registration whose UPnP events cannot be
//!   delivered (a failed SUBSCRIBE, no first NOTIFY after a SUBSCRIBE, or a subscription lost
//!   and not renewed) is polled instead, and goes back to events as soon as one arrives. An
//!   idle speaker that has sent its first NOTIFY stays on events however long it is quiet
//! - **Proactive Firewall Detection**: once a device is known to be firewalled, its
//!   later registrations poll from the start
//! - **One Event Shape**: a NOTIFY and a poll both produce sonos-api's State type for the
//!   service. A NOTIFY fills the fields the speaker sent (every field in the first one
//!   after a SUBSCRIBE, the changed ones after that). A poll fills every field it can
//!   read and is emitted only when the state differs from the previous poll
//! - **Subscription Upkeep**: subscriptions are renewed at half their granted timeout and
//!   resubscribed when a speaker has forgotten them
//!
//! ## Basic Usage
//!
//! ```rust,ignore
//! use sonos_stream::{EventBroker, Service};
//!
//! let mut broker = EventBroker::new().await?;
//! let mut events = broker.event_iterator()?;
//!
//! // Registering the same pair twice returns the same ID.
//! let id = broker
//!     .register_speaker_service("192.168.1.100".parse()?, Service::AVTransport)
//!     .await?;
//!
//! while let Some(event) = events.next_async().await {
//!     // UPnP and polling events alike.
//! }
//!
//! broker.unregister_speaker_service(id).await?;
//! ```
//!
//! Dropping the broker stops it; see [`EventBroker`].

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

mod broker;
mod config;
mod error;
pub mod events;
mod polling;
mod registry;
mod subscription;

pub use broker::EventBroker;
pub use error::{BrokerError, PollingError, RegistryError};
pub use events::iterator::EventIterator;
pub use events::types::{EnrichedEvent, EventData, EventSource};
pub use registry::RegistrationId;
pub use sonos_api::Service;

/// Held by every test that binds a fake speaker on `127.0.0.1:1400`. The SOAP client
/// always targets port 1400, so those tests cannot pick their own port, and run in
/// parallel all but one would find it taken and skip.
#[cfg(test)]
pub(crate) static SPEAKER_PORT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod fake_speaker;
