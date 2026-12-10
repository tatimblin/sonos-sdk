//! DeviceProperties service: one speaker's own settings and identity
//!
//! Room name, bonding (satellites, stereo pairs), battery text, microphone,
//! status light and button lock. Every speaker has it, satellites included, and
//! each one answers for itself.
//!
//! # Control Operations
//! ```rust,ignore
//! use sonos_api::services::device_properties;
//!
//! let op = device_properties::get_zone_attributes().build()?;
//! let zone = client.execute_enhanced("192.168.1.100", op)?;
//!
//! // Status light and button lock: On/Off on the wire, bool here
//! let light = client.execute_enhanced("192.168.1.100", device_properties::get_led_state().build()?)?;
//! client.execute_enhanced("192.168.1.100", device_properties::set_led_state(!light.current_led_state).build()?)?;
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = device_properties::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::device_properties::DevicePropertiesEvent;
//!
//! let state = DevicePropertiesEvent::from_xml(xml_content)?.into_state();
//! ```
//!
//! # Important Notes
//! - Every NOTIFY carries every evented variable, not only the changed ones.
//! - Setting the status light or the button lock sends a NOTIFY in which no
//!   variable changed: neither value is evented.
//! - `SettingsReplicationState` is household-wide. A settings change on any
//!   speaker sends every DeviceProperties subscriber a NOTIFY that differs only
//!   there.

pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event types
pub use events::DevicePropertiesEvent;
pub use state::DevicePropertiesState;
