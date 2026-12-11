# sonos-discovery

Internal implementation detail of [sonos-sdk](https://crates.io/crates/sonos-sdk). Published to crates.io as `sonos-sdk-discovery` so that `sonos-sdk` resolves as a dependency; not intended for direct use, and its API carries no stability promise. Applications should call `SonosSystem::new()`, which runs discovery for them, or `SonosSystem::from_ips()` when they already know the speakers' addresses.

Discovers Sonos devices on the local network using SSDP (Simple Service Discovery Protocol) and UPnP device descriptions.

## Features

- One call returns every Sonos device on the LAN
- An iterator that hands out each device as soon as its description is fetched
- Probes every usable IPv4 interface, each socket pinned to its interface with
  `IP_MULTICAST_IF`, so a VPN or Docker bridge winning the multicast route does
  not hide the speakers
- `get_from_ips()` reads the speakers at known addresses without SSDP
- Deduplicates devices and filters out non-Sonos UPnP devices
- Configurable timeout

## Usage

Within the workspace, the crate is depended on by its published name and bound to the
`sonos_discovery` lib name:

```toml
[dependencies]
sonos-discovery = { package = "sonos-sdk-discovery", path = "../sonos-discovery", version = "0.11.2" }
```

### Quick Start

Discover all Sonos devices with the default 3-second timeout:

```rust
use sonos_discovery::get;

fn main() {
    let devices = get();
    for device in devices {
        println!("Found {} at {}", device.name, device.ip_address);
    }
}
```

### Custom Timeout

```rust
use sonos_discovery::get_with_timeout;
use std::time::Duration;

fn main() {
    let devices = get_with_timeout(Duration::from_secs(5));
    for device in devices {
        println!("{} - {} ({})", device.name, device.model_name, device.ip_address);
    }
}
```

### Iterator API

`get_iter()` returns a `DiscoveryIterator`. Its first `next()` runs the SSDP search, which
blocks for at least the timeout. After that it fetches one device description per `next()` and
yields that device, so a caller can show devices one by one, or stop early and skip fetching
the rest:

```rust
use sonos_discovery::{get_iter, DeviceEvent};

fn main() {
    for event in get_iter() {
        match event {
            DeviceEvent::Found(device) => {
                println!("Found: {}", device.name);
                // Break early if you only need the first device
                break;
            }
        }
    }
}
```

`get_iter_with_timeout(Duration)` is the same thing with an explicit timeout.

## Device Information

Each discovered `Device` includes:

- `id`: Unique device identifier (UDN), e.g. `uuid:RINCON_000E58A0123456`
- `name`: Friendly name
- `room_name`: Room where the device is located
- `ip_address`: IP address on the network
- `port`: Port number (typically 1400)
- `model_name`: Model name (e.g. "Sonos One")

`Device` is `Serialize`/`Deserialize`, so a discovery result can be cached to disk.

## How It Works

1. Sends an SSDP M-SEARCH for Sonos ZonePlayer devices from every usable IPv4 interface,
   one short-lived socket per interface, and collects responses until the timeout has
   elapsed (a fixed deadline, so a busy network cannot stretch it)
2. Deduplicates responses by location and drops ones that do not look like Sonos
3. Fetches each device description XML over HTTP
4. Parses and validates it, then yields the device

Discovery has no error type in its API. A device whose description cannot be fetched or
parsed is skipped, and a search that cannot start at all yields no devices; both are logged
through `tracing`.

## Example

```bash
cargo run -p sonos-sdk-discovery --example discover_json
```

## Testing

```bash
cargo test -p sonos-sdk-discovery
```

The integration tests in `tests/` are excluded from the published package. Unit tests in
`src/device.rs` parse description XML captured from real hardware, stored in `src/fixtures/`
so it ships with the crate; see
[`src/fixtures/README.md`](src/fixtures/README.md).

## License

Licensed under either of [Apache License, Version 2.0](../LICENSE-APACHE) or
[MIT license](../LICENSE-MIT), at your option.
