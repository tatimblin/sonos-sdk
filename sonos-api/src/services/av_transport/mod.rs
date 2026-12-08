//! AVTransport service for playback control and transport events
//!
//! This service handles transport operations (play, pause, stop) and
//! related events (transport state changes, track changes, etc.).
//!
//! # Control Operations
//! ```rust,ignore
//! use sonos_api::services::av_transport;
//!
//! let play_op = av_transport::play("1".to_string()).build()?;
//! client.execute_enhanced("192.168.1.100", play_op)?;
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = av_transport::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::av_transport::AVTransportEvent;
//!
//! let state = AVTransportEvent::from_xml(xml_content)?.into_state();
//! ```

pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event types
pub use events::AVTransportEvent;
pub use state::AVTransportState;
