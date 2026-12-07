//! Minimal example demonstrating sonos-state sync-first API
//!
//! This example shows:
//! 1. Creating a StateManager (sync)
//! 2. Adding devices
//! 3. Getting property values
//! 4. Watching for changes via blocking iteration
//!
//! This drives `StateManager` and `SonosEventManager` by hand, which is what
//! `sonos-sdk` does internally. Applications should use the SDK's
//! `Speaker`/`Group` handles instead.

use sonos_event_manager::SonosEventManager;
use sonos_state::property::SonosProperty;
use sonos_state::{
    GroupId, GroupInfo, GroupVolume, Property, PropertyChange, SpeakerId, StateManager, Topology,
    Volume,
};
use std::sync::Arc;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("1. Initializing StateManager with event manager...");
    let event_manager = Arc::new(SonosEventManager::new()?);
    let manager = StateManager::new()?;
    manager.set_event_manager(Arc::clone(&event_manager))?;
    println!("  StateManager initialized");

    println!("2. Discovering devices...");
    let devices = sonos_discovery::get();
    if devices.is_empty() {
        println!("  No Sonos devices found on network");
        return Err("No Sonos devices found".into());
    }
    println!("  Found {} devices", devices.len());

    println!("3. Adding devices to StateManager...");
    manager.add_devices(devices.clone())?;
    println!("  Devices added successfully");

    // Initialize topology so group events can route (speaker → group mapping)
    // In a real app, topology comes from ZoneGroupTopology events.
    // Here we create a simple one-speaker-per-group topology.
    let groups: Vec<GroupInfo> = devices
        .iter()
        .map(|d| {
            let sid = SpeakerId::new(&d.id);
            GroupInfo::new(GroupId::new(format!("{}:1", d.id)), sid.clone(), vec![sid])
        })
        .collect();
    let topology = Topology::new(manager.speaker_infos(), groups);
    manager.initialize(topology);
    println!("  Topology initialized");

    let speaker_id = SpeakerId::new(&devices[0].id);
    let speaker_ip: std::net::IpAddr = devices[0].ip_address.parse()?;
    println!("Using speaker: {} ({})", devices[0].name, speaker_ip);

    println!("\n4. Getting current values (from cache)...");
    if let Some(vol) = manager.get_property::<Volume>(&speaker_id) {
        println!("  Current volume: {}%", vol.0);
    } else {
        println!("  No volume data available yet (cache empty)");
    }

    println!("\n5. Setting up property watches + UPnP subscriptions...");

    // Each guard marks the (speaker, property) pair as watched and holds the
    // service's UPnP subscription open until it is dropped.
    let _volume_watch =
        event_manager.acquire_watch(&speaker_id, Volume::KEY, speaker_ip, Volume::SERVICE)?;
    println!("  Watching speaker volume (RenderingControl)");

    let _group_volume_watch = event_manager.acquire_watch(
        &speaker_id,
        GroupVolume::KEY,
        speaker_ip,
        GroupVolume::SERVICE,
    )?;
    println!("  Watching group volume (GroupRenderingControl)");

    println!("  (Change volume within 30s to see events)");

    println!("\n6. Listening for change events...");
    let iter = manager.iter();
    let mut event_count = 0;

    // Listen for events with timeout
    for event in iter.timeout_iter(Duration::from_secs(30)) {
        event_count += 1;
        println!(
            "  [{}] Property '{}' changed on {} (service: {:?})",
            event_count,
            event.property_key(),
            event.speaker_id,
            event.service()
        );

        // The new value rides along on the event — no store re-read, so a
        // burst of queued events shows every value rather than the latest one
        // repeated.
        match &event.change {
            PropertyChange::Volume(v) => println!("       New speaker volume: {}%", v.0),
            PropertyChange::GroupVolume(v) => println!("       New group volume: {}%", v.0),
            other => println!("       (unhandled property: {})", other.key()),
        }

        // Stop after 10 events or continue listening
        if event_count >= 10 {
            println!("  Received 10 events, stopping");
            break;
        }
    }

    if event_count > 0 {
        println!("\n  Received {event_count} change event(s)");
    } else {
        println!("\n  No state changes detected within timeout");
    }

    println!("\nExample completed!");
    Ok(())
}
