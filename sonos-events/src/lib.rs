//! Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Not intended for direct use.
//!
//! # Sonos events
//!
//! UPnP event subscriptions for Sonos speakers behind a synchronous, reference-counted
//! facade. One background thread runs one Tokio runtime, which owns:
//!
//! - the HTTP callback server that receives NOTIFY requests;
//! - the subscriptions, renewed at half their granted timeout and resubscribed when a
//!   speaker has forgotten them;
//! - the polling fallback, used wherever events do not arrive: a failed SUBSCRIBE, no
//!   first NOTIFY after a SUBSCRIBE, a subscription lost and not renewed, or a device
//!   already known to be firewalled. An idle speaker that has sent its first NOTIFY stays
//!   on events however long it is quiet.
//!
//! A NOTIFY and a poll both produce sonos-api's state type for the service, delivered as
//! one stream of [`EnrichedEvent`]s whose [`EventSource`] says which it was.
//!
//! ## Usage
//!
//! ```rust,ignore
//! use sonos_events::SonosEventManager;
//! use sonos_api::{Service, SpeakerId};
//!
//! let manager = SonosEventManager::new();
//!
//! // Subscribe while the guard lives (ref-counted per `(ip, service)`).
//! let ip = "192.168.1.100".parse()?;
//! let guard = manager.acquire_watch(&SpeakerId::new("RINCON_1"), "volume", ip, Service::RenderingControl)?;
//!
//! // Take the event stream (once) and block on it.
//! let events = manager.take_events().expect("first call");
//! for event in events {
//!     println!("Event from {:?}: {:?}", event.speaker_ip, event.service);
//! }
//!
//! // Dropping the last guard unsubscribes after a 50 ms grace period.
//! drop(guard);
//! ```

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

mod broker;
pub mod callback;
mod config;
mod error;
pub mod events;
mod firewall;
mod manager;
mod manager_error;
mod polling;
mod registry;
mod subscription;
mod worker;

pub use broker::EventBroker;
pub use error::{BrokerError, PollingError, RegistryError};
pub use events::iterator::EventIterator;
pub use events::types::{EnrichedEvent, EventData, EventSource};
pub use firewall::{FirewallDetectionCoordinator, FirewallStatus};
pub use manager::{SonosEventManager, WatchGuard, WatchRegistry};
pub use manager_error::EventManagerError;
pub use registry::RegistrationId;
pub use sonos_api::Service;

/// Held by every test that binds a fake speaker on `127.0.0.1:1400`. The SOAP client
/// always targets port 1400, so those tests cannot pick their own port, and run in
/// parallel all but one would find it taken and skip.
#[cfg(test)]
pub(crate) static SPEAKER_PORT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod fake_speaker;
