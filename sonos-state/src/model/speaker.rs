//! Speaker information type

use super::SpeakerId;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// Information about a Sonos speaker device
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Speaker {
    /// Unique speaker identifier
    pub id: SpeakerId,
    /// Friendly name of the speaker
    pub name: String,
    /// Room name where the speaker is located
    pub room_name: String,
    /// IP address of the speaker
    pub ip_address: IpAddr,
    /// Port number (typically 1400)
    pub port: u16,
    /// Model name (e.g., "Sonos One", "Sonos Play:1")
    pub model_name: String,
    /// Boot sequence number from topology events (used by GroupManagement AddMember)
    pub boot_seq: u32,
}
