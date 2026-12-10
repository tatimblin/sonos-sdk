//! Queue service event types and parsing
//!
//! One `LastChange` property whose `<Event>` holds a `<QueueID val="n">`
//! block per queue, each with `UpdateID`, `Curated` and `QueueOwnerID`.

use serde::{Deserialize, Serialize};

use super::state::QueueState;
use crate::events::xml_utils;
use crate::{ApiError, Result};

/// Queue event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct QueueEvent {
    #[serde(rename = "property")]
    property: QueueProperty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QueueProperty {
    #[serde(
        rename = "LastChange",
        deserialize_with = "xml_utils::deserialize_nested"
    )]
    last_change: QueueEventData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "Event")]
struct QueueEventData {
    #[serde(rename = "QueueID", default)]
    queues: Vec<QueueInstance>,
}

/// One `<QueueID val="n">` block. `Curated` and `QueueOwnerID` are skipped.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct QueueInstance {
    #[serde(rename = "@val", default)]
    id: String,

    #[serde(rename = "UpdateID", default)]
    update_id: Option<xml_utils::ValueAttribute>,
}

/// The queue the transport plays, `Q:0`.
const PLAYBACK_QUEUE: &str = "0";

impl QueueEvent {
    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        tracing::trace!(%xml, "Queue NOTIFY");
        quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse Queue XML: {e}")))
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> QueueState {
        let update_id = self
            .property
            .last_change
            .queues
            .iter()
            .find(|queue| queue.id.trim() == PLAYBACK_QUEUE)
            .and_then(|queue| queue.update_id.as_ref())
            .and_then(|id| id.val.trim().parse().ok());
        QueueState { update_id }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_playback_queues_version_from_the_first_notify() {
        // Basement Playbar's first NOTIFY, captured in the event-parity audit.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event xmlns=&quot;urn:schemas-sonos-com:metadata-1-0/Queue/&quot;&gt;&lt;QueueID val=&quot;0&quot;&gt;&lt;UpdateID val=&quot;46&quot;/&gt;&lt;Curated val=&quot;0&quot;/&gt;&lt;QueueOwnerID val=&quot;&quot;/&gt;&lt;/QueueID&gt;&lt;QueueID val=&quot;1&quot;&gt;&lt;UpdateID val=&quot;51&quot;/&gt;&lt;Curated val=&quot;0&quot;/&gt;&lt;QueueOwnerID val=&quot;&quot;/&gt;&lt;/QueueID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;

        let state = QueueEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.update_id, Some(46));
    }

    #[test]
    fn a_change_to_the_other_queue_leaves_the_version_unknown() {
        // Later NOTIFYs carry only the block that changed (audit: Q:1 moved
        // on its own on Basement).
        let edit = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event xmlns=&quot;urn:schemas-sonos-com:metadata-1-0/Queue/&quot;&gt;&lt;QueueID val=&quot;0&quot;&gt;&lt;UpdateID val=&quot;2&quot;/&gt;&lt;/QueueID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;
        let other = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LastChange>&lt;Event xmlns=&quot;urn:schemas-sonos-com:metadata-1-0/Queue/&quot;&gt;&lt;QueueID val=&quot;1&quot;&gt;&lt;UpdateID val=&quot;53&quot;/&gt;&lt;/QueueID&gt;&lt;/Event&gt;</LastChange></e:property></e:propertyset>"#;

        let state = |xml| QueueEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state(edit).update_id, Some(2), "an add on the Roam");
        assert_eq!(state(other).update_id, None);
    }
}
