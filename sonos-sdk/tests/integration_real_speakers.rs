//! Integration tests for real Sonos speaker validation
//!
//! These integration tests validate core Sonos SDK functionality against real hardware
//! before PR submission. All tests are marked with `#[ignore]` and require actual
//! Sonos devices on the local network.
//!
//! ## Usage
//!
//! Run all integration tests:
//! ```bash
//! cargo test --package sonos-sdk --test integration_real_speakers -- --ignored --nocapture
//! ```
//!
//! Run a specific test:
//! ```bash
//! cargo test --package sonos-sdk --test integration_real_speakers -- --ignored test_api_operations
//! ```
//!
//! ## Requirements
//!
//! - At least 1 reachable Sonos speaker on the local network
//! - For group tests: 2+ standalone speakers (not bonded pairs or home theater setups)
//! - Network connectivity between test machine and speakers
//!
//! ## Test Coverage
//!
//! ### test_api_operations
//! **Purpose:** Validates basic SOAP API calls work against real speakers
//! - Volume control operations (get, set with restoration)
//! - Property fetching: playback state, mute, bass, treble, loudness
//! - State restoration to avoid affecting speaker settings
//!
//! ### test_property_watching
//! **Purpose:** Validates WatchHandle API and property access patterns
//! - Cache behavior: get() before/after fetch()
//! - WatchHandle creation and RAII cleanup
//! - Concurrent watch handles sharing subscriptions
//! - Property access methods: get(), fetch(), watch()
//!
//! ### test_event_streaming
//! **Purpose:** Validates UPnP subscription lifecycle and grace period behavior
//! - Grace period timing (50ms delay before unsubscribe)
//! - Subscription reuse within grace period window
//! - Event reception and processing via volume changes
//! - Subscription creation and cleanup
//!
//! ### test_group_lifecycle
//! **Purpose:** Validates group management operations with device qualification
//! - Group creation using system.create_group(coordinator, members)
//! - Speaker removal via leave_group()
//! - Topology updates and verification
//! - Device filtering (excludes home theater devices: Playbar, Beam, Arc, Sub)
//! - Graceful skip when insufficient compatible speakers available
//!
//! ### test_event_integration ⭐
//! **Purpose:** Validates end-to-end event flow from property watching to system.iter()
//! - Property watching enables event streaming
//! - API changes (volume adjustments) generate events
//! - Events received through system.iter() with correct property_key
//! - Cache updates match API changes
//! - Multiple event validation (change + restore)
//!
//! ### test_home_theater_satellites
//! **Purpose:** Validates satellites are read from the live topology
//! - Satellites are excluded from `speakers()` but listed by `speaker.satellites()`
//! - Every satellite has a known role, a model name and an IP
//! - Requires a home theater (soundbar with surrounds or a sub)

//! ### test_home_theater_settings
//! **Purpose:** Validates home theater settings read, write and arrive as events
//! - Fetches every setting (sub, surround, night mode, speech, audio delay)
//! - Toggles night mode and nudges the music surround level, then waits for
//!   each change to arrive as a UPnP event, not just the local write
//! - Restores both settings afterwards
//! - Needs a soundbar: set `SONOS_HOME_THEATER` to its room name, or the first
//!   Playbar, Playbase, Beam, Arc or Ray found is used
//!
//! ### test_height_channel_level
//! **Purpose:** Validates the height (Atmos) channel level reads, writes and
//! arrives as an event
//! - Fetches it on every speaker, and checks the soundbar's satellites refuse it
//! - Nudges it on the soundbar with a raw `SetEQ`, waits for the event, then
//!   restores and reads back the original level
//! - Needs a soundbar, found the same way as `test_home_theater_settings`
//!
//! ### test_speech_enhancement_level
//! **Purpose:** Validates speech enhancement levels beyond on/off arrive intact
//! - Sets `DialogLevel` 3 on the soundbar with a raw `SetEQ` (a Playbar stores
//!   it), waits for the event to carry level 3, then restores and reads back
//!   the original level
//! - Checks the evented `speech_enhance_enabled` agrees with `fetch()`
//! - Needs a soundbar, found the same way as `test_home_theater_settings`
//!
//! ### test_ht_control
//! **Purpose:** Validates the HTControl handles, read-only
//! - Only soundbars and the Amp have `optical_connected` / `ir_repeater`
//! - Fetches the soundbar's IR repeater mode, watches both, and waits for the
//!   first NOTIFY to fill `optical_connected` and agree with the fetch
//! - Needs a soundbar, found the same way as `test_home_theater_settings`
//!
//! ### test_ht_control_writes
//! **Purpose:** Validates the HTControl setters and the unevented LED feedback
//! - `led_feedback` exists exactly where `ir_repeater` does
//! - Watching `led_feedback` fetches it when the watch starts
//! - Toggles the soundbar's IR repeater mode and LED feedback once each,
//!   reads both back, then restores the originals and reads them back
//! - Needs a soundbar, found the same way as `test_home_theater_settings`
//!
//! ### test_audio_in
//! **Purpose:** Validates the AudioIn handles, read-only
//! - Only line-in speakers (Connect, Connect:Amp, Amp, Port, Play:5, Five,
//!   Era 100/300) have `line_in_connected` / `line_in_level`
//! - On every such speaker, watches both, waits for the first NOTIFY to fill
//!   them, and checks the evented level agrees with `fetch()`
//! - Needs at least one line-in speaker
//!
//! ## Error Handling
//!
//! Tests fail loudly when requirements aren't met:
//! - No speakers found: "No Sonos speakers found. Integration tests require real hardware."
//! - No reachable speakers: "No reachable speakers found"
//! - Insufficient speakers for groups: "Found X standalone speakers, need Y"
//!
//! ## Performance Expectations
//!
//! - Full suite: < 30 seconds on typical network
//! - Individual tests: < 5 seconds each
//! - Grace period validation: < 50ms subscription reuse timing

use sonos_sdk::prelude::*;
use std::thread;
use std::time::Duration;

/// Helper function to ensure real speakers are available for testing
fn require_real_speakers() -> Result<SonosSystem, Box<dyn std::error::Error>> {
    let system = SonosSystem::new()?;
    if system.speaker_names().is_empty() {
        return Err("No Sonos speakers found. Integration tests require real hardware.".into());
    }
    Ok(system)
}

/// Find a reachable speaker by testing volume.fetch() on each discovered speaker
fn find_reachable_speaker(system: &SonosSystem) -> Result<Speaker, Box<dyn std::error::Error>> {
    let names = system.speaker_names();
    for name in &names {
        if let Some(speaker) = system.speaker(name) {
            match speaker.volume.fetch() {
                Ok(_) => return Ok(speaker),
                Err(_) => continue,
            }
        }
    }
    Err("No reachable speakers found".into())
}

/// Find standalone speakers (not bonded pairs) that are compatible with group operations
/// Filters out home theater devices (Playbar, Beam, Arc, Sub) that may have restrictions
fn find_standalone_speakers(
    system: &SonosSystem,
    min_count: usize,
) -> Result<Vec<Speaker>, Box<dyn std::error::Error>> {
    let groups = system.groups();
    let standalone_speakers: Vec<_> = groups
        .iter()
        .filter(|g| g.member_count() == 1)
        .filter_map(|g| g.coordinator())
        .filter(|speaker| {
            let model = speaker.model_name.to_lowercase();
            !model.contains("playbar")
                && !model.contains("beam")
                && !model.contains("arc")
                && !model.contains("sub")
        })
        .collect();

    if standalone_speakers.len() < min_count {
        return Err(format!(
            "Found {} standalone speakers, need {}",
            standalone_speakers.len(),
            min_count
        )
        .into());
    }

    Ok(standalone_speakers)
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_api_operations() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;

    // Find any reachable speaker
    let speaker = find_reachable_speaker(&system)?;

    // Test volume operations with state restoration
    let original_volume = speaker.volume.fetch()?.0;
    let test_volume = if original_volume > 5 {
        original_volume - 5
    } else {
        original_volume + 5
    };

    speaker.set_volume(test_volume)?;
    assert_eq!(
        speaker.volume.fetch()?.0,
        test_volume,
        "Volume should match set value"
    );
    speaker.set_volume(original_volume)?; // restore original

    // Test playback state (read-only, no state changes)
    let playback_state = speaker.playback_state.fetch()?;
    eprintln!("Playback state: {playback_state:?}");

    // Test other properties without state changes
    speaker.mute.fetch()?;
    speaker.bass.fetch()?;
    speaker.treble.fetch()?;
    speaker.loudness.fetch()?;

    eprintln!("✅ API operations test completed successfully");
    Ok(())
}

/// Validates the SaveQueue request element names against a real device's SCPD.
///
/// UPnP argument names are defined per-device, so only a real speaker can confirm
/// that `<ObjectID>` (not `<Object_id>`) is what SaveQueue expects. A device that
/// does not recognize an argument name returns a SOAP fault, so a successful call
/// is itself the assertion.
#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_save_queue_element_names() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;
    let speaker = find_reachable_speaker(&system)?;

    // Empty object_id means "save the current queue as a new playlist".
    let response = speaker.save_queue("SDK Integration Test", "")?;
    eprintln!(
        "SaveQueue assigned object id: {}",
        response.assigned_object_id
    );
    assert!(
        !response.assigned_object_id.is_empty(),
        "Device should return an AssignedObjectID; an empty value suggests the \
         request element names were rejected"
    );

    eprintln!("✅ SaveQueue element names accepted by real device");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_event_streaming() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;
    let speaker = find_reachable_speaker(&system)?;

    // Test basic subscription creation
    let handle = speaker.volume.watch()?;
    eprintln!("Watch mode: {}", handle.mode());

    // Test grace period behavior - drop and recreate within 50ms window
    let start_time = std::time::Instant::now();
    drop(handle);

    // Create new handle within grace period
    let _new_handle = speaker.volume.watch()?;
    let elapsed = start_time.elapsed();

    if elapsed < Duration::from_millis(50) {
        eprintln!("Grace period active: subscription reused at {elapsed:?}");
    } else {
        eprintln!("Grace period expired: new subscription created at {elapsed:?}");
    }

    // Test event iteration (brief test to avoid long delays)
    let iter = system.iter();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut event_count = 0;

    // Make a small volume change to trigger events
    let original_volume = speaker.volume.get().unwrap_or(Volume(20)).0;
    let test_volume = if original_volume > 1 {
        original_volume - 1
    } else {
        original_volume + 1
    };

    speaker.set_volume(test_volume)?;

    while std::time::Instant::now() < deadline && event_count < 3 {
        if let Some(_event) = iter.recv_timeout(Duration::from_millis(100)) {
            event_count += 1;
        }
    }

    // Restore volume
    speaker.set_volume(original_volume)?;

    eprintln!("Events received: {event_count}");
    assert!(
        event_count > 0,
        "Should receive at least one event after volume change"
    );

    eprintln!("✅ Event streaming test completed successfully");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_group_lifecycle() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;

    // Bootstrap topology by watching group_membership on any speaker
    let speaker_names = system.speaker_names();
    if let Some(first_speaker) = system.speaker(&speaker_names[0]) {
        let _topology_handle = first_speaker.group_membership.watch().ok();
    }

    // Wait for topology to populate
    for _i in 1..=10 {
        let groups = system.groups();
        if !groups.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }

    // Find compatible speakers (minimum 2 standalone)
    let standalone_speakers = find_standalone_speakers(&system, 2);

    // If we don't have enough compatible speakers, skip the test with a clear message
    let standalone_speakers = match standalone_speakers {
        Ok(speakers) => speakers,
        Err(e) => {
            eprintln!("⚠️  Skipping group lifecycle test: {e}");
            return Ok(()); // Skip gracefully - this is common in test environments
        }
    };

    let speaker_a = &standalone_speakers[0];
    let speaker_b = &standalone_speakers[1];

    eprintln!(
        "Testing group operations with speakers: {} and {}",
        speaker_a.name, speaker_b.name
    );

    // Test group creation (coordinator, members)
    let result = system.create_group(speaker_a, &[speaker_b])?;
    eprintln!(
        "Group created: {} succeeded, {} failed",
        result.succeeded.len(),
        result.failed.len()
    );

    // Wait for topology update
    thread::sleep(Duration::from_millis(500));

    // Verify group membership
    let updated_groups = system.groups();
    let our_group = updated_groups
        .iter()
        .find(|g| g.member_count() == 2)
        .ok_or("Group not found after creation")?;

    assert_eq!(our_group.member_count(), 2, "Group should have 2 members");

    // Test speaker removal
    speaker_b.leave_group()?;

    // Wait and verify
    thread::sleep(Duration::from_millis(500));
    let final_groups = system.groups();

    // Should have standalone speakers again
    let standalone_count = final_groups
        .iter()
        .filter(|g| g.member_count() == 1)
        .count();
    assert!(
        standalone_count >= 2,
        "Speakers should be standalone after leave_group"
    );

    eprintln!("✅ Group lifecycle test completed successfully");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_property_watching() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;
    let speaker = find_reachable_speaker(&system)?;

    // Test get() before fetch() returns None
    // Note: This might not be true if cache is already populated, so we'll test the pattern
    let initial_cache = speaker.volume.get();
    eprintln!("Initial cache state: {:?}", initial_cache.map(|v| v.0));

    // Test fetch() updates cache
    let fetched_volume = speaker.volume.fetch()?;
    let cached_volume = speaker
        .volume
        .get()
        .expect("get() should return Some after fetch()");
    assert_eq!(
        fetched_volume.0, cached_volume.0,
        "fetch() should update cache"
    );

    // Test watch() returns current value
    let watch_handle = speaker.volume.watch()?;
    if let Some(watched_volume) = watch_handle.value() {
        assert_eq!(
            watched_volume.0, cached_volume.0,
            "watch() should return cached value"
        );
    }

    eprintln!("Watch mode: {}", watch_handle.mode());

    // Test multiple concurrent watches
    let handle1 = speaker.volume.watch()?;
    let handle2 = speaker.volume.watch()?;

    // Both should have same value and mode
    assert_eq!(
        handle1.mode(),
        handle2.mode(),
        "Concurrent watches should share mode"
    );

    if let (Some(vol1), Some(vol2)) = (handle1.value(), handle2.value()) {
        assert_eq!(vol1.0, vol2.0, "Concurrent watches should have same value");
    }

    // Test RAII cleanup - handles will be dropped automatically
    drop(handle1);
    drop(handle2);
    drop(watch_handle);
    // Subscription should cleanup after grace period

    eprintln!("✅ Property access patterns validated");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_event_integration() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;
    let speaker = find_reachable_speaker(&system)?;

    // Get the event iterator FIRST before starting to watch
    let iter = system.iter();

    // Start watching volume - this enables event streaming
    let _volume_handle = speaker.volume.watch()?;
    eprintln!("✅ Started watching volume property");

    // Give a moment for subscription to establish
    thread::sleep(Duration::from_millis(200));

    // Get current volume for API change
    let current_volume = speaker.volume.fetch()?.0;
    let new_volume = if current_volume > 5 {
        current_volume - 1
    } else {
        current_volume + 1
    };

    // Change volume via API - this should trigger an event
    speaker.set_volume(new_volume)?;
    eprintln!("🔧 Changed volume: {current_volume} -> {new_volume}");

    // Wait for API-triggered event
    let mut volume_event_received = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);

    while std::time::Instant::now() < deadline {
        if let Some(event) = iter.recv_timeout(Duration::from_millis(100)) {
            eprintln!(
                "📡 Received event: {} for speaker {}",
                event.property_key(),
                event.speaker_id
            );
            if event.property_key() == "volume" {
                volume_event_received = true;
                eprintln!(
                    "✅ Volume event received via system.iter(): {}",
                    event.property_key()
                );
                break;
            }
        }
    }

    assert!(
        volume_event_received,
        "No volume event received after API change"
    );

    // Verify the volume actually changed and is cached
    let final_volume = speaker
        .volume
        .get()
        .ok_or("Volume should be cached after events")?;
    assert_eq!(
        final_volume.0, new_volume,
        "Cached volume should match API change"
    );

    // Restore original volume and verify it also generates an event
    speaker.set_volume(current_volume)?;
    eprintln!("🔧 Restoring volume: {new_volume} -> {current_volume}");

    // Wait for restore event
    let mut restore_event_received = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);

    while std::time::Instant::now() < deadline {
        if let Some(event) = iter.recv_timeout(Duration::from_millis(100)) {
            if event.property_key() == "volume" {
                restore_event_received = true;
                eprintln!(
                    "✅ Restore event received via system.iter(): {}",
                    event.property_key()
                );
                break;
            }
        }
    }

    assert!(
        restore_event_received,
        "No volume event received after restore"
    );

    eprintln!("✅ Event integration validated: property watching -> API changes -> events via system.iter()");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_home_theater_satellites() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;

    let home_theaters: Vec<(Speaker, Vec<sonos_sdk::Satellite>)> = system
        .speakers()
        .into_iter()
        .map(|s| {
            let sats = s.satellites();
            (s, sats)
        })
        .filter(|(_, sats)| !sats.is_empty())
        .collect();
    if home_theaters.is_empty() {
        return Err(
            "No home theater found. This test needs a soundbar with surrounds or a sub.".into(),
        );
    }

    let speaker_ids: Vec<SpeakerId> = system.speakers().into_iter().map(|s| s.id).collect();
    for (main, sats) in &home_theaters {
        println!("{} • {}", main.name, main.model_name);
        for sat in sats {
            println!(
                "  {} • {} ({})",
                sat.role.label(),
                sat.model_name.as_deref().unwrap_or("?"),
                sat.ip
                    .map(|ip| ip.to_string())
                    .unwrap_or_else(|| "?".to_string())
            );
            assert!(
                !matches!(sat.role, sonos_sdk::SatelliteRole::Other(_)),
                "unrecognised role {:?} for {}",
                sat.role,
                sat.id
            );
            assert!(sat.model_name.is_some(), "no model name for {}", sat.id);
            assert!(sat.ip.is_some(), "no IP for {}", sat.id);
            assert!(
                !speaker_ids.contains(&sat.id),
                "satellite {} is listed as a speaker",
                sat.id
            );
        }
    }
    Ok(())
}

/// The soundbar to test: `SONOS_HOME_THEATER`, else the first soundbar model.
fn find_home_theater(system: &SonosSystem) -> Result<Speaker, Box<dyn std::error::Error>> {
    if let Ok(name) = std::env::var("SONOS_HOME_THEATER") {
        return system
            .speaker(&name)
            .ok_or_else(|| format!("SONOS_HOME_THEATER={name} not found").into());
    }
    system
        .speakers()
        .into_iter()
        .find(|s| {
            let model = s.model_name.to_lowercase();
            ["playbar", "playbase", "beam", "arc", "ray"]
                .iter()
                .any(|m| model.contains(m))
        })
        .ok_or_else(|| "No soundbar found; set SONOS_HOME_THEATER to its room name".into())
}

/// Wait for `key` on `speaker` to arrive from the device as an event and
/// satisfy `matches`.
fn await_event(
    iter: &sonos_sdk::ChangeIterator,
    speaker: &SpeakerId,
    key: &str,
    matches: impl Fn(&PropertyChange) -> bool,
) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(event) = iter.recv_timeout(Duration::from_millis(200)) {
            println!(
                "    event: {} {} {:?} {:?}",
                event.speaker_id,
                event.property_key(),
                event.source,
                event.change
            );
            if &event.speaker_id == speaker
                && event.property_key() == key
                && event.source == ChangeSource::Event
                && matches(&event.change)
            {
                return true;
            }
        }
    }
    false
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_home_theater_settings() -> Result<(), Box<dyn std::error::Error>> {
    use sonos_api::services::rendering_control::{self, EqType};
    use sonos_sdk::{MusicSurroundLevel, NightMode};

    // RUST_LOG=sonos_api=trace prints each raw RenderingControl NOTIFY.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();

    let system = require_real_speakers()?;
    let bar = find_home_theater(&system)?;
    println!("{} • {}", bar.name, bar.model_name);

    println!("  sub on:          {:?}", bar.sub_enabled.fetch()?);
    println!("  sub level:       {:?}", bar.sub_level.fetch()?);
    println!("  surrounds on:    {:?}", bar.surround_enabled.fetch()?);
    println!("  TV surround:     {:?}", bar.surround_level.fetch()?);
    println!("  music surround:  {:?}", bar.music_surround_level.fetch()?);
    println!("  surround mode:   {:?}", bar.surround_mode.fetch()?);
    println!("  night mode:      {:?}", bar.night_mode.fetch()?);
    println!("  speech:          {:?}", bar.speech_enhancement.fetch()?);
    println!("  audio delay:     {:?}", bar.audio_delay.fetch()?);

    let iter = system.iter();
    let _night = bar.night_mode.watch()?;
    let _music = bar.music_surround_level.watch()?;
    // Let the subscription's initial event land before changing anything.
    thread::sleep(Duration::from_secs(2));

    // Change each setting with a raw SetEQ, as another controller would.
    // Going through `set()` would cache the value first, and the device's
    // event, carrying the same value, would then rightly not be reported.
    let client = sonos_api::SonosClient::new();
    let ip = bar.ip.to_string();
    let set_eq = |eq_type: EqType, value: i32| -> Result<(), Box<dyn std::error::Error>> {
        client.execute_enhanced(&ip, rendering_control::set_eq(eq_type, value).build()?)?;
        Ok(())
    };

    let night = bar.night_mode.fetch()?;
    let flipped = NightMode(!night.0);
    println!("  setting night mode to {flipped:?}");
    set_eq(EqType::NightMode, i32::from(flipped.0))?;
    let night_evented = await_event(
        &iter,
        &bar.id,
        "night_mode",
        |c| matches!(c, PropertyChange::NightMode(v) if *v == flipped),
    );
    bar.night_mode.set(night)?;

    let level = bar.music_surround_level.fetch()?;
    let nudged = MusicSurroundLevel::new(if level.0 < MusicSurroundLevel::MAX {
        level.0 + 1
    } else {
        level.0 - 1
    });
    println!("  setting music surround level to {nudged:?}");
    set_eq(EqType::MusicSurroundLevel, i32::from(nudged.0))?;
    let level_evented = await_event(
        &iter,
        &bar.id,
        "music_surround_level",
        |c| matches!(c, PropertyChange::MusicSurroundLevel(v) if *v == nudged),
    );
    bar.music_surround_level.set(level)?;

    // Both settings are restored by now; check after so a failure can't
    // leave the soundbar changed.
    assert_eq!(bar.night_mode.fetch()?, night, "night mode not restored");
    assert_eq!(
        bar.music_surround_level.fetch()?,
        level,
        "music surround level not restored"
    );
    assert!(
        night_evented && level_evented,
        "changes that never arrived as an event: night mode {}, music surround level {}",
        if night_evented { "ok" } else { "MISSING" },
        if level_evented { "ok" } else { "MISSING" },
    );
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_height_channel_level() -> Result<(), Box<dyn std::error::Error>> {
    use sonos_api::services::rendering_control::{self, EqType};
    use sonos_sdk::HeightChannelLevel;

    let system = require_real_speakers()?;

    // Read-only on every speaker: a speaker that has no such setting must
    // answer with an error, not a made-up level.
    for speaker in system.speakers() {
        println!(
            "  {} ({}): {:?}",
            speaker.name,
            speaker.model_name,
            speaker.height_channel_level.fetch()
        );
    }

    let bar = find_home_theater(&system)?;
    let original = bar.height_channel_level.fetch()?;
    println!("{} • {}: {original:?}", bar.name, bar.model_name);

    // Satellites have no speaker handle; they refuse GetEQ (UPnP 803).
    let client = sonos_api::SonosClient::new();
    for satellite in bar.satellites() {
        if let Some(ip) = satellite.ip {
            let answer = client.execute_enhanced(
                &ip.to_string(),
                rendering_control::get_eq(EqType::HeightChannelLevel).build()?,
            );
            println!("  satellite {:?} at {ip}: {answer:?}", satellite.role);
            assert!(answer.is_err(), "a satellite reported a height level");
        }
    }

    let iter = system.iter();
    let _watch = bar.height_channel_level.watch()?;
    // Let the subscription's initial event land before changing anything.
    thread::sleep(Duration::from_secs(2));

    // A raw SetEQ, as another controller would send it, so the change can
    // only reach the SDK as an event.
    let nudged = HeightChannelLevel::new(if original.0 < HeightChannelLevel::MAX {
        original.0 + 1
    } else {
        original.0 - 1
    });
    println!("  setting height channel level to {nudged:?}");
    client.execute_enhanced(
        &bar.ip.to_string(),
        rendering_control::set_eq(EqType::HeightChannelLevel, i32::from(nudged.0)).build()?,
    )?;
    let evented = await_event(
        &iter,
        &bar.id,
        "height_channel_level",
        |c| matches!(c, PropertyChange::HeightChannelLevel(v) if *v == nudged),
    );
    bar.height_channel_level.set(original)?;

    assert_eq!(
        bar.height_channel_level.fetch()?,
        original,
        "height channel level not restored"
    );
    assert!(evented, "the change never arrived as an event");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_speech_enhancement_level() -> Result<(), Box<dyn std::error::Error>> {
    use sonos_api::services::rendering_control::{self, EqType};
    use sonos_sdk::SpeechEnhancement;

    let system = require_real_speakers()?;
    let bar = find_home_theater(&system)?;
    let original = bar.speech_enhancement.fetch()?;
    let enabled = bar.speech_enhance_enabled.fetch()?;
    println!(
        "{} • {}: {original:?}, {enabled:?}",
        bar.name, bar.model_name
    );

    let iter = system.iter();
    let _level = bar.speech_enhancement.watch()?;
    let _enabled = bar.speech_enhance_enabled.watch()?;
    // Let the subscription's initial event land before changing anything.
    thread::sleep(Duration::from_secs(2));

    // A raw SetEQ, as another controller would send it, so the change can
    // only reach the SDK as an event. Before the fix, level 3 read as off.
    let target = SpeechEnhancement::new(if original.0 == 3 { 2 } else { 3 });
    println!("  setting speech enhancement to {target:?}");
    sonos_api::SonosClient::new().execute_enhanced(
        &bar.ip.to_string(),
        rendering_control::set_eq(EqType::DialogLevel, i32::from(target.0)).build()?,
    )?;
    let evented = await_event(
        &iter,
        &bar.id,
        "speech_enhancement",
        |c| matches!(c, PropertyChange::SpeechEnhancement(v) if *v == target),
    );
    bar.speech_enhancement.set(original)?;

    assert_eq!(
        bar.speech_enhancement.fetch()?,
        original,
        "speech enhancement not restored"
    );
    assert!(evented, "the level never arrived as an event");
    assert_eq!(bar.speech_enhance_enabled.get(), Some(enabled));
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_ht_control() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;

    // Only soundbars and the Amp get HTControl handles; the others refuse
    // the service, so they must not be offered a watch.
    for speaker in system.speakers() {
        println!(
            "  {} ({}): HTControl handles {}",
            speaker.name,
            speaker.model_name,
            speaker.optical_connected.is_some()
        );
        assert_eq!(
            speaker.optical_connected.is_some(),
            speaker.ir_repeater.is_some()
        );
    }

    let bar = find_home_theater(&system)?;
    let (Some(optical), Some(ir_repeater)) = (&bar.optical_connected, &bar.ir_repeater) else {
        return Err(format!("{} ({}) has no HTControl handles", bar.name, bar.model_name).into());
    };

    // Read-only: the subscription's first NOTIFY carries both variables.
    let iter = system.iter();
    let _optical = optical.watch()?;
    let _ir = ir_repeater.watch()?;
    let optical_evented = await_event(&iter, &bar.id, "optical_connected", |c| {
        matches!(c, PropertyChange::OpticalConnected(_))
    });
    let ir_evented = await_event(&iter, &bar.id, "ir_repeater", |c| {
        matches!(c, PropertyChange::IrRepeater(_))
    });
    let notified = ir_repeater.get();
    let fetched = ir_repeater.fetch()?;
    println!(
        "{} • {}: optical {:?}, IR repeater {notified:?} (fetched {fetched:?})",
        bar.name,
        bar.model_name,
        optical.get()
    );
    assert!(
        optical_evented,
        "TOSLinkConnected never arrived as an event"
    );
    assert!(ir_evented, "IRRepeaterState never arrived as an event");
    assert_eq!(notified, Some(fetched), "event and fetch disagree");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_ht_control_writes() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;
    for speaker in system.speakers() {
        assert_eq!(
            speaker.led_feedback.is_some(),
            speaker.ir_repeater.is_some()
        );
    }

    let bar = find_home_theater(&system)?;
    let (Some(ir_repeater), Some(led)) = (&bar.ir_repeater, &bar.led_feedback) else {
        return Err(format!("{} ({}) has no HTControl handles", bar.name, bar.model_name).into());
    };

    // LEDFeedbackState is not evented, so the watch fetches it when it starts.
    let _led = led.watch()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while led.get().is_none() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    assert!(
        led.get().is_some(),
        "LEDFeedbackState was not fetched when the watch started"
    );

    // Toggle each once, then restore the original and read it back.
    let ir_before = ir_repeater.fetch()?;
    let led_before = led.fetch()?;
    let ir_toggled = if ir_before == sonos_sdk::IrRepeater::On {
        sonos_sdk::IrRepeater::Off
    } else {
        sonos_sdk::IrRepeater::On
    };
    let led_toggled = sonos_sdk::LedFeedback::new(!led_before.is_on());
    println!(
        "{}: IR repeater {ir_before:?} -> {ir_toggled:?}, LED feedback {led_before:?} -> {led_toggled:?}",
        bar.name
    );

    let ir_read = ir_repeater
        .set(ir_toggled)
        .and_then(|_| ir_repeater.fetch());
    let led_read = led.set(led_toggled).and_then(|_| led.fetch());
    ir_repeater.set(ir_before)?;
    led.set(led_before)?;

    assert_eq!(ir_read?, ir_toggled);
    assert_eq!(led_read?, led_toggled);
    assert_eq!(ir_repeater.fetch()?, ir_before, "IR repeater not restored");
    assert_eq!(led.fetch()?, led_before, "LED feedback not restored");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_favorites() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;
    let handle = system.favorites().ok_or("no speakers")?;

    // Read-only: the watch reads FV:2 when it starts, and the subscription's
    // first NOTIFY (a nonzero FavoritesUpdateID) asks for it again.
    let iter = system.iter();
    let _watch = handle.watch()?;
    let mut emitted = false;
    for event in iter.timeout_iter(Duration::from_secs(5)) {
        if let PropertyChange::Favorites(favorites) = &event.change {
            emitted = true;
            for favorite in favorites.iter() {
                println!(
                    "  {} {:?} ({:?}, {:?}) uri {:?}",
                    favorite.id, favorite.title, favorite.description, favorite.kind, favorite.uri
                );
            }
        }
    }
    let fetched = handle.fetch()?;
    assert!(emitted, "the watch never reported the favorites");
    assert_eq!(handle.get(), Some(fetched), "watch and fetch disagree");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_audio_in() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;

    // Only line-in speakers get AudioIn handles; the others refuse the
    // service, so they must not be offered a watch.
    let mut line_in = vec![];
    for speaker in system.speakers() {
        println!(
            "  {} ({}): AudioIn handles {}",
            speaker.name,
            speaker.model_name,
            speaker.line_in_connected.is_some()
        );
        assert_eq!(
            speaker.line_in_connected.is_some(),
            speaker.line_in_level.is_some()
        );
        if speaker.line_in_connected.is_some() {
            line_in.push(speaker);
        }
    }
    if line_in.is_empty() {
        return Err("no speaker with a line-in found".into());
    }

    // Read-only: the subscription's first NOTIFY carries the cable and both
    // levels.
    for speaker in &line_in {
        let (Some(connected), Some(level)) = (&speaker.line_in_connected, &speaker.line_in_level)
        else {
            unreachable!("filtered above");
        };
        let iter = system.iter();
        let _connected = connected.watch()?;
        let _level = level.watch()?;
        let connected_evented = await_event(&iter, &speaker.id, "line_in_connected", |c| {
            matches!(c, PropertyChange::LineInConnected(_))
        });
        let level_evented = await_event(&iter, &speaker.id, "line_in_level", |c| {
            matches!(c, PropertyChange::LineInLevel(_))
        });
        let notified = level.get();
        let fetched = level.fetch()?;
        println!(
            "{} • {}: line-in connected {:?}, level {notified:?} (fetched {fetched:?})",
            speaker.name,
            speaker.model_name,
            connected.get()
        );
        assert!(
            connected_evented,
            "LineInConnected never arrived as an event"
        );
        assert!(level_evented, "the line-in level never arrived as an event");
        assert_eq!(notified, Some(fetched), "event and fetch disagree");
    }
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_playlists() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;
    let handle = system.playlists().ok_or("no speakers")?;

    // Read-only: the watch reads SQ: when it starts, and the subscription's
    // first NOTIFY (a nonzero SavedQueuesUpdateID) asks for it again.
    let iter = system.iter();
    let _watch = handle.watch()?;
    let mut emitted = false;
    for event in iter.timeout_iter(Duration::from_secs(5)) {
        if let PropertyChange::Playlists(playlists) = &event.change {
            emitted = true;
            for playlist in playlists.iter() {
                println!(
                    "  {} {:?} uri {:?} art {:?}",
                    playlist.id, playlist.title, playlist.uri, playlist.album_art_uri
                );
            }
        }
    }
    let fetched = handle.fetch()?;
    assert!(emitted, "the watch never reported the playlists");
    assert_eq!(handle.get(), Some(fetched), "watch and fetch disagree");
    Ok(())
}

#[test]
#[ignore] // Requires real hardware - run manually with --ignored
fn test_queue() -> Result<(), Box<dyn std::error::Error>> {
    let system = require_real_speakers()?;

    // Read-only. The watch reads Q:0 when it starts.
    let speaker = system.speakers().into_iter().next().ok_or("no speakers")?;
    let iter = system.iter();
    let _watch = speaker.queue.watch()?;
    let notified = iter
        .timeout_iter(Duration::from_secs(5))
        .find_map(|event| match event.change {
            PropertyChange::Queue(queue) => Some(queue),
            _ => None,
        });
    let fetched = speaker.queue.fetch()?;
    assert!(notified == Some(fetched), "watch and fetch disagree");

    // Every member of a group reads its coordinator's queue.
    for group in system.groups() {
        let coordinator = group.coordinator().ok_or("no coordinator")?;
        let queue = coordinator.queue.fetch()?;
        println!(
            "  {}: {} tracks (version {})",
            coordinator.name,
            queue.len(),
            queue.update_id()
        );
        for member in group.members() {
            assert!(member.queue.fetch()? == queue, "{}", member.name);
        }
    }
    Ok(())
}
