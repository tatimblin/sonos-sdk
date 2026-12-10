//! ZoneGroupTopology service event types and parsing
//!
//! Provides direct serde-based XML parsing with no business logic,
//! replicating exactly what Sonos produces for sonos-events consumption.

use serde::{Deserialize, Serialize};

use crate::events::xml_utils;
use crate::{ApiError, Result};

/// Minimal ZoneGroupTopology event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct ZoneGroupTopologyEvent {
    /// Multiple property elements can exist in a single event
    #[serde(rename = "property", default)]
    properties: Vec<ZoneGroupTopologyProperty>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ZoneGroupTopologyProperty {
    #[serde(
        rename = "ZoneGroupState",
        default,
        deserialize_with = "xml_utils::deserialize_zone_group_state"
    )]
    zone_group_state: Option<ZoneGroupState>,

    /// The raw `UpdateItem` XML, unescaped; `Some("")` when the element is
    /// present but empty (no update), `None` when this property is another
    /// variable.
    #[serde(rename = "AvailableSoftwareUpdate", default)]
    available_software_update: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ZoneGroupState {
    #[serde(rename = "ZoneGroups")]
    zone_groups: ZoneGroups,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ZoneGroups {
    #[serde(rename = "ZoneGroup", default)]
    zone_groups: Vec<ZoneGroup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ZoneGroup {
    #[serde(rename = "@Coordinator")]
    coordinator: String,

    #[serde(rename = "@ID")]
    id: String,

    #[serde(rename = "ZoneGroupMember", default)]
    members: Vec<ZoneGroupMember>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ZoneGroupMember {
    #[serde(rename = "@UUID")]
    uuid: String,

    #[serde(rename = "@Location")]
    location: String,

    #[serde(rename = "@ZoneName")]
    zone_name: String,

    #[serde(rename = "@SoftwareVersion", default)]
    software_version: Option<String>,

    #[serde(rename = "@WirelessMode", default)]
    wireless_mode: Option<String>,

    #[serde(rename = "@WifiEnabled", default)]
    wifi_enabled: Option<String>,

    #[serde(rename = "@EthLink", default)]
    eth_link: Option<String>,

    #[serde(rename = "@ChannelFreq", default)]
    channel_freq: Option<String>,

    #[serde(rename = "@BehindWifiExtender", default)]
    behind_wifi_extender: Option<String>,

    #[serde(rename = "@HTSatChanMapSet", default)]
    ht_sat_chan_map_set: Option<String>,

    #[serde(rename = "@ChannelMapSet", default)]
    channel_map_set: Option<String>,

    #[serde(rename = "@Icon", default)]
    icon: Option<String>,

    #[serde(rename = "@Invisible", default)]
    invisible: Option<String>,

    #[serde(rename = "@IsZoneBridge", default)]
    is_zone_bridge: Option<String>,

    #[serde(rename = "@BootSeq", default)]
    boot_seq: Option<String>,

    #[serde(rename = "@TVConfigurationError", default)]
    tv_configuration_error: Option<String>,

    #[serde(rename = "@HdmiCecAvailable", default)]
    hdmi_cec_available: Option<String>,

    #[serde(rename = "@HasConfiguredSSID", default)]
    has_configured_ssid: Option<String>,

    #[serde(rename = "@MicEnabled", default)]
    mic_enabled: Option<String>,

    #[serde(rename = "@AirPlayEnabled", default)]
    airplay_enabled: Option<String>,

    #[serde(rename = "@IdleState", default)]
    idle_state: Option<String>,

    #[serde(rename = "@MoreInfo", default)]
    more_info: Option<String>,

    /// Nested satellite speakers (for home theater setups with sub/surrounds)
    #[serde(rename = "Satellite", default)]
    satellites: Vec<Satellite>,
}

/// A satellite speaker in a home theater setup (subwoofer, surround speakers)
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Satellite {
    #[serde(rename = "@UUID")]
    uuid: String,

    #[serde(rename = "@Location", default)]
    location: Option<String>,

    #[serde(rename = "@ZoneName", default)]
    zone_name: Option<String>,

    #[serde(rename = "@HTSatChanMapSet", default)]
    ht_sat_chan_map_set: Option<String>,

    #[serde(rename = "@Invisible", default)]
    invisible: Option<String>,
}

/// Information about a single zone group (public interface for sonos-events)
///
/// `#[non_exhaustive]`, so a new topology attribute is not a breaking change.
/// Outside this crate, build one with [`ZoneGroupInfo::new`]; a struct literal
/// does not compile:
///
/// ```compile_fail
/// use sonos_api::services::zone_group_topology::ZoneGroupInfo;
///
/// let group = ZoneGroupInfo {
///     coordinator: "RINCON_1".to_string(),
///     id: "RINCON_1:1".to_string(),
///     members: vec![],
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ZoneGroupInfo {
    pub coordinator: String,
    pub id: String,
    pub members: Vec<ZoneGroupMemberInfo>,
}

impl ZoneGroupInfo {
    pub fn new(
        coordinator: impl Into<String>,
        id: impl Into<String>,
        members: Vec<ZoneGroupMemberInfo>,
    ) -> Self {
        Self {
            coordinator: coordinator.into(),
            id: id.into(),
            members,
        }
    }
}

/// Information about a speaker in a zone group (public interface for sonos-events)
///
/// `#[non_exhaustive]`, so a new topology attribute is not a breaking change.
/// Outside this crate, build one with [`ZoneGroupMemberInfo::new`] and set the
/// other fields on the result:
///
/// ```
/// use sonos_api::services::zone_group_topology::ZoneGroupMemberInfo;
///
/// let mut member = ZoneGroupMemberInfo::new(
///     "RINCON_1",
///     "http://192.168.1.20:1400/xml/device_description.xml",
///     "Kitchen",
/// );
/// member.boot_seq = 42;
/// ```
///
/// A struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::zone_group_topology::{NetworkInfo, ZoneGroupMemberInfo};
///
/// let member = ZoneGroupMemberInfo {
///     uuid: "RINCON_1".to_string(),
///     location: String::new(),
///     zone_name: "Kitchen".to_string(),
///     software_version: String::new(),
///     boot_seq: 0,
///     network_info: NetworkInfo::default(),
///     satellites: vec![],
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct ZoneGroupMemberInfo {
    pub uuid: String,
    pub location: String,
    pub zone_name: String,
    pub software_version: String,
    pub boot_seq: u32,
    pub network_info: NetworkInfo,
    pub satellites: Vec<SatelliteInfo>,
    /// The member's raw `MoreInfo` attribute: comma-separated `key:value`
    /// pairs whose keys depend on the model. A battery speaker (Roam, Move)
    /// sends `RawBattPct:89,BattPct:99,BattChg:CHARGING,BattTmp:35`; a
    /// Connect:Amp sends `TargetRoomName:<room>`; most speakers send nothing.
    /// Empty when the attribute is absent.
    pub more_info: String,
    /// The member's raw `HTSatChanMapSet` attribute: the home theater it is
    /// the main speaker of, as `;`-separated `UUID:CHANNELS` entries
    /// (`RINCON_A:LF,RF;RINCON_B:LR;RINCON_C:RR`). Empty when the attribute
    /// is absent.
    pub ht_sat_chan_map_set: String,
    /// The member's raw `ChannelMapSet` attribute: the stereo pair or sub it
    /// is bonded with, in the same format (`RINCON_A:LF,LF;RINCON_B:RF,RF`).
    /// Empty when the attribute is absent.
    pub channel_map_set: String,
    /// The member's raw `Invisible` attribute: `"1"` for a speaker that is
    /// not a room of its own, such as the second speaker of a stereo pair.
    /// Empty when the attribute is absent.
    pub invisible: String,
}

impl ZoneGroupMemberInfo {
    /// A member with an empty software version, a `boot_seq` of 0,
    /// [`NetworkInfo::default`], no satellites and empty `more_info`,
    /// channel maps and `invisible`.
    pub fn new(
        uuid: impl Into<String>,
        location: impl Into<String>,
        zone_name: impl Into<String>,
    ) -> Self {
        Self {
            uuid: uuid.into(),
            location: location.into(),
            zone_name: zone_name.into(),
            software_version: String::new(),
            boot_seq: 0,
            network_info: NetworkInfo::default(),
            satellites: Vec::new(),
            more_info: String::new(),
            ht_sat_chan_map_set: String::new(),
            channel_map_set: String::new(),
            invisible: String::new(),
        }
    }
}

/// Network configuration information for a speaker
///
/// `#[non_exhaustive]`, so a new network attribute is not a breaking change.
/// Outside this crate, start from [`NetworkInfo::default`] and set fields on
/// it; a struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::zone_group_topology::NetworkInfo;
///
/// let info = NetworkInfo {
///     eth_link: "1".to_string(),
///     ..NetworkInfo::default()
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct NetworkInfo {
    pub wireless_mode: String,
    pub wifi_enabled: String,
    pub eth_link: String,
    pub channel_freq: String,
    pub behind_wifi_extender: String,
}

impl Default for NetworkInfo {
    fn default() -> Self {
        Self {
            wireless_mode: "0".to_string(),
            wifi_enabled: "0".to_string(),
            eth_link: "0".to_string(),
            channel_freq: "0".to_string(),
            behind_wifi_extender: "0".to_string(),
        }
    }
}

/// Information about a satellite speaker
///
/// `#[non_exhaustive]`, so a new topology attribute is not a breaking change.
/// Outside this crate, build one with [`SatelliteInfo::new`] and set the other
/// fields on the result; a struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::zone_group_topology::SatelliteInfo;
///
/// let satellite = SatelliteInfo {
///     uuid: "RINCON_2".to_string(),
///     location: String::new(),
///     zone_name: "Den".to_string(),
///     ht_sat_chan_map_set: String::new(),
///     invisible: "1".to_string(),
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct SatelliteInfo {
    pub uuid: String,
    pub location: String,
    pub zone_name: String,
    pub ht_sat_chan_map_set: String,
    pub invisible: String,
}

impl SatelliteInfo {
    /// A satellite with an empty `ht_sat_chan_map_set` and `invisible`: what
    /// the parser produces when the topology omits those attributes.
    pub fn new(
        uuid: impl Into<String>,
        location: impl Into<String>,
        zone_name: impl Into<String>,
    ) -> Self {
        Self {
            uuid: uuid.into(),
            location: location.into(),
            zone_name: zone_name.into(),
            ht_sat_chan_map_set: String::new(),
            invisible: String::new(),
        }
    }
}

/// Parse raw ZoneGroupState XML into ZoneGroupInfo structs.
///
/// Shared by UPnP event processing and polling for parity.
/// The XML should be the inner `<ZoneGroupState>` content, e.g. from `GetZoneGroupState` response.
pub fn parse_zone_group_state_xml(raw_xml: &str) -> Result<Vec<ZoneGroupInfo>> {
    let state: ZoneGroupState = quick_xml::de::from_str(raw_xml)
        .map_err(|e| ApiError::ParseError(format!("ZoneGroupState parse error: {e}")))?;
    Ok(convert_zone_groups(&state))
}

/// Convert parsed private ZoneGroupState to public ZoneGroupInfo types.
fn convert_zone_groups(zone_group_state: &ZoneGroupState) -> Vec<ZoneGroupInfo> {
    zone_group_state
        .zone_groups
        .zone_groups
        .iter()
        .map(|group| ZoneGroupInfo {
            coordinator: group.coordinator.clone(),
            id: group.id.clone(),
            members: group
                .members
                .iter()
                .map(|member| ZoneGroupMemberInfo {
                    uuid: member.uuid.clone(),
                    location: member.location.clone(),
                    zone_name: member.zone_name.clone(),
                    software_version: member.software_version.clone().unwrap_or_default(),
                    boot_seq: member
                        .boot_seq
                        .as_deref()
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(0),
                    network_info: NetworkInfo {
                        wireless_mode: member.wireless_mode.clone().unwrap_or_default(),
                        wifi_enabled: member.wifi_enabled.clone().unwrap_or_default(),
                        eth_link: member.eth_link.clone().unwrap_or_default(),
                        channel_freq: member.channel_freq.clone().unwrap_or_default(),
                        behind_wifi_extender: member
                            .behind_wifi_extender
                            .clone()
                            .unwrap_or_default(),
                    },
                    satellites: member
                        .satellites
                        .iter()
                        .map(|sat| SatelliteInfo {
                            uuid: sat.uuid.clone(),
                            location: sat.location.clone().unwrap_or_default(),
                            zone_name: sat.zone_name.clone().unwrap_or_default(),
                            ht_sat_chan_map_set: sat
                                .ht_sat_chan_map_set
                                .clone()
                                .unwrap_or_default(),
                            invisible: sat.invisible.clone().unwrap_or_default(),
                        })
                        .collect(),
                    more_info: member.more_info.clone().unwrap_or_default(),
                    ht_sat_chan_map_set: member.ht_sat_chan_map_set.clone().unwrap_or_default(),
                    channel_map_set: member.channel_map_set.clone().unwrap_or_default(),
                    invisible: member.invisible.clone().unwrap_or_default(),
                })
                .collect(),
        })
        .collect()
}

impl ZoneGroupTopologyEvent {
    /// Get zone groups from the topology event
    pub fn zone_groups(&self) -> Vec<ZoneGroupInfo> {
        let zone_group_state = self
            .properties
            .iter()
            .find_map(|p| p.zone_group_state.as_ref());

        if let Some(state) = zone_group_state {
            convert_zone_groups(state)
        } else {
            Vec::new()
        }
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> super::state::ZoneGroupTopologyState {
        super::state::ZoneGroupTopologyState {
            zone_groups: self.zone_groups(),
            available_software_update: self
                .properties
                .iter()
                .find_map(|p| p.available_software_update.clone()),
        }
    }

    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        // The raw body, as RenderingControlEvent::from_xml logs it.
        tracing::trace!(%xml, "ZoneGroupTopology NOTIFY");
        quick_xml::de::from_str(xml).map_err(|e| {
            ApiError::ParseError(format!("Failed to parse ZoneGroupTopology XML: {e}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_zone_group_topology_event_creation() {
        let member = ZoneGroupMemberInfo {
            uuid: "RINCON_123456789".to_string(),
            location: "http://192.168.1.100:1400/xml/device_description.xml".to_string(),
            zone_name: "Living Room".to_string(),
            software_version: "56.0-76060".to_string(),
            boot_seq: 0,
            network_info: NetworkInfo {
                wireless_mode: "0".to_string(),
                wifi_enabled: "1".to_string(),
                eth_link: "1".to_string(),
                channel_freq: "2412".to_string(),
                behind_wifi_extender: "0".to_string(),
            },
            satellites: Vec::new(),
            more_info: String::new(),
            ht_sat_chan_map_set: String::new(),
            channel_map_set: String::new(),
            invisible: String::new(),
        };

        let zone_group = ZoneGroupInfo {
            coordinator: "RINCON_123456789".to_string(),
            id: "RINCON_123456789:0".to_string(),
            members: vec![member],
        };

        let event_data = ZoneGroupState {
            zone_groups: ZoneGroups {
                zone_groups: vec![ZoneGroup {
                    coordinator: zone_group.coordinator.clone(),
                    id: zone_group.id.clone(),
                    members: Vec::new(),
                }],
            },
        };

        let event = ZoneGroupTopologyEvent {
            properties: vec![ZoneGroupTopologyProperty {
                zone_group_state: Some(event_data),
                available_software_update: None,
            }],
        };

        let zone_groups = event.zone_groups();
        assert_eq!(zone_groups.len(), 1);
        assert_eq!(zone_groups[0].coordinator, "RINCON_123456789");
    }
}
#[cfg(test)]
mod xml_parsing_tests {
    use super::*;

    #[test]
    fn test_multi_property_event() {
        // Real Sonos events can have multiple <e:property> elements
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
<e:property>
<ZoneGroupState>&lt;ZoneGroupState&gt;&lt;ZoneGroups&gt;&lt;ZoneGroup Coordinator="RINCON_5CAAFDAE58BD01400" ID="RINCON_5CAAFDAE58BD01400:0"&gt;&lt;ZoneGroupMember UUID="RINCON_5CAAFDAE58BD01400" Location="http://192.168.1.100:1400/xml/device_description.xml" ZoneName="Living Room"/&gt;&lt;/ZoneGroup&gt;&lt;/ZoneGroups&gt;&lt;/ZoneGroupState&gt;</ZoneGroupState>
</e:property>
<e:property>
<ThirdPartyMediaServersX></ThirdPartyMediaServersX>
</e:property>
</e:propertyset>"#;

        let result = ZoneGroupTopologyEvent::from_xml(xml);
        assert!(
            result.is_ok(),
            "Failed to parse multi-property event: {result:?}"
        );

        let event = result.unwrap();
        let zone_groups = event.zone_groups();
        assert_eq!(zone_groups.len(), 1);
        assert_eq!(zone_groups[0].members[0].zone_name, "Living Room");
    }

    #[test]
    fn test_empty_zone_group_state() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
<e:property>
<ZoneGroupState></ZoneGroupState>
</e:property>
</e:propertyset>"#;

        let result = ZoneGroupTopologyEvent::from_xml(xml);
        assert!(
            result.is_ok(),
            "Failed with empty ZoneGroupState: {result:?}"
        );

        let event = result.unwrap();
        assert!(event.zone_groups().is_empty());
    }

    #[test]
    fn test_non_zone_group_state_property() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
<e:property>
<ThirdPartyMediaServersX></ThirdPartyMediaServersX>
</e:property>
</e:propertyset>"#;

        let result = ZoneGroupTopologyEvent::from_xml(xml);
        assert!(result.is_ok());

        let event = result.unwrap();
        assert!(event.zone_groups().is_empty());
    }

    /// As every speaker in the household sent it on 2026-12-09, next to a
    /// variable the parser ignores.
    #[test]
    fn test_available_software_update_is_kept_raw() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
<e:property><AvailableSoftwareUpdate>&lt;UpdateItem xmlns=&quot;urn:schemas-rinconnetworks-com:update-1-0&quot; Type=&quot;Software&quot; Version=&quot;98.1-83231&quot; DownloadSize=&quot;0&quot;/&gt;</AvailableSoftwareUpdate></e:property>
<e:property><AlarmRunSequence>RINCON_000E583FEE3401400:30:0</AlarmRunSequence></e:property>
</e:propertyset>"#;

        let state = ZoneGroupTopologyEvent::from_xml(xml).unwrap().into_state();

        assert_eq!(
            state.available_software_update.as_deref(),
            Some(
                r#"<UpdateItem xmlns="urn:schemas-rinconnetworks-com:update-1-0" Type="Software" Version="98.1-83231" DownloadSize="0"/>"#
            )
        );
        assert!(state.zone_groups.is_empty());
    }

    /// An empty variable says there is no update, which is not the same as
    /// an event that does not carry the variable.
    #[test]
    fn test_empty_available_software_update_differs_from_an_absent_one() {
        let empty = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
<e:property><AvailableSoftwareUpdate></AvailableSoftwareUpdate></e:property>
</e:propertyset>"#;
        let absent = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
<e:property><ThirdPartyMediaServersX></ThirdPartyMediaServersX></e:property>
</e:propertyset>"#;

        let read = |xml| {
            ZoneGroupTopologyEvent::from_xml(xml)
                .unwrap()
                .into_state()
                .available_software_update
        };
        assert_eq!(read(empty).as_deref(), Some(""));
        assert_eq!(read(absent), None);
    }

    #[test]
    fn test_home_theater_with_satellites() {
        // Test with nested Satellite elements inside ZoneGroupMember (common in Sonos home theater setups)
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
<e:property>
<ZoneGroupState>&lt;ZoneGroupState&gt;&lt;ZoneGroups&gt;&lt;ZoneGroup Coordinator=&quot;RINCON_123&quot; ID=&quot;RINCON_123:0&quot;&gt;&lt;ZoneGroupMember UUID=&quot;RINCON_123&quot; Location=&quot;http://192.168.1.100:1400/xml/device_description.xml&quot; ZoneName=&quot;Living Room&quot;&gt;&lt;Satellite UUID=&quot;RINCON_456&quot; Location=&quot;http://192.168.1.101:1400/xml/device_description.xml&quot; ZoneName=&quot;Sub&quot;/&gt;&lt;/ZoneGroupMember&gt;&lt;/ZoneGroup&gt;&lt;/ZoneGroups&gt;&lt;/ZoneGroupState&gt;</ZoneGroupState>
</e:property>
</e:propertyset>"#;

        let result = ZoneGroupTopologyEvent::from_xml(xml);
        assert!(result.is_ok(), "Failed with satellites: {result:?}");

        let event = result.unwrap();
        let zone_groups = event.zone_groups();
        assert_eq!(zone_groups.len(), 1);
        assert_eq!(zone_groups[0].members.len(), 1);
        assert_eq!(zone_groups[0].members[0].satellites.len(), 1);
        assert_eq!(zone_groups[0].members[0].satellites[0].uuid, "RINCON_456");
    }

    #[test]
    fn test_into_state_maps_zone_groups() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
<e:property>
<ZoneGroupState>&lt;ZoneGroupState&gt;&lt;ZoneGroups&gt;&lt;ZoneGroup Coordinator=&quot;RINCON_123&quot; ID=&quot;RINCON_123:0&quot;&gt;&lt;ZoneGroupMember UUID=&quot;RINCON_123&quot; Location=&quot;http://192.168.1.100:1400/xml/device_description.xml&quot; ZoneName=&quot;Living Room&quot;/&gt;&lt;/ZoneGroup&gt;&lt;/ZoneGroups&gt;&lt;/ZoneGroupState&gt;</ZoneGroupState>
</e:property>
</e:propertyset>"#;

        let event = ZoneGroupTopologyEvent::from_xml(xml).unwrap();
        let state = event.into_state();

        assert_eq!(state.zone_groups.len(), 1);
        assert_eq!(state.zone_groups[0].coordinator, "RINCON_123");
        assert_eq!(state.zone_groups[0].members.len(), 1);
    }

    #[test]
    fn test_parse_zone_group_state_xml_standalone() {
        let zone_group_state_xml = r#"<ZoneGroupState>
            <ZoneGroups>
                <ZoneGroup Coordinator="RINCON_111" ID="RINCON_111:0">
                    <ZoneGroupMember UUID="RINCON_111" Location="http://192.168.1.100:1400/xml/device_description.xml" ZoneName="Living Room"/>
                    <ZoneGroupMember UUID="RINCON_222" Location="http://192.168.1.101:1400/xml/device_description.xml" ZoneName="Kitchen"/>
                </ZoneGroup>
            </ZoneGroups>
        </ZoneGroupState>"#;

        let groups = parse_zone_group_state_xml(zone_group_state_xml).unwrap();

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].coordinator, "RINCON_111");
        assert_eq!(groups[0].id, "RINCON_111:0");
        assert_eq!(groups[0].members.len(), 2);
        assert_eq!(groups[0].members[0].zone_name, "Living Room");
        assert_eq!(groups[0].members[1].zone_name, "Kitchen");
    }

    #[test]
    fn test_member_more_info_is_kept() {
        // As a Roam 2 and a Connect:Amp sent it (firmware 92.0).
        let xml = r#"<ZoneGroupState><ZoneGroups>
            <ZoneGroup Coordinator="RINCON_111" ID="RINCON_111:1">
                <ZoneGroupMember UUID="RINCON_111" Location="http://192.168.1.100:1400/xml/device_description.xml" ZoneName="Office" MoreInfo="RawBattPct:89,BattPct:99,BattChg:CHARGING,BattTmp:35"/>
                <ZoneGroupMember UUID="RINCON_222" Location="http://192.168.1.101:1400/xml/device_description.xml" ZoneName="Kitchen"/>
            </ZoneGroup>
        </ZoneGroups></ZoneGroupState>"#;

        let members = &parse_zone_group_state_xml(xml).unwrap()[0].members;

        assert_eq!(
            members[0].more_info,
            "RawBattPct:89,BattPct:99,BattChg:CHARGING,BattTmp:35"
        );
        assert_eq!(members[1].more_info, "");
    }

    #[test]
    fn test_member_channel_maps_are_kept() {
        // A stereo pair (the right speaker is an invisible member) and a home
        // theater main, as Sonos sends them.
        let xml = r#"<ZoneGroupState><ZoneGroups>
            <ZoneGroup Coordinator="RINCON_L" ID="RINCON_L:1">
                <ZoneGroupMember UUID="RINCON_L" Location="http://192.168.1.100:1400/xml/device_description.xml" ZoneName="Den" ChannelMapSet="RINCON_L:LF,LF;RINCON_R:RF,RF"/>
                <ZoneGroupMember UUID="RINCON_R" Location="http://192.168.1.101:1400/xml/device_description.xml" ZoneName="Den" Invisible="1" ChannelMapSet="RINCON_L:LF,LF;RINCON_R:RF,RF"/>
            </ZoneGroup>
            <ZoneGroup Coordinator="RINCON_TV" ID="RINCON_TV:1">
                <ZoneGroupMember UUID="RINCON_TV" Location="http://192.168.1.102:1400/xml/device_description.xml" ZoneName="Basement" HTSatChanMapSet="RINCON_TV:LF,RF;RINCON_SW:SW"/>
            </ZoneGroup>
        </ZoneGroups></ZoneGroupState>"#;

        let groups = parse_zone_group_state_xml(xml).unwrap();
        let (pair, tv) = (&groups[0].members, &groups[1].members[0]);

        assert_eq!(pair[0].channel_map_set, "RINCON_L:LF,LF;RINCON_R:RF,RF");
        assert_eq!(pair[1].channel_map_set, "RINCON_L:LF,LF;RINCON_R:RF,RF");
        assert_eq!(pair[0].ht_sat_chan_map_set, "");
        assert_eq!(tv.ht_sat_chan_map_set, "RINCON_TV:LF,RF;RINCON_SW:SW");
        assert_eq!(tv.channel_map_set, "");
        assert_eq!(pair[0].invisible, "");
        assert_eq!(pair[1].invisible, "1");
    }
}
