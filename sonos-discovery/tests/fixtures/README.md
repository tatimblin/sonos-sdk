# Test Fixtures

This directory contains XML device descriptions captured from real Sonos devices for use in testing.

## Fixture Files

### Real Device Fixtures

These fixtures were captured from actual Sonos devices on a network using the `capture_fixtures` test:

- **sonos_one_device.xml** - Sonos One speaker (Model S18)
  - Room: Bedroom
  - Features: Modern Sonos speaker with voice control support
  - UDN: uuid:RINCON_001122AABB0101400

- **sonos_play1_device.xml** - Sonos Play:1 speaker (Model S1)
  - Room: Dining Room
  - Features: Compact speaker, older generation
  - UDN: uuid:RINCON_001122AABB0401400

- **sonos_playbar_device.xml** - Sonos Playbar soundbar (Model S9)
  - Room: TV Room
  - Features: Home theater soundbar with HTControl service
  - UDN: uuid:RINCON_001122AABB0501400

- **sonos_amp_device.xml** - Sonos Amp (Model S16)
  - Room: Living Room
  - Features: Amplifier with AudioIn service for external sources
  - UDN: uuid:RINCON_001122AABB0201400

- **sonos_roam_device.xml** - Sonos Roam 2 portable speaker (Model S54)
  - Room: Roam / Office
  - Features: Portable battery-powered speaker
  - UDN: uuid:RINCON_001122AABB0301400

### Test-Only Fixtures

- **non_sonos_router_device.xml** - Non-Sonos UPnP device
  - Purpose: Test filtering of non-Sonos devices
  - Device Type: InternetGatewayDevice (router)
  - Should be rejected by `is_sonos_device()` validation

- **minimal_sonos_device.xml** - Minimal valid Sonos device
  - Purpose: Test parsing with only required fields
  - Contains bare minimum XML structure for a valid Sonos device
  - Tests default value handling for optional fields

## Usage in Tests

The unit tests in `src/device.rs` load these files with `include_str!` and check that each
Sonos fixture parses to the expected model, room and UDN, and that the router fixture is
rejected:

```bash
cargo test -p sonos-sdk-discovery device::tests
```

## Capturing New Fixtures

To print the description XML of every Sonos device on your network:

```bash
cargo test -p sonos-sdk-discovery --test capture_fixtures -- --nocapture --ignored
```

It prints each description with a suggested filename. Replace the MAC addresses, serial
numbers and RINCON IDs with synthetic values before saving one here (see the privacy note
below), then add a row for it to `SONOS_FIXTURES` in `src/device.rs`.

## Fixture Characteristics

All Sonos device fixtures share these characteristics:
- Manufacturer: "Sonos, Inc."
- Device Type: Contains "ZonePlayer" or "MediaRenderer"
- UDN: Contains "RINCON" prefix
- Port: 1400 (standard Sonos port)
- XML namespace: urn:schemas-upnp-org:device-1-0

## Privacy Note

All MAC addresses, serial numbers, and RINCON device IDs in these fixtures are synthetic values. They follow realistic Sonos formatting patterns but do not correspond to real hardware.
