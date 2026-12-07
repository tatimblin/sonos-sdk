//! Error types for sonos-state

/// Result type for sonos-state operations
pub type Result<T> = std::result::Result<T, StateError>;

/// Errors that can occur during state management
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    /// A device's IP address did not parse
    #[error("Invalid IP address: {0}")]
    InvalidIpAddress(String),
}
