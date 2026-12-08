//! Manual tool that prints the device description XML of every Sonos device on
//! the network, for saving as a fixture under `tests/fixtures/`.
//!
//! Run with:
//! `cargo test -p sonos-sdk-discovery --test capture_fixtures -- --nocapture --ignored`

use sonos_discovery::{get_iter_with_timeout, DeviceEvent};
use std::time::Duration;

#[test]
#[ignore = "needs Sonos devices on the network; prints fixtures for manual capture"]
fn capture_real_device_data() {
    let mut device_count = 0;

    for DeviceEvent::Found(device) in get_iter_with_timeout(Duration::from_secs(3)) {
        device_count += 1;
        println!(
            "--- {} ({}) at {} ---",
            device.name, device.model_name, device.ip_address
        );

        let url = format!(
            "http://{}:{}/xml/device_description.xml",
            device.ip_address, device.port
        );
        let xml = ureq::get(&url)
            .call()
            .and_then(|mut response| response.body_mut().read_to_string());
        match xml {
            Ok(xml) => {
                let model_slug = device
                    .model_name
                    .to_lowercase()
                    .replace(' ', "_")
                    .replace(':', "");
                println!("{xml}");
                println!("Save to: sonos-discovery/tests/fixtures/sonos_{model_slug}_device.xml\n");
            }
            Err(e) => println!("Failed to fetch {url}: {e}\n"),
        }
    }

    println!("Devices captured: {device_count}");
}
