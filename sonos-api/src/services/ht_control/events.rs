//! HTControl service event types and parsing
//!
//! Each `<e:property>` holds one variable as plain text; there is no
//! `LastChange`.

use serde::{Deserialize, Serialize};

use super::state::HTControlState;
use crate::{ApiError, Result};

/// HTControl event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct HTControlEvent {
    #[serde(rename = "property", default)]
    properties: Vec<HTControlProperty>,
}

/// One `<e:property>`. Variables not listed here are skipped.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HTControlProperty {
    #[serde(rename = "TOSLinkConnected", default)]
    toslink_connected: Option<String>,

    #[serde(rename = "IRRepeaterState", default)]
    ir_repeater_state: Option<String>,
}

impl HTControlEvent {
    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        tracing::trace!(%xml, "HTControl NOTIFY");
        quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse HTControl XML: {e}")))
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> HTControlState {
        let text = |get: fn(&HTControlProperty) -> &Option<String>| {
            self.properties.iter().find_map(|p| get(p).clone())
        };
        HTControlState {
            toslink_connected: text(|p| &p.toslink_connected)
                .map(|s| s == "1" || s.eq_ignore_ascii_case("true")),
            ir_repeater_state: text(|p| &p.ir_repeater_state),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_playbars_first_notify() {
        // Basement Playbar, 2026-12-09: no optical cable, IR repeater on.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><TOSLinkConnected>0</TOSLinkConnected></e:property><e:property><IRRepeaterState>On</IRRepeaterState></e:property></e:propertyset>"#;

        let state = HTControlEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.toslink_connected, Some(false));
        assert_eq!(state.ir_repeater_state.as_deref(), Some("On"));
    }

    #[test]
    fn reads_a_connected_optical_cable() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><TOSLinkConnected>1</TOSLinkConnected></e:property></e:propertyset>"#;

        let state = HTControlEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.toslink_connected, Some(true));
        assert_eq!(state.ir_repeater_state, None);
    }
}
