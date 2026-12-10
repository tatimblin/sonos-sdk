//! RenderingControl service event types and parsing
//!
//! Provides direct serde-based XML parsing with no business logic,
//! replicating exactly what Sonos produces for sonos-events consumption.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::events::xml_utils;
use crate::{ApiError, Result};

/// Minimal RenderingControl event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct RenderingControlEvent {
    #[serde(rename = "property")]
    property: RenderingControlProperty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RenderingControlProperty {
    #[serde(
        rename = "LastChange",
        deserialize_with = "xml_utils::deserialize_nested"
    )]
    last_change: RenderingControlEventData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "Event")]
pub struct RenderingControlEventData {
    #[serde(rename = "InstanceID")]
    instance: RenderingControlInstance,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RenderingControlInstance {
    #[serde(rename = "Volume", default)]
    pub volumes: Vec<ChannelValueAttribute>,

    #[serde(rename = "Mute", default)]
    pub mutes: Vec<ChannelValueAttribute>,

    // Bass/Treble/Loudness are per-channel state variables in UPnP RCS.
    // Devices such as stereo pairs and home theater setups emit one element per
    // channel, so these must be collections: modelling them as a single value
    // made the whole event fail to deserialize with "duplicate field".
    #[serde(rename = "Bass", default)]
    pub bass: Vec<ChannelValueAttribute>,

    #[serde(rename = "Treble", default)]
    pub treble: Vec<ChannelValueAttribute>,

    #[serde(rename = "Loudness", default)]
    pub loudness: Vec<ChannelValueAttribute>,

    // Sent with no channel attribute (`<OutputFixed val="0"/>`).
    #[serde(rename = "OutputFixed", default)]
    pub output_fixed: Vec<ChannelValueAttribute>,

    // Trueplay. Both are sent with no channel attribute, together, in the
    // first NOTIFY and whenever Trueplay is switched.
    #[serde(rename = "SonarEnabled", default)]
    pub sonar_enabled: Vec<ChannelValueAttribute>,

    #[serde(rename = "SonarCalibrationAvailable", default)]
    pub sonar_calibration_available: Vec<ChannelValueAttribute>,

    // Home theater settings (see `EqType`). The event names for the two
    // on/off switches are `SubEnabled`/`SurroundEnabled`, while their `EQType`
    // drops the `d`; both spellings are accepted.
    #[serde(rename = "SubEnabled", alias = "SubEnable", default)]
    pub sub_enabled: Vec<ChannelValueAttribute>,

    #[serde(rename = "SubGain", default)]
    pub sub_gain: Vec<ChannelValueAttribute>,

    #[serde(rename = "SurroundEnabled", alias = "SurroundEnable", default)]
    pub surround_enabled: Vec<ChannelValueAttribute>,

    #[serde(rename = "SurroundLevel", default)]
    pub surround_level: Vec<ChannelValueAttribute>,

    #[serde(rename = "MusicSurroundLevel", default)]
    pub music_surround_level: Vec<ChannelValueAttribute>,

    #[serde(rename = "SurroundMode", default)]
    pub surround_mode: Vec<ChannelValueAttribute>,

    #[serde(rename = "NightMode", default)]
    pub night_mode: Vec<ChannelValueAttribute>,

    #[serde(rename = "DialogLevel", default)]
    pub dialog_level: Vec<ChannelValueAttribute>,

    #[serde(rename = "SpeechEnhanceEnabled", default)]
    pub speech_enhance_enabled: Vec<ChannelValueAttribute>,

    #[serde(rename = "AudioDelay", default)]
    pub audio_delay: Vec<ChannelValueAttribute>,

    #[serde(rename = "HeightChannelLevel", default)]
    pub height_channel_level: Vec<ChannelValueAttribute>,
}

/// Represents an XML element with both val and channel attributes
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChannelValueAttribute {
    #[serde(rename = "@val", default)]
    pub val: String,

    #[serde(rename = "@channel", default)]
    pub channel: String,
}

impl RenderingControlEvent {
    /// Get master volume
    pub fn master_volume(&self) -> Option<String> {
        self.get_volume_for_channel("Master")
    }

    /// Get left front volume
    pub fn lf_volume(&self) -> Option<String> {
        self.get_volume_for_channel("LF")
    }

    /// Get right front volume
    pub fn rf_volume(&self) -> Option<String> {
        self.get_volume_for_channel("RF")
    }

    /// Get master mute
    pub fn master_mute(&self) -> Option<String> {
        self.get_mute_for_channel("Master")
    }

    /// Get left front mute
    pub fn lf_mute(&self) -> Option<String> {
        self.get_mute_for_channel("LF")
    }

    /// Get right front mute
    pub fn rf_mute(&self) -> Option<String> {
        self.get_mute_for_channel("RF")
    }

    /// Get master bass
    pub fn bass(&self) -> Option<String> {
        Self::master_value(&self.property.last_change.instance.bass)
    }

    /// Get master treble
    pub fn treble(&self) -> Option<String> {
        Self::master_value(&self.property.last_change.instance.treble)
    }

    /// Get master loudness
    pub fn loudness(&self) -> Option<String> {
        Self::master_value(&self.property.last_change.instance.loudness)
    }

    /// Get whether the line-out is fixed (`"1"`), so volume changes are ignored
    pub fn output_fixed(&self) -> Option<String> {
        Self::master_value(&self.property.last_change.instance.output_fixed)
    }

    /// Get whether the speaker applies its Trueplay tuning (`"1"`)
    pub fn sonar_enabled(&self) -> Option<String> {
        Self::master_value(&self.property.last_change.instance.sonar_enabled)
    }

    /// Get whether the speaker holds a Trueplay calibration (`"1"`)
    pub fn sonar_calibration_available(&self) -> Option<String> {
        Self::master_value(
            &self
                .property
                .last_change
                .instance
                .sonar_calibration_available,
        )
    }

    /// Get other channels as a map of all non-standard channels
    pub fn other_channels(&self) -> HashMap<String, String> {
        let mut channels = HashMap::new();

        // Add all volume channels that aren't Master, LF, or RF
        for volume in &self.property.last_change.instance.volumes {
            if !["Master", "LF", "RF"].contains(&volume.channel.as_str()) {
                channels.insert(format!("{}Volume", volume.channel), volume.val.clone());
            }
        }

        // Add all mute channels that aren't Master, LF, or RF
        for mute in &self.property.last_change.instance.mutes {
            if !["Master", "LF", "RF"].contains(&mute.channel.as_str()) {
                channels.insert(format!("{}Mute", mute.channel), mute.val.clone());
            }
        }

        channels
    }

    /// Helper method to get volume for a specific channel
    fn get_volume_for_channel(&self, channel: &str) -> Option<String> {
        self.property
            .last_change
            .instance
            .volumes
            .iter()
            .find(|v| v.channel == channel)
            .map(|v| v.val.clone())
    }

    /// Select the `Master` entry from a per-channel state variable.
    ///
    /// Exact-match on `Master`, consistent with [`Self::get_volume_for_channel`]:
    /// if a device reports only side channels (e.g. `LF`) there is no master
    /// value, and returning a side-channel value in its place would be wrong.
    ///
    /// An entry with no `channel` attribute is treated as the master value,
    /// since some devices emit the scalar form (e.g. `<Bass val="2"/>`).
    fn master_value(values: &[ChannelValueAttribute]) -> Option<String> {
        values
            .iter()
            .find(|v| v.channel == "Master" || v.channel.is_empty())
            .map(|v| v.val.clone())
    }

    /// Helper method to get mute for a specific channel
    fn get_mute_for_channel(&self, channel: &str) -> Option<String> {
        self.property
            .last_change
            .instance
            .mutes
            .iter()
            .find(|m| m.channel == channel)
            .map(|m| m.val.clone())
    }

    /// Home theater settings carried by this event; absent ones are `None`.
    pub fn home_theater(&self) -> super::state::HomeTheaterState {
        let i = &self.property.last_change.instance;
        super::state::HomeTheaterState {
            sub_enabled: Self::master_value(&i.sub_enabled),
            sub_gain: Self::master_value(&i.sub_gain),
            surround_enabled: Self::master_value(&i.surround_enabled),
            surround_level: Self::master_value(&i.surround_level),
            music_surround_level: Self::master_value(&i.music_surround_level),
            surround_mode: Self::master_value(&i.surround_mode),
            night_mode: Self::master_value(&i.night_mode),
            dialog_level: Self::master_value(&i.dialog_level),
            speech_enhance_enabled: Self::master_value(&i.speech_enhance_enabled),
            audio_delay: Self::master_value(&i.audio_delay),
            height_channel_level: Self::master_value(&i.height_channel_level),
        }
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> super::state::RenderingControlState {
        super::state::RenderingControlState {
            master_volume: self.master_volume(),
            master_mute: self.master_mute(),
            lf_volume: self.lf_volume(),
            rf_volume: self.rf_volume(),
            lf_mute: self.lf_mute(),
            rf_mute: self.rf_mute(),
            bass: self.bass(),
            treble: self.treble(),
            loudness: self.loudness(),
            output_fixed: self.output_fixed(),
            sonar_enabled: self.sonar_enabled(),
            sonar_calibration_available: self.sonar_calibration_available(),
            other_channels: self.other_channels(),
            home_theater: self.home_theater(),
        }
    }

    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        // The raw body, for checking which state variables a device sends
        // (RUST_LOG=sonos_api=trace).
        tracing::trace!(%xml, "RenderingControl NOTIFY");
        quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse RenderingControl XML: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a `Master`-channel entry for fixtures.
    fn master(val: &str) -> ChannelValueAttribute {
        ChannelValueAttribute {
            val: val.to_string(),
            channel: "Master".to_string(),
        }
    }

    #[test]
    fn test_rendering_control_event_creation() {
        let event = RenderingControlEvent {
            property: RenderingControlProperty {
                last_change: RenderingControlEventData {
                    instance: RenderingControlInstance {
                        volumes: vec![ChannelValueAttribute {
                            val: "75".to_string(),
                            channel: "Master".to_string(),
                        }],
                        mutes: vec![ChannelValueAttribute {
                            val: "false".to_string(),
                            channel: "Master".to_string(),
                        }],
                        bass: vec![master("0")],
                        treble: vec![master("0")],
                        loudness: vec![master("true")],
                        ..Default::default()
                    },
                },
            },
        };

        assert_eq!(event.master_volume(), Some("75".to_string()));
        assert_eq!(event.master_mute(), Some("false".to_string()));
        assert!(event.other_channels().is_empty());
    }

    #[test]
    fn test_basic_xml_parsing() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;Volume channel="Master" val="75"/&gt;
                        &lt;Mute channel="Master" val="0"/&gt;
                        &lt;Bass val="2"/&gt;
                        &lt;Treble val="-1"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let event = RenderingControlEvent::from_xml(xml).unwrap();
        assert_eq!(event.master_volume(), Some("75".to_string()));
        assert_eq!(event.master_mute(), Some("0".to_string()));
        assert_eq!(event.bass(), Some("2".to_string()));
        assert_eq!(event.treble(), Some("-1".to_string()));
    }

    #[test]
    fn test_home_theater_settings_parse() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;Volume channel="Master" val="35"/&gt;
                        &lt;SubEnabled val="1"/&gt;
                        &lt;SubGain val="-2"/&gt;
                        &lt;SurroundEnabled val="1"/&gt;
                        &lt;SurroundLevel val="8"/&gt;
                        &lt;MusicSurroundLevel val="0"/&gt;
                        &lt;SurroundMode val="1"/&gt;
                        &lt;NightMode val="0"/&gt;
                        &lt;DialogLevel val="3"/&gt;
                        &lt;SpeechEnhanceEnabled val="1"/&gt;
                        &lt;AudioDelay val="0"/&gt;
                        &lt;HeightChannelLevel channel="Master" val="-3"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let ht = RenderingControlEvent::from_xml(xml)
            .unwrap()
            .into_state()
            .home_theater;
        let some = |v: &str| Some(v.to_string());
        assert_eq!(
            ht,
            super::super::state::HomeTheaterState {
                sub_enabled: some("1"),
                sub_gain: some("-2"),
                surround_enabled: some("1"),
                surround_level: some("8"),
                music_surround_level: some("0"),
                surround_mode: some("1"),
                night_mode: some("0"),
                dialog_level: some("3"),
                speech_enhance_enabled: some("1"),
                audio_delay: some("0"),
                height_channel_level: some("-3"),
            }
        );
    }

    #[test]
    fn test_home_theater_settings_absent_and_alternate_spelling() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;SubEnable val="0"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let ht = RenderingControlEvent::from_xml(xml)
            .unwrap()
            .into_state()
            .home_theater;
        assert_eq!(ht.sub_enabled, Some("0".to_string()));
        assert_eq!(ht.night_mode, None);
        assert_eq!(ht.surround_level, None);
    }

    #[test]
    fn test_channel_specific_volume() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;Volume channel="Master" val="50"/&gt;
                        &lt;Volume channel="LF" val="80"/&gt;
                        &lt;Volume channel="RF" val="85"/&gt;
                        &lt;Mute channel="LF" val="1"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let event = RenderingControlEvent::from_xml(xml).unwrap();
        assert_eq!(event.master_volume(), Some("50".to_string()));
        assert_eq!(event.lf_volume(), Some("80".to_string()));
        assert_eq!(event.rf_volume(), Some("85".to_string()));
        assert_eq!(event.lf_mute(), Some("1".to_string()));
    }

    #[test]
    fn test_lf_only_loudness_is_not_reported_as_master() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;Loudness channel="LF" val="1"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let event = RenderingControlEvent::from_xml(xml).unwrap();
        assert_eq!(event.loudness(), None);
    }

    #[test]
    fn test_duplicate_loudness_channels_do_not_drop_event() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;Volume channel="Master" val="42"/&gt;
                        &lt;Mute channel="Master" val="0"/&gt;
                        &lt;Loudness channel="Master" val="1"/&gt;
                        &lt;Loudness channel="LF" val="0"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let parsed = RenderingControlEvent::from_xml(xml);
        assert!(
            parsed.is_ok(),
            "per-channel Loudness must not drop the event"
        );

        let event = parsed.unwrap();
        // The whole event previously failed to parse, taking volume/mute with it.
        assert_eq!(event.master_volume(), Some("42".to_string()));
        assert_eq!(event.master_mute(), Some("0".to_string()));
        assert_eq!(event.loudness(), Some("1".to_string()));
    }

    /// `OutputFixed` arrives with no channel attribute, next to `Loudness`, as
    /// in a Roam 2's first NOTIFY.
    #[test]
    fn test_output_fixed_parses() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;Loudness channel="Master" val="1"/&gt;
                        &lt;OutputFixed val="1"/&gt;
                        &lt;SpeakerSize val="5"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = RenderingControlEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(state.output_fixed, Some("1".to_string()));
    }

    /// The Trueplay pair as the Basement Playbar sent it when Trueplay was
    /// switched off: the home theater block, then both Sonar variables.
    #[test]
    fn test_trueplay_parses() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;AudioDelayLeftRear val="1"/&gt;
                        &lt;SonarEnabled val="0"/&gt;
                        &lt;SonarCalibrationAvailable val="1"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = RenderingControlEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(state.sonar_enabled, Some("0".to_string()));
        assert_eq!(state.sonar_calibration_available, Some("1".to_string()));
    }

    #[test]
    fn test_scalar_bass_still_parses() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/RCS/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;Bass val="2"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let event = RenderingControlEvent::from_xml(xml).unwrap();
        assert_eq!(event.bass(), Some("2".to_string()));
    }

    #[test]
    fn test_into_state_maps_all_fields() {
        let event = RenderingControlEvent {
            property: RenderingControlProperty {
                last_change: RenderingControlEventData {
                    instance: RenderingControlInstance {
                        volumes: vec![
                            ChannelValueAttribute {
                                val: "50".to_string(),
                                channel: "Master".to_string(),
                            },
                            ChannelValueAttribute {
                                val: "45".to_string(),
                                channel: "LF".to_string(),
                            },
                            ChannelValueAttribute {
                                val: "55".to_string(),
                                channel: "RF".to_string(),
                            },
                        ],
                        mutes: vec![ChannelValueAttribute {
                            val: "0".to_string(),
                            channel: "Master".to_string(),
                        }],
                        bass: vec![master("5")],
                        treble: vec![master("-3")],
                        loudness: vec![master("1")],
                        ..Default::default()
                    },
                },
            },
        };

        let state = event.into_state();

        assert_eq!(state.master_volume, Some("50".to_string()));
        assert_eq!(state.master_mute, Some("0".to_string()));
        assert_eq!(state.lf_volume, Some("45".to_string()));
        assert_eq!(state.rf_volume, Some("55".to_string()));
        assert_eq!(state.bass, Some("5".to_string()));
        assert_eq!(state.treble, Some("-3".to_string()));
        assert_eq!(state.loudness, Some("1".to_string()));
    }
}
