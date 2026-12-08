//! Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Not intended for direct use.
//!
//! Generic UPnP callback server for receiving event notifications.
//!
//! This crate provides a lightweight HTTP server for handling UPnP NOTIFY requests.
//! It is designed to be generic and has no knowledge of device-specific protocols.
//!
//! # Overview
//!
//! - [`CallbackServer`]: HTTP server that binds a local port and receives UPnP NOTIFY
//!   requests. Dropping it shuts it down.
//! - [`EventRouter`]: Forwards each event whose subscription ID is registered to a
//!   channel, and briefly buffers events for IDs that are not registered yet.
//! - [`NotificationPayload`]: The subscription ID, raw XML body and arrival instant
//!   of one notification.
//! - [`FirewallDetectionCoordinator`]: Decides per device whether events reach the
//!   server at all, by waiting for the first one after a subscription.
//!
//! All device-specific logic (speaker IDs, service types, event parsing) belongs to
//! the consuming crate, `sonos-sdk-stream`.
//!
//! # Example
//!
//! ```no_run
//! use callback_server::{CallbackServer, NotificationPayload};
//! use tokio::sync::mpsc;
//!
//! #[tokio::main]
//! async fn main() -> Result<(), String> {
//!     let (tx, mut rx) = mpsc::unbounded_channel::<NotificationPayload>();
//!     let server = CallbackServer::new((3400, 3500), tx).await?;
//!     println!("Callback server listening at: {}", server.base_url());
//!
//!     // Only events for registered subscription IDs are forwarded.
//!     server.router().register("uuid:subscription-123".to_string()).await;
//!
//!     while let Some(notification) = rx.recv().await {
//!         println!("Event for {}: {}", notification.subscription_id, notification.event_xml);
//!     }
//!     Ok(())
//! }
//! ```

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

mod firewall_detection;
mod router;
mod server;

pub use firewall_detection::{FirewallDetectionCoordinator, FirewallStatus};
pub use router::{EventRouter, NotificationPayload};
pub use server::CallbackServer;
