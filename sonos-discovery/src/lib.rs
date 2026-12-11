//! Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Not intended for direct use.
//!
//! Sonos device discovery library
//!
//! This crate provides a simple API for discovering Sonos devices on a local network
//! using SSDP (Simple Service Discovery Protocol) and UPnP device descriptions.
//!
//! # Quick Start
//!
//! ```no_run
//! use sonos_discovery::get;
//!
//! // Discover all Sonos devices on the network
//! let devices = get();
//! for device in devices {
//!     println!("Found {} at {}", device.name, device.ip_address);
//! }
//! ```
//!
//! # Iterator-based Discovery
//!
//! The iterator API yields each device as soon as its description is fetched,
//! instead of after every device has been fetched. The SSDP search itself still
//! takes at least the timeout before the first device comes out.
//!
//! ```no_run
//! use sonos_discovery::{get_iter, DeviceEvent};
//!
//! for event in get_iter() {
//!     match event {
//!         DeviceEvent::Found(device) => {
//!             println!("Found: {}", device.name);
//!             // Can break early if needed
//!         }
//!     }
//! }
//! ```

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

mod device;
mod discovery;
mod error;
mod ssdp;

pub use discovery::DiscoveryIterator;

/// Information about a discovered Sonos device.
///
/// Contains all relevant metadata needed to identify and connect to a Sonos speaker.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Device {
    /// Unique device identifier (UDN), e.g., "uuid:RINCON_000E58A0123456"
    pub id: String,
    /// Friendly name of the device
    pub name: String,
    /// Room name where the device is located
    pub room_name: String,
    /// IP address of the device
    pub ip_address: String,
    /// Port number (typically 1400)
    pub port: u16,
    /// Model name (e.g., "Sonos One", "Sonos Play:1")
    pub model_name: String,
}

/// Events emitted during device discovery.
///
/// Currently only supports device found events. Future versions may add additional
/// event types (e.g., device lost, device updated).
#[derive(Debug, Clone)]
pub enum DeviceEvent {
    /// A Sonos device was found on the network
    Found(Device),
}

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

/// Discover all Sonos devices on the local network with a default 3-second timeout.
///
/// This is a convenience function that collects all discovered devices into a Vec.
/// For more control over the discovery process, use `get_iter()` instead.
///
/// # Examples
///
/// ```no_run
/// use sonos_discovery::get;
///
/// let devices = get();
/// for device in devices {
///     println!("Found: {} at {}", device.name, device.ip_address);
/// }
/// ```
pub fn get() -> Vec<Device> {
    get_with_timeout(Duration::from_secs(3))
}

/// Discover all Sonos devices on the local network with a custom timeout.
///
/// This function collects all discovered devices into a Vec. The timeout parameter
/// controls how long to wait for SSDP responses and HTTP requests.
///
/// # Arguments
///
/// * `timeout` - Maximum duration to wait for network operations
///
/// # Examples
///
/// ```no_run
/// use sonos_discovery::get_with_timeout;
/// use std::time::Duration;
///
/// let devices = get_with_timeout(Duration::from_secs(5));
/// for device in devices {
///     println!("Found: {} at {}", device.name, device.ip_address);
/// }
/// ```
pub fn get_with_timeout(timeout: Duration) -> Vec<Device> {
    get_iter_with_timeout(timeout)
        .map(|event| match event {
            DeviceEvent::Found(device) => device,
        })
        .collect()
}

/// Look up the Sonos speakers at known IP addresses, without SSDP.
///
/// For an application that finds speakers its own way (its own SSDP, or
/// addresses a user entered). Each address's device description is fetched
/// from port 1400 and checked as discovery checks an SSDP answer, so the
/// devices match what [`get`] returns. An address that does not answer within
/// 3 seconds, or is not a Sonos speaker, is skipped. Up to 16 addresses are
/// read at once.
///
/// # Examples
///
/// ```no_run
/// use std::net::Ipv4Addr;
///
/// let devices = sonos_discovery::get_from_ips([Ipv4Addr::new(192, 168, 1, 20)]);
/// ```
pub fn get_from_ips(ips: impl IntoIterator<Item = Ipv4Addr>) -> Vec<Device> {
    from_addrs(ips.into_iter().map(|ip| SocketAddrV4::new(ip, 1400)))
}

/// How many addresses `from_addrs` reads at once.
const LOOKUP_WORKERS: usize = 16;

/// Reads the addresses with up to [`LOOKUP_WORKERS`] threads pulling from one
/// queue, so a dead address holds up only its own worker, and a long list
/// cannot start a thread per address. Each device is sent as it is found, so
/// a lookup that panics loses only its own address.
fn from_addrs(addrs: impl IntoIterator<Item = SocketAddrV4>) -> Vec<Device> {
    let mut addrs: Vec<SocketAddrV4> = addrs.into_iter().collect();
    addrs.sort();
    addrs.dedup();
    let workers = addrs.len().min(LOOKUP_WORKERS);
    let queue = Mutex::new(addrs.into_iter());
    let next = || queue.lock().unwrap_or_else(|e| e.into_inner()).next();
    let (found, devices) = mpsc::channel();

    std::thread::scope(|scope| {
        #[allow(
            clippy::needless_collect,
            reason = "spawn every worker before joining any, so they run concurrently"
        )]
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let found = found.clone();
                scope.spawn(move || {
                    while let Some(addr) = next() {
                        let mut lookup =
                            DiscoveryIterator::from_addr(addr.into(), Duration::from_secs(3));
                        if let Some(DeviceEvent::Found(device)) = lookup.next() {
                            let _ = found.send(device);
                        }
                    }
                })
            })
            .collect();
        // Joined here, so a panic is logged instead of re-raised by `scope`.
        for handle in handles {
            if handle.join().is_err() {
                tracing::warn!("a speaker lookup panicked; skipping its address");
            }
        }
    });
    drop(found);
    devices.into_iter().collect()
}

/// Get an iterator for discovering Sonos devices with a default 3-second timeout.
///
/// This function returns an iterator that yields `DeviceEvent::Found` for each
/// discovered device. This allows for streaming processing and early termination.
///
/// # Examples
///
/// ```no_run
/// use sonos_discovery::{get_iter, DeviceEvent};
///
/// for event in get_iter() {
///     match event {
///         DeviceEvent::Found(device) => {
///             println!("Found: {} at {}", device.name, device.ip_address);
///             // Can break early if needed
///             break;
///         }
///     }
/// }
/// ```
pub fn get_iter() -> DiscoveryIterator {
    get_iter_with_timeout(Duration::from_secs(3))
}

/// Get an iterator for discovering Sonos devices with a custom timeout.
///
/// This function returns an iterator that yields `DeviceEvent::Found` for each
/// discovered device. The timeout parameter controls how long to wait for
/// SSDP responses and HTTP requests.
///
/// # Arguments
///
/// * `timeout` - Maximum duration to wait for network operations
///
/// # Examples
///
/// ```no_run
/// use sonos_discovery::{get_iter_with_timeout, DeviceEvent};
/// use std::time::Duration;
///
/// for event in get_iter_with_timeout(Duration::from_secs(5)) {
///     match event {
///         DeviceEvent::Found(device) => {
///             println!("Found: {} at {}", device.name, device.ip_address);
///         }
///     }
/// }
/// ```
pub fn get_iter_with_timeout(timeout: Duration) -> DiscoveryIterator {
    DiscoveryIterator::new(timeout).unwrap_or_else(|e| {
        // If we fail to create the iterator, return an empty one
        // This is better than panicking. Warn as `fill_buffer` does for a
        // failed search: otherwise this reads as "no speakers here".
        tracing::warn!(error = %e, "ssdp discovery could not start");
        DiscoveryIterator::empty()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{SocketAddr, TcpListener};

    /// Answer one connection on a local port, as a speaker serves its device
    /// description: with `body`, or by hanging up without a reply when `None`.
    /// The listener stays bound until then, so no other test can take the port.
    fn serve_once(body: Option<&'static str>) -> SocketAddrV4 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(addr) = listener.local_addr().unwrap() else {
            unreachable!("bound to an IPv4 address")
        };
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let Some(body) = body else { return };
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            write!(
                &stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        addr
    }

    #[test]
    fn from_addrs_keeps_only_sonos_speakers_that_answer() {
        let speaker = serve_once(Some(include_str!("fixtures/sonos_one_device.xml")));
        let router = serve_once(Some(include_str!("fixtures/non_sonos_router_device.xml")));
        let hangs_up = serve_once(None);

        let devices = from_addrs([speaker, router, hangs_up]);

        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].ip_address, "127.0.0.1");
        assert_eq!(devices[0].model_name, "Sonos One");
    }
}
