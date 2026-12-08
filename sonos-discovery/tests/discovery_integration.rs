//! Live-network discovery tests.
//!
//! These run against whatever Sonos devices are on the local network. With none
//! present (CI) they find nothing and pass; with devices present they check that
//! every reported device is a well-formed, deduplicated Sonos speaker.

use sonos_discovery::{get_iter_with_timeout, get_with_timeout, Device, DeviceEvent};
use std::collections::HashSet;
use std::time::Duration;

fn assert_well_formed(device: &Device) {
    assert!(
        device.id.starts_with("uuid:RINCON_"),
        "not a Sonos UDN: {}",
        device.id
    );
    assert!(!device.name.is_empty(), "Device name should not be empty");
    assert!(
        !device.ip_address.is_empty(),
        "Device IP should not be empty"
    );
    assert!(
        !device.model_name.is_empty(),
        "Device model should not be empty"
    );
    assert_eq!(device.port, 1400);
}

#[test]
fn test_iterator_yields_well_formed_unique_devices() {
    // Sonos devices answer SSDP several times; each must be reported once.
    let mut device_ids = HashSet::new();
    let mut device_ips = HashSet::new();

    for DeviceEvent::Found(device) in get_iter_with_timeout(Duration::from_secs(2)) {
        assert_well_formed(&device);
        assert!(
            device_ids.insert(device.id.clone()),
            "Device ID {} was reported multiple times",
            device.id
        );
        assert!(
            device_ips.insert(device.ip_address.clone()),
            "Device IP {} was reported multiple times",
            device.ip_address
        );
    }
}

#[test]
fn test_get_with_timeout_yields_well_formed_devices() {
    for device in get_with_timeout(Duration::from_secs(2)) {
        assert_well_formed(&device);
    }
}
