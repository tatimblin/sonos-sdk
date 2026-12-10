//! The polling error type.

#[derive(Debug, thiserror::Error)]
pub(crate) enum PollingError {
    #[error("Network error during polling: {0}")]
    Network(String),

    #[error("Polling task failed: {0}")]
    TaskFailed(String),

    #[error("No poll for {0:?}: add an arm to poll_sonos")]
    Unsupported(sonos_api::Service),
}

pub(crate) type PollingResult<T> = Result<T, PollingError>;
