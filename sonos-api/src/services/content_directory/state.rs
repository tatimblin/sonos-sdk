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

impl ContentDirectoryState {
    /// The version `container_update_ids` gives `container` (`FV:2`, `Q:0`),
    /// or `None` when it does not name it.
    ///
    /// ```
    /// use sonos_api::services::content_directory::state::ContentDirectoryState;
    ///
    /// let mut state = ContentDirectoryState::default();
    /// state.container_update_ids = Some("Q:0,48,FV:2,5".to_string());
    /// assert_eq!(state.container_update_id("FV:2"), Some(5));
    /// assert_eq!(state.container_update_id("SQ:"), None);
    /// ```
    pub fn container_update_id(&self, container: &str) -> Option<u32> {
        let ids: Vec<&str> = self.container_update_ids.as_deref()?.split(',').collect();
        let (pairs, _) = ids.as_chunks::<2>();
        let [_, version] = pairs.iter().find(|[id, _]| id.trim() == container)?;
        version.trim().parse().ok()
    }
}

/// The containers a poll reports versions for: Sonos favorites and Sonos
/// playlists.
const POLLED: [&str; 2] = ["FV:2", "SQ:"];

/// Poll a speaker for its ContentDirectory state.
///
/// Three requests: `GetSystemUpdateID`, and a one-object `Browse` of `FV:2`
/// and of `SQ:`, whose `UpdateID`s the poll reports as `container_update_ids`
/// `FV:2,<n>,SQ:,<m>`, the form a NOTIFY uses. Each number is this speaker's
/// version of that container, not the household's `FavoritesUpdateID` or
/// `SavedQueuesUpdateID` counter (speakers in one household answered 3 and 4
/// for `FV:2` with `FavoritesUpdateID` at 4, and 2 and 3 for `SQ:`), but it
/// moves when the list changes, so a watched favorites or playlists list
/// keeps refreshing under polling. No action returns `FavoritesUpdateID` or
/// `SavedQueuesUpdateID`, so they poll as `None`.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<ContentDirectoryState> {
    let system = client.execute_enhanced(ip, super::get_system_update_id().build()?)?;
    let mut versions = Vec::with_capacity(POLLED.len());
    for container in POLLED {
        // One object, not zero: Sonos answers RequestedCount 0 with every object.
        let browse = super::browse(
            container.to_string(),
            super::BrowseFlag::DirectChildren,
            "*".to_string(),
            0,
            1,
            String::new(),
        )
        .build()?;
        let update_id = client.execute_enhanced(ip, browse)?.update_id;
        versions.push(format!("{container},{update_id}"));
    }

    Ok(ContentDirectoryState {
        system_update_id: Some(system.id),
        container_update_ids: Some(versions.join(",")),
        ..ContentDirectoryState::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_ids(ids: &str) -> ContentDirectoryState {
        ContentDirectoryState {
            container_update_ids: Some(ids.to_string()),
            ..ContentDirectoryState::default()
        }
    }

    #[test]
    fn container_update_id_finds_the_named_container() {
        assert_eq!(with_ids("Q:0,1,Q:1,7").container_update_id("Q:1"), Some(7));
        assert_eq!(with_ids("R:,25").container_update_id("R:"), Some(25));
        assert_eq!(with_ids("Q:0,1").container_update_id("FV:2"), None);
        assert_eq!(with_ids("1,FV:2").container_update_id("FV:2"), None);
        assert_eq!(
            ContentDirectoryState::default().container_update_id("FV:2"),
            None
        );
    }
}
