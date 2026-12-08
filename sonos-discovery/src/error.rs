//! Error type for the discovery internals.
//!
//! Discovery never returns these to callers: a device that fails to answer is
//! skipped and logged, and a search that cannot start yields no devices.

/// Why one step of discovery failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DiscoveryError {
    /// Socket creation, M-SEARCH send, or the description HTTP request failed.
    #[error("Network error: {0}")]
    NetworkError(String),
    /// A device description could not be parsed.
    #[error("Parse error: {0}")]
    ParseError(String),
}

pub(crate) type Result<T> = std::result::Result<T, DiscoveryError>;
