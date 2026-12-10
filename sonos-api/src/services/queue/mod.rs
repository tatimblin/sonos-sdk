//! Queue service: the versions of the speaker's queues
//!
//! A group plays its coordinator's queue. Each speaker events its own queues'
//! versions; a group member's own queue is not the group's (live: members of
//! a 224-track group held 0 tracks, or a stale copy). Every speaker serves it
//! except home-theater satellites.
//!
//! The SDK uses only its events. The queue itself is read with
//! `ContentDirectory` `Browse` of `Q:0`, the same container and the same
//! version number:
//!
//! ```rust,ignore
//! use sonos_api::services::content_directory;
//!
//! let queue = content_directory::browse_children(&client, "192.168.1.100", "Q:0")?;
//! println!("{} tracks, version {}", queue.objects.len(), queue.update_id);
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = queue::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::queue::QueueEvent;
//!
//! let state = QueueEvent::from_xml(xml_content)?.into_state();
//! ```
//!
//! # Important Notes
//! - `LastChange` holds one `QueueID` block per queue. `0` is the queue the
//!   transport plays (`Q:0`); `1` is a second one Sonos keeps (`Q:1`). The
//!   first NOTIFY carries both, later ones only the block that changed.
//! - A block's `UpdateID` rises on every add, remove or reorder. It is the
//!   number `Browse` of the queue returns as `UpdateID`, and the number
//!   `ContentDirectory`'s `ContainerUpdateIDs` gives as `Q:0,<n>`.
//! - No queue action is wrapped here: the AVTransport queue operations
//!   (`AddURIToQueue`, `RemoveTrackFromQueue`, ...) edit it.

pub mod events;
pub mod operations;
pub mod state;

// Re-export the subscription helpers
pub use operations::*;

// Re-export event types
pub use events::QueueEvent;
pub use state::QueueState;
