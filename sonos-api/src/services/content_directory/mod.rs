//! ContentDirectory service: the speaker's media server
//!
//! It serves the queue (`Q:0`), Sonos favorites (`FV:2`) and Sonos playlists
//! (`SQ:`) as containers, read with `Browse`. Every speaker serves it except
//! home-theater satellites.
//!
//! # Control Operations
//! ```rust,ignore
//! use sonos_api::services::content_directory;
//!
//! // Every favorite, paged 100 at a time.
//! let favorites = content_directory::browse_children(&client, "192.168.1.100", "FV:2")?;
//! for favorite in &favorites.objects {
//!     println!("{:?}", favorite.title);
//! }
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = content_directory::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::content_directory::ContentDirectoryEvent;
//!
//! let state = ContentDirectoryEvent::from_xml(xml_content)?.into_state();
//! ```
//!
//! # Important Notes
//! - No list is evented. A change sends only new version numbers
//!   (`FavoritesUpdateID`, `SavedQueuesUpdateID`, `ContainerUpdateIDs`);
//!   `Browse` reads the list.
//! - `Browse` returns DIDL-Lite; [`didl::DidlObject::parse_list`] reads it,
//!   whichever container it came from.

pub mod didl;
pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event and DIDL types
pub use didl::DidlObject;
pub use events::ContentDirectoryEvent;
pub use state::ContentDirectoryState;
