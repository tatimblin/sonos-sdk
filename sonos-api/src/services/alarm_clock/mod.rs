//! AlarmClock service: the household's alarms and clock settings
//!
//! Every speaker serves it, satellites included, and every one reports the
//! same household-wide values, so one subscription covers the household.
//!
//! # Control Operations
//! ```rust,ignore
//! use sonos_api::services::alarm_clock;
//!
//! let op = alarm_clock::list_alarms().build()?;
//! let alarms = client.execute_enhanced("192.168.1.100", op)?;
//! println!("{}", alarms.current_alarm_list); // <Alarms><Alarm ID="..." .../></Alarms>
//!
//! // `settings` is an `AlarmSettings`; building validates it.
//! let id = client
//!     .execute_enhanced("192.168.1.100", alarm_clock::create_alarm(settings.clone()).build()?)?
//!     .assigned_id;
//! client.execute_enhanced("192.168.1.100", alarm_clock::update_alarm(id, settings).build()?)?;
//! client.execute_enhanced("192.168.1.100", alarm_clock::destroy_alarm(id).build()?)?;
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = alarm_clock::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::alarm_clock::AlarmClockEvent;
//!
//! let state = AlarmClockEvent::from_xml(xml_content)?.into_state();
//! ```
//!
//! # Important Notes
//! - The alarm list is not evented. Creating, changing or deleting an alarm
//!   sends only a new `AlarmListVersion`; `ListAlarms` returns the list.
//! - The AlarmClock actions take no `InstanceID`; `CreateAlarm`, `UpdateAlarm`
//!   and `DestroyAlarm` send exactly the SCPD's arguments.
//! - The first NOTIFY carries every variable; each later one carries only the
//!   variable that changed.

pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event types
pub use events::AlarmClockEvent;
pub use state::AlarmClockState;
