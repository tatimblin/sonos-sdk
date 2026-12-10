//! AudioIn service: a speaker's analog line-in input
//!
//! Only speakers with a line-in jack serve it: Connect, Connect:Amp, Amp,
//! Port, Play:5, Five and Era 100/300. Any other speaker answers its SUBSCRIBE
//! with 503 and its actions with HTTP 500.
//!
//! # Control Operations
//! ```rust,ignore
//! use sonos_api::services::audio_in;
//!
//! let op = audio_in::get_line_in_level().build()?;
//! let level = client.execute_enhanced("192.168.1.100", op)?;
//! println!("{} / {}", level.current_left_line_in_level, level.current_right_line_in_level);
//!
//! // Each level must be 1 to 10; anything else fails before a request is sent.
//! let op = audio_in::set_line_in_level(4, 4).build()?;
//! client.execute_enhanced("192.168.1.100", op)?;
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = audio_in::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::audio_in::AudioInEvent;
//!
//! let state = AudioInEvent::from_xml(xml_content)?.into_state();
//! ```
//!
//! # Important Notes
//! - Every first NOTIFY carries `AudioInputName`, `Icon`, `LineInConnected`,
//!   `LeftLineInLevel` and `RightLineInLevel`. A level change sends both
//!   levels and nothing else.
//! - No action returns `LineInConnected`: only a NOTIFY carries it.
//! - `Playing` is marked evented in the service description but no speaker
//!   has been seen to send it; it is not read.
//! - `AudioInputName` and `Icon` are not read here either. They reach
//!   consumers through sonos-state's diagnostic stream.

pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event types
pub use events::AudioInEvent;
pub use state::AudioInState;
