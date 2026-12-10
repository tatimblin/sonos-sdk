//! HTControl service: a home-theater speaker's TV input and IR remote
//!
//! Only home-theater speakers serve it: soundbars (Playbar, Playbase, Beam,
//! Arc, Ray) and the Amp. Any other speaker answers its SUBSCRIBE with 503 and
//! its actions with HTTP 500.
//!
//! # Control Operations
//! ```rust,ignore
//! use sonos_api::services::ht_control;
//!
//! let op = ht_control::get_ir_repeater_state().build()?;
//! let ir = client.execute_enhanced("192.168.1.100", op)?;
//! println!("{}", ir.current_ir_repeater_state); // On, Off or Disabled
//!
//! let op = ht_control::set_led_feedback_state(false).build()?;
//! client.execute_enhanced("192.168.1.100", op)?;
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = ht_control::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::ht_control::HTControlEvent;
//!
//! let state = HTControlEvent::from_xml(xml_content)?.into_state();
//! ```
//!
//! # Important Notes
//! - Only `TOSLinkConnected` and `IRRepeaterState` are evented, and every
//!   NOTIFY carries both.
//! - No action returns `TOSLinkConnected`: only a NOTIFY carries it.
//! - `LEDFeedbackState` and `RemoteConfigured` are not evented; changing the
//!   LED feedback sends no NOTIFY at all, not even an empty one.

pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event types
pub use events::HTControlEvent;
pub use state::HTControlState;
