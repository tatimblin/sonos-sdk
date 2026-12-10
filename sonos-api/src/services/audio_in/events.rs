//! AudioIn service event types and parsing
//!
//! Each `<e:property>` holds one variable as plain text; there is no
//! `LastChange`. `LineInConnected` also carries an `Instance="0"` attribute,
//! which serde skips.

use serde::{Deserialize, Serialize};

use super::state::AudioInState;
use crate::{ApiError, Result};

/// AudioIn event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct AudioInEvent {
    #[serde(rename = "property", default)]
    properties: Vec<AudioInProperty>,
}

/// One `<e:property>`. Variables not listed here are skipped.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AudioInProperty {
    #[serde(rename = "LineInConnected", default)]
    line_in_connected: Option<String>,

    #[serde(rename = "LeftLineInLevel", default)]
    left_line_in_level: Option<String>,

    #[serde(rename = "RightLineInLevel", default)]
    right_line_in_level: Option<String>,
}

impl AudioInEvent {
    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        tracing::trace!(%xml, "AudioIn NOTIFY");
        quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse AudioIn XML: {e}")))
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> AudioInState {
        let text = |get: fn(&AudioInProperty) -> &Option<String>| {
            self.properties
                .iter()
                .find_map(|p| get(p).as_ref().map(|t| t.trim().to_string()))
        };
        let level = |get| text(get).and_then(|s| s.parse().ok());
        AudioInState {
            line_in_connected: text(|p| &p.line_in_connected)
                .map(|s| s == "1" || s.eq_ignore_ascii_case("true")),
            left_line_in_level: level(|p| &p.left_line_in_level),
            right_line_in_level: level(|p| &p.right_line_in_level),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_connect_amps_first_notify() {
        // Kitchen Connect:Amp, 2026-12-09: no cable, both levels 1.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><AudioInputName>Audio Component</AudioInputName></e:property><e:property><Icon>AudioComponent</Icon></e:property><e:property><LineInConnected Instance="0">0</LineInConnected></e:property><e:property><LeftLineInLevel>1</LeftLineInLevel></e:property><e:property><RightLineInLevel>1</RightLineInLevel></e:property></e:propertyset>"#;

        let state = AudioInEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.line_in_connected, Some(false));
        assert_eq!(state.left_line_in_level, Some(1));
        assert_eq!(state.right_line_in_level, Some(1));
    }

    #[test]
    fn reads_a_connected_cable() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LineInConnected Instance="0">1</LineInConnected></e:property></e:propertyset>"#;

        let state = AudioInEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.line_in_connected, Some(true));
        assert_eq!(state.left_line_in_level, None);
    }

    #[test]
    fn reads_a_level_change_alone() {
        // A SetLineInLevel sends both levels and nothing else (audit, Kitchen).
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><LeftLineInLevel>2</LeftLineInLevel></e:property><e:property><RightLineInLevel>3</RightLineInLevel></e:property></e:propertyset>"#;

        let state = AudioInEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.line_in_connected, None);
        assert_eq!(state.left_line_in_level, Some(2));
        assert_eq!(state.right_line_in_level, Some(3));
    }
}
