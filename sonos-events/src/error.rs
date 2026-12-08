//! The polling error type.

#[derive(Debug, thiserror::Error)]
pub(crate) enum PollingError {
    #[error("Network error during polling: {0}")]
    Network(String),

    #[error("Polling task failed: {0}")]
    TaskFailed(String),
}

pub(crate) type PollingResult<T> = Result<T, PollingError>;
