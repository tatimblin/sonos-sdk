//! Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Not intended for direct use.
//!
//! # Sonos Event Manager
//!
//! A sync-first facade for intelligent Sonos event subscription management with automatic
//! reference counting and resource cleanup.
//!
//! ## Overview
//!
//! The Sonos Event Manager provides a fully synchronous interface for working with Sonos
//! device events. All async operations are hidden in a background worker thread, so users
//! never need to use async/await.
//!
//! ## Key Features
//!
//! - **Sync-First API**: All methods are synchronous - no async/await required
//! - **Automatic Lifecycle Management**: UPnP subscriptions created on first consumer, destroyed on last drop
//! - **Reference Counting**: Thread-safe tracking of active consumers per device/service pair
//! - **Resource Efficient**: Only subscribe to events that are actually being consumed
//! - **Background Processing**: Async event handling hidden in dedicated worker thread
//!
//! ## Usage
//!
//! ```rust,ignore
//! use sonos_event_manager::SonosEventManager;
//! use sonos_api::{Service, SpeakerId};
//!
//! // Create the event manager (sync - no .await!)
//! let manager = SonosEventManager::new()?;
//!
//! // Subscribe while the guard lives (sync, ref-counted)
//! let ip = "192.168.1.100".parse()?;
//! let guard = manager.acquire_watch(&SpeakerId::new("RINCON_1"), "volume", ip, Service::RenderingControl)?;
//!
//! // Iterate over events (blocking)
//! for event in manager.iter() {
//!     println!("Event from {:?}: {:?}", event.speaker_ip, event.service);
//! }
//!
//! // Dropping the guard releases the subscription after a 50 ms grace period
//! drop(guard);
//! ```
//!
//! ## Architecture
//!
//! The event manager implements the **Reference-Counted Observable** pattern
//! on top of [`sublease`]: one pool keyed by `(ip, service)`, whose transport
//! enqueues `Subscribe`/`Unsubscribe` commands for the worker thread.
//!
//! 1. **Demand-Driven Subscriptions**: the first `WatchGuard` for a pair subscribes
//! 2. **Reference Counting**: each further guard shares that subscription
//! 3. **Grace period**: when the last guard drops, teardown waits 50 ms for a re-acquire
//! 4. **Background Processing**: all async operations run on a dedicated worker thread
//!
//! This approach is similar to RxJS's `refCount()` operator or connection pooling with reference counting.

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

pub mod error;
pub mod iter;
pub mod manager;
pub mod worker;

// Re-export main types for convenience
pub use error::{EventManagerError, Result};
pub use iter::EventManagerIterator;
pub use manager::{SonosEventManager, WatchGuard, WatchRegistry};

// Re-export commonly used types from dependencies
pub use sonos_api::Service;
pub use sonos_stream::events::EnrichedEvent;
pub use sonos_stream::BrokerConfig;

/// Prelude module for convenient imports
///
/// Use this to import the most commonly used types and traits:
///
/// ```rust
/// use sonos_event_manager::prelude::*;
/// ```
pub mod prelude {
    pub use crate::{
        BrokerConfig, EnrichedEvent, EventManagerError, EventManagerIterator, Result, Service,
        SonosEventManager,
    };
}
