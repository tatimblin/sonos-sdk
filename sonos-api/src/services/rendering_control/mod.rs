//! RenderingControl service for audio rendering operations and events
//!
//! This service handles audio rendering operations on individual Sonos speakers
//! and related events (volume changes, mute state changes, etc.).
//!
//! # Operations
//!
//! | Operation | Description |
//! |-----------|-------------|
//! | `get_volume` / `set_volume` | Get/set volume level (0-100) |
//! | `set_relative_volume` | Adjust volume relatively (-100 to +100) |
//! | `get_mute` / `set_mute` | Get/set mute state |
//! | `get_bass` / `set_bass` | Get/set bass level (-10 to +10) |
//! | `get_treble` / `set_treble` | Get/set treble level (-10 to +10) |
//! | `get_loudness` / `set_loudness` | Get/set loudness compensation |
//! | `get_output_fixed` | Whether the line-out is fixed (volume changes ignored) |
//! | `get_room_calibration_status` / `set_room_calibration_status` | Get whether Trueplay is on and calibrated / turn it on or off |
//!
//! # Examples
//! ```rust,ignore
//! use sonos_api::services::rendering_control;
//!
//! // Volume
//! let op = rendering_control::set_volume("Master".to_string(), 75).build()?;
//! client.execute_enhanced("192.168.1.100", op)?;
//!
//! // Mute
//! let op = rendering_control::get_mute("Master".to_string()).build()?;
//! let response = client.execute_enhanced("192.168.1.100", op)?;
//! println!("Muted: {}", response.current_mute);
//!
//! // Bass / Treble
//! let op = rendering_control::set_bass(5).build()?;
//! client.execute_enhanced("192.168.1.100", op)?;
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = rendering_control::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::rendering_control::RenderingControlEvent;
//!
//! let state = RenderingControlEvent::from_xml(xml_content)?.into_state();
//! ```

pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event types
pub use events::RenderingControlEvent;
pub use state::{HomeTheaterState, RenderingControlState};
