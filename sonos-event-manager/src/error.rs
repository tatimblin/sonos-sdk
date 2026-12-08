use thiserror::Error;

/// Errors that can occur in the Sonos Event Manager
#[derive(Error, Debug)]
pub enum EventManagerError {
    /// Background worker disconnected
    #[error("Background worker has disconnected")]
    WorkerDisconnected,
}

/// Result type for Event Manager operations
pub(crate) type Result<T> = std::result::Result<T, EventManagerError>;
