//! Device description parsing and validation.
//!
//! This module handles parsing UPnP device description XML and validating
//! that devices are Sonos speakers.

use crate::error::{DiscoveryError, Result};
use crate::Device;
use serde::Deserialize;
use url::Url;

/// UPnP device description root element.
#[derive(Debug, Deserialize)]
struct Root {
    device: DeviceDescription,
}

/// The fields of a UPnP device description that discovery reads.
///
/// The description carries many more elements (serial number, model URL, the
/// embedded service list, ...). Deserialization skips anything not named here.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceDescription {
    device_type: String,
    friendly_name: String,
    manufacturer: String,
    model_name: String,
    #[serde(rename = "UDN")]
    udn: String,
    room_name: Option<String>,
}

impl DeviceDescription {
    /// Parse device description from XML.
    ///
    /// # Arguments
    ///
    /// * `xml` - UPnP device description XML string
    ///
    /// # Errors
    ///
    /// Returns `DiscoveryError::ParseError` if the XML is malformed or missing required fields.
    pub(crate) fn from_xml(xml: &str) -> Result<Self> {
        let root: Root = quick_xml::de::from_str(xml)
            .map_err(|e| DiscoveryError::ParseError(format!("Failed to parse device XML: {e}")))?;

        Ok(root.device)
    }

    /// Convert device description to public Device type.
    ///
    /// # Arguments
    ///
    /// * `ip_address` - IP address extracted from the device's location URL
    pub(crate) fn to_device(&self, ip_address: String) -> Device {
        Device {
            id: self.udn.clone(),
            name: self.friendly_name.clone(),
            room_name: self
                .room_name
                .clone()
                .unwrap_or_else(|| "Unknown".to_string()),
            ip_address,
            port: 1400,
            model_name: self.model_name.clone(),
        }
    }

    /// Check if this device is a Sonos device.
    ///
    /// Validates by checking manufacturer name and device type.
    pub(crate) fn is_sonos_device(&self) -> bool {
        self.manufacturer.to_lowercase().contains("sonos")
            || self.device_type.contains("ZonePlayer")
            || self.device_type.contains("MediaRenderer")
    }
}

/// Extract the host of a URL.
///
/// # Arguments
///
/// * `url` - URL string (e.g., "http://192.168.1.100:1400/xml/device_description.xml")
///
/// # Returns
///
/// The host portion of the URL, or `None` if the URL is malformed or has no host.
///
/// IPv6 literals are returned **with** their surrounding brackets (`[::1]`), which is
/// why this uses [`Url::host_str`] rather than [`Url::host`]: downstream code
/// reassembles request URLs as `http://{ip}:1400/...`, and a bracketless `::1` would
/// produce an unparseable URL.
pub(crate) fn extract_ip_from_url(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    parsed.host_str().map(|host| host.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_ip_from_url() {
        assert_eq!(
            extract_ip_from_url("http://192.168.1.100:1400/xml/device_description.xml"),
            Some("192.168.1.100".to_string())
        );
        assert_eq!(
            extract_ip_from_url("https://10.0.0.5:8080/path"),
            Some("10.0.0.5".to_string())
        );
        assert_eq!(extract_ip_from_url("invalid-url"), None);
    }

    /// The previous `split("//")` / `split(':')` implementation returned `"["` for
    /// IPv6 hosts and the wrong segment when the path itself contained `//`.
    #[test]
    fn test_extract_ip_from_url_ipv6_and_double_slash_path() {
        // IPv6 literals keep their brackets so callers can rebuild `http://{ip}:1400/`.
        assert_eq!(
            extract_ip_from_url("http://[fe80::1ff:fe23:4567:890a]:1400/xml/device.xml"),
            Some("[fe80::1ff:fe23:4567:890a]".to_string())
        );
        // A `//` inside the path must not be mistaken for the authority delimiter.
        assert_eq!(
            extract_ip_from_url("http://192.168.1.100:1400/xml//device_description.xml"),
            Some("192.168.1.100".to_string())
        );
    }

    /// Descriptions captured from real speakers, plus a hand-written minimal one:
    /// `(xml, model, room, udn)`.
    const SONOS_FIXTURES: &[(&str, &str, &str, &str)] = &[
        (
            include_str!("../tests/fixtures/sonos_one_device.xml"),
            "Sonos One",
            "Bedroom",
            "uuid:RINCON_001122AABB0101400",
        ),
        (
            include_str!("../tests/fixtures/sonos_play1_device.xml"),
            "Sonos Play:1",
            "Dining Room",
            "uuid:RINCON_001122AABB0401400",
        ),
        (
            include_str!("../tests/fixtures/sonos_playbar_device.xml"),
            "Sonos Playbar",
            "TV Room",
            "uuid:RINCON_001122AABB0501400",
        ),
        (
            include_str!("../tests/fixtures/sonos_amp_device.xml"),
            "Sonos Amp",
            "Living Room",
            "uuid:RINCON_001122AABB0201400",
        ),
        (
            include_str!("../tests/fixtures/sonos_roam_device.xml"),
            "Sonos Roam 2",
            "Roam / Office",
            "uuid:RINCON_001122AABB0301400",
        ),
        (
            include_str!("../tests/fixtures/minimal_sonos_device.xml"),
            "Sonos One",
            "Test Room",
            "uuid:RINCON_TEST123456",
        ),
    ];

    /// Real descriptions nest a `deviceList` of sub-devices with their own
    /// `modelName` and `UDN`; the top-level device's fields must win.
    #[test]
    fn test_sonos_fixtures_parse_to_devices() {
        for &(xml, model, room, udn) in SONOS_FIXTURES {
            let desc = DeviceDescription::from_xml(xml).unwrap();
            assert!(desc.is_sonos_device(), "{udn} should be a Sonos device");

            let device = desc.to_device("192.168.1.50".to_string());
            assert_eq!(device.id, udn);
            assert_eq!(device.model_name, model);
            assert_eq!(device.room_name, room);
            assert_eq!(device.ip_address, "192.168.1.50");
            assert_eq!(device.port, 1400);
        }
    }

    #[test]
    fn test_router_fixture_is_not_sonos() {
        let xml = include_str!("../tests/fixtures/non_sonos_router_device.xml");
        let desc = DeviceDescription::from_xml(xml).unwrap();
        assert!(!desc.is_sonos_device());
    }

    #[test]
    fn test_from_xml_rejects_non_descriptions() {
        assert!(DeviceDescription::from_xml("not xml at all").is_err());
        let wrong_root = r#"<?xml version="1.0"?><invalid>not a device</invalid>"#;
        assert!(DeviceDescription::from_xml(wrong_root).is_err());
    }

    #[test]
    fn test_is_sonos_device_by_device_type() {
        let xml = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
  <device>
    <deviceType>urn:schemas-upnp-org:device:ZonePlayer:1</deviceType>
    <friendlyName>Test Device</friendlyName>
    <manufacturer>Other Manufacturer</manufacturer>
    <modelName>Test Model</modelName>
    <UDN>uuid:TEST123</UDN>
  </device>
</root>"#;

        let device = DeviceDescription::from_xml(xml).unwrap();
        assert!(device.is_sonos_device());
    }

    #[test]
    fn test_to_device_with_missing_room_name() {
        let xml = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
  <device>
    <deviceType>urn:schemas-upnp-org:device:ZonePlayer:1</deviceType>
    <friendlyName>Bedroom</friendlyName>
    <manufacturer>Sonos, Inc.</manufacturer>
    <modelName>Sonos One</modelName>
    <UDN>uuid:RINCON_XYZ789</UDN>
  </device>
</root>"#;

        let device_desc = DeviceDescription::from_xml(xml).unwrap();
        let device = device_desc.to_device("192.168.1.100".to_string());

        assert_eq!(device.room_name, "Unknown");
    }
}
