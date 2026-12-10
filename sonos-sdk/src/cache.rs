//! Disk cache for discovered devices.
//!
//! Stores discovered devices in `~/.cache/sonos/cache.json` (or platform equivalent)
//! with a 24-hour TTL, plus the IP that last answered the topology fetch. Cache is
//! disposable — the system recovers via SSDP on miss.

use serde::{Deserialize, Serialize};
use sonos_discovery::Device;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

const CACHE_TTL_SECS: u64 = 24 * 3600;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Serialize, Deserialize)]
pub(crate) struct CachedDevices {
    pub devices: Vec<Device>,
    pub cached_at: u64, // seconds since UNIX_EPOCH
    /// The IP that last answered the topology fetch, which `ensure_topology`
    /// tries first. Absent in caches written before it existed, which load as
    /// `None`; an older SDK ignores the field, since nothing here denies
    /// unknown fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology_ip: Option<String>,
}

pub(crate) fn cache_dir() -> Option<PathBuf> {
    std::env::var("SONOS_CACHE_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| dirs::cache_dir().map(|p| p.join("sonos")))
}

pub(crate) fn load() -> Option<CachedDevices> {
    load_from(&cache_dir()?)
}

fn load_from(dir: &Path) -> Option<CachedDevices> {
    let path = dir.join("cache.json");
    let contents = match fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::debug!(path = %path.display(), error = %e, "could not read the discovery cache");
            return None;
        }
    };
    let cached: CachedDevices = match serde_json::from_str(&contents) {
        Ok(cached) => cached,
        Err(e) => {
            tracing::debug!(path = %path.display(), error = %e, "ignoring an unreadable discovery cache");
            return None;
        }
    };
    if cached.devices.len() > 256 {
        tracing::debug!(
            path = %path.display(),
            devices = cached.devices.len(),
            "ignoring a discovery cache with implausibly many devices"
        );
        return None;
    }
    Some(cached)
}

/// Write `devices` stamped now, keeping `topology_ip` (the caller's copy of
/// the value the file held) so a rediscovery does not forget it.
pub(crate) fn save(devices: &[Device], topology_ip: Option<&str>) -> Result<(), io::Error> {
    let dir = cache_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "cache dir not found"))?;
    write_to(
        &dir,
        &CachedDevices {
            devices: devices.to_vec(),
            cached_at: now_secs(),
            topology_ip: topology_ip.map(str::to_owned),
        },
    )
}

/// Record `ip` as the topology fetch's last answer, leaving the device list
/// and `cached_at` alone so the TTL still counts from the last discovery.
///
/// Rewrites the file only when the stored IP differs, so a run whose first
/// candidate answered writes nothing. Without a readable cache there is
/// nothing to amend, and the next save starts without the hint.
pub(crate) fn save_topology_ip(ip: &str) -> Result<(), io::Error> {
    let dir = cache_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "cache dir not found"))?;
    save_topology_ip_in(&dir, ip)
}

fn save_topology_ip_in(dir: &Path, ip: &str) -> Result<(), io::Error> {
    let Some(mut cached) = load_from(dir) else {
        return Ok(());
    };
    if cached.topology_ip.as_deref() == Some(ip) {
        return Ok(());
    }
    cached.topology_ip = Some(ip.to_owned());
    write_to(dir, &cached)
}

fn write_to(dir: &Path, cached: &CachedDevices) -> Result<(), io::Error> {
    fs::create_dir_all(dir)?;
    let json =
        serde_json::to_string(cached).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let temp_path = dir.join("cache.json.tmp");
    fs::write(&temp_path, &json)?;
    fs::rename(&temp_path, dir.join("cache.json")).inspect_err(|_| {
        let _ = fs::remove_file(&temp_path);
    })?;
    Ok(())
}

pub(crate) fn is_stale(cached: &CachedDevices) -> bool {
    let now = now_secs();
    // Reject future timestamps — treat as stale (forces rediscovery)
    if cached.cached_at > now {
        return true;
    }
    now - cached.cached_at >= CACHE_TTL_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(ip: &str) -> Device {
        Device {
            id: "RINCON_000".into(),
            name: "Den".into(),
            room_name: "Den".into(),
            ip_address: ip.into(),
            port: 1400,
            model_name: "Sonos One".into(),
        }
    }

    /// A fresh, empty directory under the system temp dir, unique per test.
    fn scratch_dir(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sonos-sdk-cache-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// A cache written before `topology_ip` existed still loads.
    #[test]
    fn test_cache_without_topology_ip_loads() {
        let json = r#"{"devices":[{"id":"RINCON_000","name":"Den","room_name":"Den","ip_address":"192.168.1.10","port":1400,"model_name":"Sonos One"}],"cached_at":1700000000}"#;
        let cached: CachedDevices = serde_json::from_str(json).unwrap();
        assert_eq!(cached.devices.len(), 1);
        assert_eq!(cached.topology_ip, None);
    }

    /// The topology IP is written only when it changes, and never moves
    /// `cached_at`, so the TTL still counts from the last discovery.
    #[test]
    fn test_save_topology_ip_rewrites_only_on_change() {
        let dir = scratch_dir("topology-ip");
        let written = CachedDevices {
            devices: vec![device("192.168.1.10")],
            cached_at: 1_700_000_000,
            topology_ip: None,
        };
        write_to(&dir, &written).unwrap();

        save_topology_ip_in(&dir, "192.168.1.10").unwrap();
        let cached = load_from(&dir).unwrap();
        assert_eq!(cached.topology_ip.as_deref(), Some("192.168.1.10"));
        assert_eq!(cached.cached_at, 1_700_000_000);

        let path = dir.join("cache.json");
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        save_topology_ip_in(&dir, "192.168.1.10").unwrap();
        let after = fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(before, after, "an unchanged IP does not rewrite the file");

        fs::remove_dir_all(&dir).unwrap();
    }
}
