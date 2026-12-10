//! Canonical ContentDirectory service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use crate::SonosClient;

/// The ContentDirectory variables the SDK reads.
///
/// None of them is content: each says that a list changed, and `Browse`
/// reads the list. A NOTIFY also carries `ShareIndexInProgress`,
/// `ShareIndexLastError`, `RadioFavoritesUpdateID`, `RadioLocationUpdateID`
/// and `ShareListUpdateID`, which reach consumers only as diagnostics.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `ContentDirectoryState::default()` and set
/// the fields you need:
///
/// ```
/// use sonos_api::services::content_directory::state::ContentDirectoryState;
///
/// let mut state = ContentDirectoryState::default();
/// state.favorites_update_id = Some("RINCON_5CAAFDAE58BD01400,5".to_string());
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ContentDirectoryState {
    /// This speaker's content version (`SystemUpdateID`). It rises on any
    /// change to the queue, favorites or playlists, and differs between
    /// speakers.
    pub system_update_id: Option<u32>,

    /// The containers that changed, with their new versions
    /// (`ContainerUpdateIDs`), as sent: `containerId,updateId` pairs in one
    /// comma-separated list, e.g. `Q:0,48` or `R:0,2,FV:2,2`. Each number is
    /// what `Browse` of that container returns as `UpdateID`, on this speaker.
    pub container_update_ids: Option<String>,

    /// The household's Sonos favorites version (`FavoritesUpdateID`),
    /// `<UUID of the speaker that made the last edit>,<counter>`. Every
    /// speaker reports the same value, and the counter rises on every
    /// favorite added, changed or removed. `Browse` of `FV:2` reads the list.
    pub favorites_update_id: Option<String>,

    /// The household's Sonos playlists version (`SavedQueuesUpdateID`), in
    /// the same `<UUID>,<counter>` form. `Browse` of `SQ:` reads the list.
    pub saved_queues_update_id: Option<String>,
}

/// Poll a speaker for its ContentDirectory state.
///
/// One request, `GetSystemUpdateID`. No action returns the other variables,
/// so they poll as `None`.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<ContentDirectoryState> {
    let system = client.execute_enhanced(ip, super::get_system_update_id().build()?)?;

    Ok(ContentDirectoryState {
        system_update_id: Some(system.id),
        ..ContentDirectoryState::default()
    })
}
