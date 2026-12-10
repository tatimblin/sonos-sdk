//! Canonical Queue service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use crate::services::content_directory::{self, BrowseFlag};
use crate::SonosClient;

/// The Queue variables the SDK reads.
///
/// Only the version of the queue the transport plays. `Curated`,
/// `QueueOwnerID` and the second queue (`QueueID` 1) reach consumers only as
/// diagnostics.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `QueueState::default()` and set the fields
/// you need:
///
/// ```
/// use sonos_api::services::queue::state::QueueState;
///
/// let mut state = QueueState::default();
/// state.update_id = Some(48);
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct QueueState {
    /// This speaker's version of its queue `Q:0` (`UpdateID` of `QueueID`
    /// 0). It rises on every track added, removed or moved, and is the
    /// `UpdateID` `Browse` of `Q:0` returns. `None` when the event is about
    /// another queue only.
    pub update_id: Option<u32>,
}

/// The queue the transport plays.
const PLAYBACK_QUEUE: &str = "Q:0";

/// Poll a speaker for its Queue state.
///
/// One request: a one-object `ContentDirectory` `Browse` of `Q:0`, whose
/// `UpdateID` is the version a NOTIFY carries.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<QueueState> {
    // One object, not zero: Sonos answers RequestedCount 0 with every object.
    let browse = content_directory::browse(
        PLAYBACK_QUEUE.to_string(),
        BrowseFlag::DirectChildren,
        "*".to_string(),
        0,
        1,
        String::new(),
    )
    .build()?;
    let queue = client.execute_enhanced(ip, browse)?;

    Ok(QueueState {
        update_id: Some(queue.update_id),
    })
}
