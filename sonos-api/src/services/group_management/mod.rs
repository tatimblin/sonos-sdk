//! GroupManagement service for speaker group membership operations
//!
//! This service handles group membership operations (add/remove members, track buffering)
//! for Sonos speaker groups. Operations should only be sent to the group coordinator.
//!
//! # Control Operations
//! ```rust,ignore
//! use sonos_api::services::group_management;
//!
//! let add_op = group_management::add_member("RINCON_123".to_string(), 1).build()?;
//! client.execute_enhanced("192.168.1.100", add_op)?;
//! ```
//!
//! # Event Subscriptions
//! ```rust,ignore
//! let subscription = group_management::subscribe(&client, "192.168.1.100", "http://callback")?;
//! ```
//!
//! # Event Handling
//! ```rust,ignore
//! use sonos_api::services::group_management::GroupManagementEvent;
//!
//! let state = GroupManagementEvent::from_xml(xml_content)?.into_state();
//! ```
//!
//! # Important Notes
//! - Operations should only be sent to the group coordinator

pub mod events;
pub mod operations;
pub mod state;

// Re-export operations for convenience
pub use operations::*;

// Re-export event types
pub use events::GroupManagementEvent;
pub use state::GroupManagementState;

/// Service constant for GroupManagement
pub const SERVICE: crate::Service = crate::Service::GroupManagement;

/// Subscribe to GroupManagement events
pub fn subscribe(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe(ip, SERVICE, callback_url)
}

/// Subscribe to GroupManagement events with custom timeout
pub fn subscribe_with_timeout(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
    timeout_seconds: u32,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe_with_timeout(ip, SERVICE, callback_url, timeout_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_module_service_constant() {
        assert_eq!(SERVICE, crate::Service::GroupManagement);
    }
}
