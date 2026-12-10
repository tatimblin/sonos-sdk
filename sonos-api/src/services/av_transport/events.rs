//! AVTransport service event types and parsing
//!
//! Provides direct serde-based XML parsing with no business logic,
//! replicating exactly what Sonos produces for sonos-events consumption.

use serde::{Deserialize, Serialize};

use crate::events::xml_utils;
use crate::{ApiError, Result};

/// Minimal AVTransport event - direct serde mapping from UPnP event XML
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "propertyset")]
pub struct AVTransportEvent {
    #[serde(rename = "property")]
    property: AVTransportProperty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AVTransportProperty {
    #[serde(
        rename = "LastChange",
        deserialize_with = "xml_utils::deserialize_nested"
    )]
    last_change: AVTransportEventData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "Event")]
pub struct AVTransportEventData {
    #[serde(rename = "InstanceID")]
    instance: AVTransportInstance,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AVTransportInstance {
    #[serde(rename = "TransportState", default)]
    pub transport_state: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "TransportStatus", default)]
    pub transport_status: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "TransportPlaySpeed", default)]
    pub speed: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "CurrentTrackURI", default)]
    pub current_track_uri: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "CurrentTrackDuration", default)]
    pub track_duration: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "RelativeTimePosition", default)]
    pub rel_time: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "AbsoluteTimePosition", default)]
    pub abs_time: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "CurrentTrack", default)]
    pub rel_count: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "CurrentPlayMode", default)]
    pub play_mode: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "CurrentCrossfadeMode", default)]
    pub crossfade_mode: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "CurrentTrackMetaData", default)]
    pub track_metadata: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "NextTrackURI", default)]
    pub next_track_uri: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "NextTrackMetaData", default)]
    pub next_track_metadata: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "NumberOfTracks", default)]
    pub queue_length: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "SleepTimerGeneration", default)]
    pub sleep_timer_generation: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "CurrentTransportActions", default)]
    pub current_transport_actions: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "CurrentValidPlayModes", default)]
    pub current_valid_play_modes: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "AVTransportURI", default)]
    pub av_transport_uri: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "AVTransportURIMetaData", default)]
    pub av_transport_uri_metadata: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "AlarmRunning", default)]
    pub alarm_running: Option<xml_utils::ValueAttribute>,

    #[serde(rename = "SnoozeRunning", default)]
    pub snooze_running: Option<xml_utils::ValueAttribute>,
}

/// A UPnP boolean as Sonos writes it: `1`/`0`, or `true`/`false`.
fn upnp_bool(value: &Option<xml_utils::ValueAttribute>) -> Option<bool> {
    value
        .as_ref()
        .map(|v| v.val.trim() == "1" || v.val.trim().eq_ignore_ascii_case("true"))
}

impl AVTransportEvent {
    /// Get transport state
    pub fn transport_state(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .transport_state
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get transport status
    pub fn transport_status(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .transport_status
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get speed
    pub fn speed(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .speed
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get current track URI
    pub fn current_track_uri(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .current_track_uri
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get track duration
    pub fn track_duration(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .track_duration
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get relative time
    pub fn rel_time(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .rel_time
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get absolute time
    pub fn abs_time(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .abs_time
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get the current track number (`CurrentTrack`; 1-based, `0` for none)
    pub fn rel_count(&self) -> Option<u32> {
        self.property
            .last_change
            .instance
            .rel_count
            .as_ref()
            .and_then(|v| v.val.parse().ok())
    }

    /// Get absolute count (not available)
    pub fn abs_count(&self) -> Option<u32> {
        None
    }

    /// Get play mode
    pub fn play_mode(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .play_mode
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get crossfade mode (`"0"` or `"1"`)
    pub fn crossfade_mode(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .crossfade_mode
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get track metadata
    pub fn track_metadata(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .track_metadata
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get next track URI
    pub fn next_track_uri(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .next_track_uri
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get next track metadata
    pub fn next_track_metadata(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .next_track_metadata
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get the track count (`NumberOfTracks`); the queue length while the queue plays
    pub fn queue_length(&self) -> Option<u32> {
        self.property
            .last_change
            .instance
            .queue_length
            .as_ref()
            .and_then(|v| v.val.parse().ok())
    }

    /// Get the sleep timer generation: `0` when no timer is set, otherwise a
    /// counter the device moves each time a timer is set or changed
    pub fn sleep_timer_generation(&self) -> Option<u32> {
        self.property
            .last_change
            .instance
            .sleep_timer_generation
            .as_ref()
            .and_then(|v| v.val.parse().ok())
    }

    /// Get the transport actions the current source allows, as the comma
    /// list Sonos sends (`"Set, Stop, Pause, Play, Next"`)
    pub fn current_transport_actions(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .current_transport_actions
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get the play modes the current source allows, as the comma list Sonos
    /// sends (`"SHUFFLE,REPEAT,REPEATONE,CROSSFADE"`, or `""` for none)
    pub fn current_valid_play_modes(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .current_valid_play_modes
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get the transport URI: what the group plays from (`x-rincon-queue:` for
    /// the queue, `x-rincon:` for a group member, `""` when nothing is loaded)
    pub fn av_transport_uri(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .av_transport_uri
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Get the transport URI's DIDL-Lite metadata; its `dc:title` names the
    /// source, such as a radio station
    pub fn av_transport_uri_metadata(&self) -> Option<String> {
        self.property
            .last_change
            .instance
            .av_transport_uri_metadata
            .as_ref()
            .map(|v| v.val.clone())
    }

    /// Whether an alarm is playing on this group (`r:AlarmRunning`)
    pub fn alarm_running(&self) -> Option<bool> {
        upnp_bool(&self.property.last_change.instance.alarm_running)
    }

    /// Whether the running alarm is snoozed (`r:SnoozeRunning`)
    pub fn snooze_running(&self) -> Option<bool> {
        upnp_bool(&self.property.last_change.instance.snooze_running)
    }

    /// Convert parsed UPnP event to canonical state representation.
    pub fn into_state(&self) -> super::state::AVTransportState {
        super::state::AVTransportState {
            transport_state: self.transport_state(),
            transport_status: self.transport_status(),
            speed: self.speed(),
            current_track_uri: self.current_track_uri(),
            track_duration: self.track_duration(),
            track_metadata: self.track_metadata(),
            rel_time: self.rel_time(),
            abs_time: self.abs_time(),
            rel_count: self.rel_count(),
            abs_count: self.abs_count(),
            play_mode: self.play_mode(),
            crossfade_mode: self.crossfade_mode(),
            next_track_uri: self.next_track_uri(),
            next_track_metadata: self.next_track_metadata(),
            queue_length: self.queue_length(),
            sleep_timer_generation: self.sleep_timer_generation(),
            current_transport_actions: self.current_transport_actions(),
            current_valid_play_modes: self.current_valid_play_modes(),
            av_transport_uri: self.av_transport_uri(),
            av_transport_uri_metadata: self.av_transport_uri_metadata(),
            alarm_running: self.alarm_running(),
            snooze_running: self.snooze_running(),
        }
    }

    /// Parse from UPnP event XML using serde
    pub fn from_xml(xml: &str) -> Result<Self> {
        // The raw body, as RenderingControlEvent::from_xml logs it.
        tracing::trace!(%xml, "AVTransport NOTIFY");
        quick_xml::de::from_str(xml)
            .map_err(|e| ApiError::ParseError(format!("Failed to parse AVTransport XML: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_av_transport_event_creation() {
        let event_data = AVTransportEventData {
            instance: AVTransportInstance {
                transport_state: Some(xml_utils::ValueAttribute {
                    val: "PLAYING".to_string(),
                }),
                transport_status: Some(xml_utils::ValueAttribute {
                    val: "OK".to_string(),
                }),
                speed: Some(xml_utils::ValueAttribute {
                    val: "1".to_string(),
                }),
                current_track_uri: None,
                track_duration: None,
                rel_time: None,
                abs_time: None,
                rel_count: None,
                play_mode: None,
                crossfade_mode: None,
                track_metadata: None,
                next_track_uri: None,
                next_track_metadata: None,
                queue_length: None,
                sleep_timer_generation: None,
                current_transport_actions: None,
                current_valid_play_modes: None,
                av_transport_uri: None,
                av_transport_uri_metadata: None,
                alarm_running: None,
                snooze_running: None,
            },
        };

        let event = AVTransportEvent {
            property: AVTransportProperty {
                last_change: event_data,
            },
        };

        assert_eq!(event.transport_state(), Some("PLAYING".to_string()));
        assert_eq!(event.transport_status(), Some("OK".to_string()));
    }

    #[test]
    fn test_basic_xml_parsing() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;TransportState val="PLAYING"/&gt;
                        &lt;TransportStatus val="OK"/&gt;
                        &lt;CurrentTrack val="1"/&gt;
                        &lt;NumberOfTracks val="5"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let event = AVTransportEvent::from_xml(xml).unwrap();
        assert_eq!(event.transport_state(), Some("PLAYING".to_string()));
        assert_eq!(event.transport_status(), Some("OK".to_string()));
        assert_eq!(event.rel_count(), Some(1));
        assert_eq!(event.queue_length(), Some(5));
    }

    #[test]
    fn test_into_state_maps_all_fields() {
        let event = AVTransportEvent {
            property: AVTransportProperty {
                last_change: AVTransportEventData {
                    instance: AVTransportInstance {
                        transport_state: Some(xml_utils::ValueAttribute {
                            val: "PLAYING".to_string(),
                        }),
                        transport_status: Some(xml_utils::ValueAttribute {
                            val: "OK".to_string(),
                        }),
                        speed: Some(xml_utils::ValueAttribute {
                            val: "1".to_string(),
                        }),
                        current_track_uri: Some(xml_utils::ValueAttribute {
                            val: "x-sonos-spotify:track123".to_string(),
                        }),
                        track_duration: Some(xml_utils::ValueAttribute {
                            val: "0:03:45".to_string(),
                        }),
                        rel_time: Some(xml_utils::ValueAttribute {
                            val: "0:01:30".to_string(),
                        }),
                        abs_time: None,
                        rel_count: Some(xml_utils::ValueAttribute {
                            val: "1".to_string(),
                        }),
                        play_mode: Some(xml_utils::ValueAttribute {
                            val: "NORMAL".to_string(),
                        }),
                        crossfade_mode: Some(xml_utils::ValueAttribute {
                            val: "1".to_string(),
                        }),
                        track_metadata: None,
                        next_track_uri: None,
                        next_track_metadata: None,
                        queue_length: Some(xml_utils::ValueAttribute {
                            val: "5".to_string(),
                        }),
                        sleep_timer_generation: None,
                        current_transport_actions: None,
                        current_valid_play_modes: None,
                        av_transport_uri: None,
                        av_transport_uri_metadata: None,
                        alarm_running: None,
                        snooze_running: None,
                    },
                },
            },
        };

        let state = event.into_state();

        assert_eq!(state.transport_state, Some("PLAYING".to_string()));
        assert_eq!(state.transport_status, Some("OK".to_string()));
        assert_eq!(state.speed, Some("1".to_string()));
        assert_eq!(
            state.current_track_uri,
            Some("x-sonos-spotify:track123".to_string())
        );
        assert_eq!(state.track_duration, Some("0:03:45".to_string()));
        assert_eq!(state.rel_time, Some("0:01:30".to_string()));
        assert_eq!(state.abs_time, None);
        assert_eq!(state.rel_count, Some(1));
        assert_eq!(state.play_mode, Some("NORMAL".to_string()));
        assert_eq!(state.crossfade_mode, Some("1".to_string()));
        assert_eq!(state.queue_length, Some(5));
    }

    #[test]
    fn test_into_state_from_xml_round_trip() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;TransportState val="PLAYING"/&gt;
                        &lt;TransportStatus val="OK"/&gt;
                        &lt;CurrentTrack val="1"/&gt;
                        &lt;NumberOfTracks val="5"/&gt;
                        &lt;CurrentPlayMode val="SHUFFLE"/&gt;
                        &lt;CurrentCrossfadeMode val="1"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = AVTransportEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(state.play_mode, Some("SHUFFLE".to_string()));
        assert_eq!(state.crossfade_mode, Some("1".to_string()));

        assert_eq!(state.transport_state, Some("PLAYING".to_string()));
        assert_eq!(state.transport_status, Some("OK".to_string()));
        assert_eq!(state.rel_count, Some(1));
        assert_eq!(state.queue_length, Some(5));
    }

    #[test]
    fn test_sleep_timer_generation_parses_with_its_namespace_prefix() {
        // As a Basement Amp sends it: Sonos's own variables carry an `r:` prefix.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/" xmlns:r="urn:schemas-rinconnetworks-com:metadata-1-0/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;TransportStatus val="OK"/&gt;
                        &lt;r:SleepTimerGeneration val="3"/&gt;
                        &lt;r:AlarmRunning val="0"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = AVTransportEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(state.sleep_timer_generation, Some(3));
    }

    #[test]
    fn test_alarm_and_snooze_running_parse() {
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/" xmlns:r="urn:schemas-rinconnetworks-com:metadata-1-0/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;r:AlarmRunning val="1"/&gt;
                        &lt;r:SnoozeRunning val="0"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = AVTransportEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(state.alarm_running, Some(true));
        assert_eq!(state.snooze_running, Some(false));
    }

    #[test]
    fn test_current_transport_actions_parses() {
        // From a Connect:Amp's first NOTIFY while it played its queue.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;CurrentTransportActions val="Set, Stop, Pause, Play, X_DLNA_SeekTime, Next, X_DLNA_SeekTrackNr"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = AVTransportEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(
            state.current_transport_actions.as_deref(),
            Some("Set, Stop, Pause, Play, X_DLNA_SeekTime, Next, X_DLNA_SeekTrackNr")
        );
    }

    #[test]
    fn test_next_track_parses() {
        // From Bedroom's first NOTIFY while it played the queue: Sonos writes
        // both with an `r:` prefix, which serde matches by local name.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/" xmlns:r="urn:schemas-rinconnetworks-com:metadata-1-0/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;r:NextTrackURI val="x-sonos-spotify:spotify%3atrack%3a1oEq?sid=12&amp;amp;sn=2"/&gt;
                        &lt;r:NextTrackMetaData val="&amp;lt;DIDL-Lite&amp;gt;&amp;lt;item&amp;gt;&amp;lt;dc:title&amp;gt;Silver Lining&amp;lt;/dc:title&amp;gt;&amp;lt;/item&amp;gt;&amp;lt;/DIDL-Lite&amp;gt;"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = AVTransportEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(
            state.next_track_uri.as_deref(),
            Some("x-sonos-spotify:spotify%3atrack%3a1oEq?sid=12&sn=2")
        );
        assert_eq!(
            state.next_track_metadata.as_deref(),
            Some("<DIDL-Lite><item><dc:title>Silver Lining</dc:title></item></DIDL-Lite>")
        );
    }

    #[test]
    fn test_current_valid_play_modes_parses() {
        // From the Roam's first NOTIFY while Spotify Connect played: no play
        // mode is valid, and the empty list is still a value.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;CurrentValidPlayModes val=""/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = AVTransportEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(state.current_valid_play_modes.as_deref(), Some(""));
    }

    #[test]
    fn test_av_transport_uri_and_metadata_parse() {
        // From the Roam's first NOTIFY while Spotify Connect played. The
        // metadata is DIDL-Lite escaped once more inside the attribute.
        let xml = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;AVTransportURI val=&quot;x-sonos-vli:RINCON_C43875CA135801400:2,spotify:f72f&quot;/&gt;
                        &lt;AVTransportURIMetaData val=&quot;&amp;lt;DIDL-Lite xmlns:dc=&amp;quot;http://purl.org/dc/elements/1.1/&amp;quot; xmlns=&amp;quot;urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/&amp;quot;&amp;gt;&amp;lt;item id=&amp;quot;spotify&amp;quot;&amp;gt;&amp;lt;dc:title&amp;gt;Spotify&amp;lt;/dc:title&amp;gt;&amp;lt;/item&amp;gt;&amp;lt;/DIDL-Lite&amp;gt;&quot;/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

        let state = AVTransportEvent::from_xml(xml).unwrap().into_state();
        assert_eq!(
            state.av_transport_uri.as_deref(),
            Some("x-sonos-vli:RINCON_C43875CA135801400:2,spotify:f72f")
        );
        assert_eq!(
            state.av_transport_uri_metadata.as_deref(),
            Some(
                "<DIDL-Lite xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
                 xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\">\
                 <item id=\"spotify\"><dc:title>Spotify</dc:title></item></DIDL-Lite>"
            )
        );
    }
}
