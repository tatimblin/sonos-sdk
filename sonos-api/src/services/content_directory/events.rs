//! ContentDirectory service event types and parsing
//!
//! Each `<e:property>` holds one variable as plain text; there is no
//! `LastChange`.

use serde::{Deserialize, Serialize};

use super::state::ContentDirectoryState;
use crate::{ApiError, Result};

/// ContentDirectory event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct ContentDirectoryEvent {
    #[serde(rename = "property", default)]
    properties: Vec<ContentDirectoryProperty>,
}

/// One `<e:property>`. Variables not listed here are skipped.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ContentDirectoryProperty {
    #[serde(rename = "SystemUpdateID", default)]
    system_update_id: Option<String>,

    #[serde(rename = "ContainerUpdateIDs", default)]
    container_update_ids: Option<String>,

    #[serde(rename = "FavoritesUpdateID", default)]
    favorites_update_id: Option<String>,

    #[serde(rename = "SavedQueuesUpdateID", default)]
    saved_queues_update_id: Option<String>,
}

impl ContentDirectoryEvent {
    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        tracing::trace!(%xml, "ContentDirectory NOTIFY");
        quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse ContentDirectory XML: {e}")))
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> ContentDirectoryState {
        let text = |get: fn(&ContentDirectoryProperty) -> &Option<String>| {
            self.properties.iter().find_map(|p| get(p).clone())
        };
        ContentDirectoryState {
            system_update_id: text(|p| &p.system_update_id).and_then(|s| s.trim().parse().ok()),
            container_update_ids: text(|p| &p.container_update_ids),
            favorites_update_id: text(|p| &p.favorites_update_id),
            saved_queues_update_id: text(|p| &p.saved_queues_update_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_playbars_first_notify() {
        // Basement Playbar's first NOTIFY, captured in the event-parity audit.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><SystemUpdateID>37</SystemUpdateID></e:property><e:property><ContainerUpdateIDs>R:,25</ContainerUpdateIDs></e:property><e:property><ShareIndexInProgress>0</ShareIndexInProgress></e:property><e:property><ShareIndexLastError></ShareIndexLastError></e:property><e:property><FavoritesUpdateID>RINCON_000E583FEE3401400,4</FavoritesUpdateID></e:property><e:property><RadioFavoritesUpdateID>RINCON_000E583FEE3401400,4</RadioFavoritesUpdateID></e:property><e:property><RadioLocationUpdateID>RINCON_804AF2AA2FA201400,385</RadioLocationUpdateID></e:property><e:property><SavedQueuesUpdateID>RINCON_5CAAFDAE58BD01400,3</SavedQueuesUpdateID></e:property><e:property><ShareListUpdateID>RINCON_FFFFFFFFFFFF99999,0</ShareListUpdateID></e:property></e:propertyset>"#;

        let state = ContentDirectoryEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.system_update_id, Some(37));
        assert_eq!(state.container_update_ids.as_deref(), Some("R:,25"));
        assert_eq!(
            state.favorites_update_id.as_deref(),
            Some("RINCON_000E583FEE3401400,4")
        );
        assert_eq!(
            state.saved_queues_update_id.as_deref(),
            Some("RINCON_5CAAFDAE58BD01400,3")
        );
    }

    #[test]
    fn reads_a_favorites_edit() {
        // A favorite added on Basement, as the Roam heard it (audit).
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><SystemUpdateID>24</SystemUpdateID></e:property><e:property><ContainerUpdateIDs>R:0,2,FV:2,2</ContainerUpdateIDs></e:property><e:property><FavoritesUpdateID>RINCON_5CAAFDAE58BD01400,5</FavoritesUpdateID></e:property></e:propertyset>"#;

        let state = ContentDirectoryEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.container_update_ids.as_deref(), Some("R:0,2,FV:2,2"));
        assert_eq!(
            state.favorites_update_id.as_deref(),
            Some("RINCON_5CAAFDAE58BD01400,5")
        );
        assert_eq!(state.saved_queues_update_id, None);
    }
}
