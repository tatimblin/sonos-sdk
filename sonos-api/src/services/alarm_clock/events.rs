//! AlarmClock service event types and parsing
//!
//! Each `<e:property>` holds one variable as plain text; there is no
//! `LastChange`.

use serde::{Deserialize, Serialize};

use super::state::AlarmClockState;
use crate::{ApiError, Result};

/// AlarmClock event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct AlarmClockEvent {
    #[serde(rename = "property", default)]
    properties: Vec<AlarmClockProperty>,
}

/// One `<e:property>`. Variables not listed here are skipped.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AlarmClockProperty {
    #[serde(rename = "AlarmListVersion", default)]
    alarm_list_version: Option<String>,
}

impl AlarmClockEvent {
    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        tracing::trace!(%xml, "AlarmClock NOTIFY");
        quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse AlarmClock XML: {e}")))
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> AlarmClockState {
        AlarmClockState {
            alarm_list_version: self
                .properties
                .iter()
                .find_map(|p| p.alarm_list_version.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version_from_a_first_notify() {
        // A Playbar's first NOTIFY, 2026-12-09.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><TimeZone>0000000000000000000000000000</TimeZone></e:property><e:property><TimeServer>0.sonostime.pool.ntp.org,1.sonostime.pool.ntp.org,2.sonostime.pool.ntp.org,3.sonostime.pool.ntp.org</TimeServer></e:property><e:property><TimeGeneration>20000001</TimeGeneration></e:property><e:property><AlarmListVersion>RINCON_000E583FEE3401400:0</AlarmListVersion></e:property><e:property><TimeFormat>INV</TimeFormat></e:property><e:property><DateFormat>INV</DateFormat></e:property><e:property><DailyIndexRefreshTime></DailyIndexRefreshTime></e:property></e:propertyset>"#;

        let state = AlarmClockEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(
            state.alarm_list_version.as_deref(),
            Some("RINCON_000E583FEE3401400:0")
        );
    }

    #[test]
    fn reads_the_version_from_an_edit_notify() {
        // After an alarm is created, the NOTIFY carries only the new version.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><AlarmListVersion>RINCON_5CAAFDAE58BD01400:1</AlarmListVersion></e:property></e:propertyset>"#;

        let state = AlarmClockEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(
            state.alarm_list_version.as_deref(),
            Some("RINCON_5CAAFDAE58BD01400:1")
        );
    }

    #[test]
    fn a_notify_without_the_version_reads_none() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><TimeGeneration>20000002</TimeGeneration></e:property></e:propertyset>"#;

        let state = AlarmClockEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.alarm_list_version, None);
    }
}
