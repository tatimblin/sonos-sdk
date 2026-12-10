//! DeviceProperties service event types and parsing
//!
//! Each `<e:property>` holds one variable as plain text; there is no
//! `LastChange`.

use serde::{Deserialize, Serialize};

use super::state::DevicePropertiesState;
use crate::{ApiError, Result};

/// DeviceProperties event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct DevicePropertiesEvent {
    #[serde(rename = "property", default)]
    properties: Vec<DevicePropertiesProperty>,
}

/// One `<e:property>`: exactly one of these is set. Variables not listed here
/// are skipped.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DevicePropertiesProperty {
    #[serde(rename = "ZoneName", default)]
    zone_name: Option<String>,

    #[serde(rename = "Icon", default)]
    icon: Option<String>,

    #[serde(rename = "Configuration", default)]
    configuration: Option<String>,

    #[serde(rename = "Invisible", default)]
    invisible: Option<String>,

    #[serde(rename = "IsZoneBridge", default)]
    is_zone_bridge: Option<String>,

    #[serde(rename = "MoreInfo", default)]
    more_info: Option<String>,

    #[serde(rename = "ChannelMapSet", default)]
    channel_map_set: Option<String>,

    #[serde(rename = "HTSatChanMapSet", default)]
    ht_sat_chan_map_set: Option<String>,

    #[serde(rename = "MicEnabled", default)]
    mic_enabled: Option<String>,

    #[serde(rename = "SettingsReplicationState", default)]
    settings_replication_state: Option<String>,
}

impl DevicePropertiesEvent {
    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        // The raw body, as RenderingControlEvent::from_xml logs it.
        tracing::trace!(%xml, "DeviceProperties NOTIFY");
        quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse DeviceProperties XML: {e}")))
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> DevicePropertiesState {
        let text = |get: fn(&DevicePropertiesProperty) -> &Option<String>| {
            self.properties.iter().find_map(|p| get(p).clone())
        };
        let flag = |get| text(get).map(|s| s == "1" || s.eq_ignore_ascii_case("true"));
        DevicePropertiesState {
            zone_name: text(|p| &p.zone_name),
            icon: text(|p| &p.icon),
            configuration: text(|p| &p.configuration),
            invisible: flag(|p| &p.invisible),
            is_zone_bridge: flag(|p| &p.is_zone_bridge),
            more_info: text(|p| &p.more_info),
            channel_map_set: text(|p| &p.channel_map_set),
            ht_sat_chan_map_set: text(|p| &p.ht_sat_chan_map_set),
            mic_enabled: flag(|p| &p.mic_enabled),
            settings_replication_state: text(|p| &p.settings_replication_state),
            // Not evented: a NOTIFY never carries them.
            led_state: None,
            button_lock_state: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Roam 2's first NOTIFY (2026-12-09), with the household's
    /// SettingsReplicationState shortened and its RINCON ids replaced.
    const ROAM: &str = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><ZoneName>Office / Roam</ZoneName></e:property><e:property><Icon></Icon></e:property><e:property><Configuration>1</Configuration></e:property><e:property><Invisible>0</Invisible></e:property><e:property><WirelessMode>1</WirelessMode></e:property><e:property><WirelessLeafOnly>0</WirelessLeafOnly></e:property><e:property><ChannelFreq>5200</ChannelFreq></e:property><e:property><BehindWifiExtender>0</BehindWifiExtender></e:property><e:property><WifiEnabled>1</WifiEnabled></e:property><e:property><EthLink>0</EthLink></e:property><e:property><SettingsReplicationState>RINCON_000000000001400,4,RINCON_FFFFFFFFFFFF99999,0</SettingsReplicationState></e:property><e:property><SecureRegState>3</SecureRegState></e:property><e:property><IsIdle>1</IsIdle></e:property><e:property><MoreInfo>RawBattPct:90,BattPct:100,BattChg:CHARGING,BattTmp:36</MoreInfo></e:property><e:property><ChannelMapSet></ChannelMapSet></e:property><e:property><ActiveZoneID></ActiveZoneID></e:property><e:property><Orientation>3</Orientation></e:property><e:property><LastChangedPlayState>PAUSED_PLAYBACK,UNPLAYABLE,,</LastChangedPlayState></e:property><e:property><AvailableRoomCalibration></AvailableRoomCalibration></e:property><e:property><RoomCalibrationState>4</RoomCalibrationState></e:property><e:property><ConfigMode></ConfigMode></e:property><e:property><VoiceConfigState>0</VoiceConfigState></e:property><e:property><MicEnabled>0</MicEnabled></e:property><e:property><AirPlayEnabled>1</AirPlayEnabled></e:property><e:property><SupportsAudioIn>0</SupportsAudioIn></e:property><e:property><SupportsAudioClip>1</SupportsAudioClip></e:property></e:propertyset>"#;

    #[test]
    fn reads_a_full_notify() {
        let state = DevicePropertiesEvent::from_xml(ROAM).unwrap().into_state();

        let expected = DevicePropertiesState {
            zone_name: Some("Office / Roam".into()),
            icon: Some("".into()),
            configuration: Some("1".into()),
            invisible: Some(false),
            more_info: Some("RawBattPct:90,BattPct:100,BattChg:CHARGING,BattTmp:36".into()),
            channel_map_set: Some("".into()),
            mic_enabled: Some(false),
            settings_replication_state: Some(
                "RINCON_000000000001400,4,RINCON_FFFFFFFFFFFF99999,0".into(),
            ),
            ..Default::default()
        };
        assert_eq!(state, expected);
    }

    #[test]
    fn reads_flags_and_home_theater_variables() {
        // A bonded satellite's: hidden, with the home-theater channel map.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><Invisible>1</Invisible></e:property><e:property><IsZoneBridge>1</IsZoneBridge></e:property><e:property><HTSatChanMapSet>RINCON_A01400:LF,RF;RINCON_B01400:LR</HTSatChanMapSet></e:property><e:property><MicEnabled>1</MicEnabled></e:property></e:propertyset>"#;

        let state = DevicePropertiesEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(state.invisible, Some(true));
        assert_eq!(state.is_zone_bridge, Some(true));
        assert_eq!(state.mic_enabled, Some(true));
        assert_eq!(
            state.ht_sat_chan_map_set.as_deref(),
            Some("RINCON_A01400:LF,RF;RINCON_B01400:LR")
        );
        assert_eq!(state.zone_name, None);
    }
}
