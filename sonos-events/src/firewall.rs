//! Firewall detection coordinator for callback server.
//!
//! This module implements a per-device firewall detection system that monitors
//! real UPnP event delivery to determine whether callback servers can receive
//! external requests from Sonos devices on the local network.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tracing::{debug, warn};

/// Most devices whose detection state is kept. Past this an arbitrary entry is
/// evicted; a household has at most 32 players, so this is never reached in practice.
const MAX_TRACKED_DEVICES: usize = 100;

/// Status of firewall detection for a device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum FirewallStatus {
    /// Detection has not finished, or never started
    #[default]
    Unknown,
    /// Server can receive external requests from this device
    Accessible,
    /// Server appears to be blocked by firewall for this device
    Blocked,
}

/// Per-device firewall detection state. Detection is finished once `status` is no
/// longer `Unknown`.
#[derive(Debug, Clone, Copy)]
struct DeviceFirewallState {
    status: FirewallStatus,
    /// When the first subscription for the device started detection.
    started_at: Instant,
}

type DeviceStates = Arc<RwLock<HashMap<IpAddr, DeviceFirewallState>>>;

/// Coordinates per-device firewall detection by monitoring real UPnP event delivery.
///
/// The coordinator tracks firewall status on a per-device basis, triggering detection
/// when the first subscription is created for a device and monitoring for event arrivals
/// to determine connectivity status. A finished detection is cached for the
/// coordinator's lifetime.
pub(crate) struct FirewallDetectionCoordinator {
    /// Per-device detection states
    device_states: DeviceStates,

    /// How long to wait for a device's first event before calling it blocked
    event_wait_timeout: Duration,

    /// The timeout monitoring task, aborted on drop
    timeout_task: tokio::task::JoinHandle<()>,
}

impl Drop for FirewallDetectionCoordinator {
    fn drop(&mut self) {
        // The task holds only the state map, so nothing else would ever stop it.
        self.timeout_task.abort();
    }
}

impl FirewallDetectionCoordinator {
    /// Create a coordinator that calls a device blocked when no event arrives within
    /// `event_wait_timeout` of its first subscription.
    ///
    /// Spawns the timeout monitor, so it must be called within a Tokio runtime.
    pub(crate) fn new(event_wait_timeout: Duration) -> Self {
        let device_states: DeviceStates = Arc::new(RwLock::new(HashMap::new()));
        let timeout_task = tokio::spawn(Self::monitor_timeouts(
            Arc::clone(&device_states),
            event_wait_timeout,
        ));

        Self {
            device_states,
            event_wait_timeout,
            timeout_task,
        }
    }

    /// Called when the first subscription is created for a device.
    ///
    /// Returns the cached status if detection already finished, otherwise starts
    /// (or restarts) detection and returns `Unknown` while it is in progress.
    pub(crate) async fn on_first_subscription(&self, device_ip: IpAddr) -> FirewallStatus {
        let mut device_states = self.device_states.write().await;

        if let Some(state) = device_states.get(&device_ip) {
            if state.status != FirewallStatus::Unknown {
                debug!(
                    device_ip = %device_ip,
                    status = ?state.status,
                    "firewall detection: using cached status for device"
                );
                return state.status;
            }
        }

        if !device_states.contains_key(&device_ip) && device_states.len() >= MAX_TRACKED_DEVICES {
            if let Some(evicted) = device_states.keys().next().copied() {
                device_states.remove(&evicted);
                debug!(
                    evicted_ip = %evicted,
                    "firewall detection: state full, evicted an entry"
                );
            }
        }
        device_states.insert(
            device_ip,
            DeviceFirewallState {
                status: FirewallStatus::Unknown,
                started_at: Instant::now(),
            },
        );

        debug!(
            device_ip = %device_ip,
            timeout = ?self.event_wait_timeout,
            "firewall detection: waiting for the first event from device"
        );

        FirewallStatus::Unknown
    }

    /// Called when any event is received from a device.
    ///
    /// If detection is in progress for this device, marks it as accessible.
    pub(crate) async fn on_event_received(&self, device_ip: IpAddr) {
        let mut device_states = self.device_states.write().await;

        if let Some(state) = device_states.get_mut(&device_ip) {
            if state.status == FirewallStatus::Unknown {
                state.status = FirewallStatus::Accessible;
                debug!(
                    device_ip = %device_ip,
                    elapsed = ?state.started_at.elapsed(),
                    "firewall detection: event received from device, marking it accessible"
                );
            }
        }
    }

    /// Whether detection has started for a device (in progress or finished).
    pub(crate) async fn is_tracking(&self, device_ip: IpAddr) -> bool {
        self.device_states.read().await.contains_key(&device_ip)
    }

    /// Abandon an unfinished detection for a device.
    ///
    /// For when the subscription that started it failed: no event can arrive
    /// without a subscription, so letting the timer run would report a firewall
    /// that isn't there. A finished detection is kept.
    pub(crate) async fn cancel_detection(&self, device_ip: IpAddr) {
        let mut device_states = self.device_states.write().await;
        if device_states
            .get(&device_ip)
            .is_some_and(|state| state.status == FirewallStatus::Unknown)
        {
            device_states.remove(&device_ip);
            debug!(
                device_ip = %device_ip,
                "firewall detection: subscription failed, abandoning detection"
            );
        }
    }

    /// Get the current cached status for a device.
    pub(crate) async fn get_device_status(&self, device_ip: IpAddr) -> FirewallStatus {
        self.device_states
            .read()
            .await
            .get(&device_ip)
            .map_or(FirewallStatus::Unknown, |state| state.status)
    }

    /// Background task that marks a device blocked once its wait times out.
    async fn monitor_timeouts(device_states: DeviceStates, event_wait_timeout: Duration) {
        let mut interval = tokio::time::interval(Duration::from_secs(1));

        loop {
            interval.tick().await;

            let mut device_states = device_states.write().await;
            for (device_ip, state) in device_states.iter_mut() {
                if state.status == FirewallStatus::Unknown
                    && state.started_at.elapsed() >= event_wait_timeout
                {
                    state.status = FirewallStatus::Blocked;
                    warn!(
                        device_ip = %device_ip,
                        timeout = ?event_wait_timeout,
                        "no UPnP events arrived from speaker within timeout; a firewall may be blocking the callback port"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

    #[tokio::test]
    async fn test_first_subscription_starts_monitoring() {
        let coordinator = FirewallDetectionCoordinator::new(DEFAULT_TIMEOUT);

        let device_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 100));
        let status = coordinator.on_first_subscription(device_ip).await;

        // Should return Unknown while monitoring
        assert_eq!(status, FirewallStatus::Unknown);
        assert!(coordinator.is_tracking(device_ip).await);
        assert_eq!(
            coordinator.get_device_status(device_ip).await,
            FirewallStatus::Unknown
        );
    }

    #[tokio::test]
    async fn test_cancel_detection_drops_only_unfinished_detections() {
        let coordinator = FirewallDetectionCoordinator::new(DEFAULT_TIMEOUT);
        let pending = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 100));
        let done = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 101));

        coordinator.on_first_subscription(pending).await;
        coordinator.on_first_subscription(done).await;
        coordinator.on_event_received(done).await;
        assert!(coordinator.is_tracking(pending).await);

        coordinator.cancel_detection(pending).await;
        coordinator.cancel_detection(done).await;

        assert!(!coordinator.is_tracking(pending).await);
        assert_eq!(
            coordinator.get_device_status(done).await,
            FirewallStatus::Accessible
        );
    }

    #[tokio::test]
    async fn test_event_received_marks_accessible() {
        let coordinator = FirewallDetectionCoordinator::new(DEFAULT_TIMEOUT);

        let device_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 100));

        // Start monitoring
        coordinator.on_first_subscription(device_ip).await;

        // Simulate event received
        coordinator.on_event_received(device_ip).await;

        // Should now be accessible
        let status = coordinator.get_device_status(device_ip).await;
        assert_eq!(status, FirewallStatus::Accessible);
    }

    #[tokio::test]
    async fn test_timeout_marks_blocked() {
        let coordinator = FirewallDetectionCoordinator::new(Duration::from_millis(100));

        let device_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 100));

        // Start monitoring
        coordinator.on_first_subscription(device_ip).await;

        // Wait for timeout + monitoring task to run (monitoring runs every 1 second)
        tokio::time::sleep(Duration::from_millis(1200)).await;

        // Should now be blocked
        let status = coordinator.get_device_status(device_ip).await;
        assert_eq!(status, FirewallStatus::Blocked);
    }

    #[tokio::test]
    async fn test_cached_status_reused() {
        let coordinator = FirewallDetectionCoordinator::new(DEFAULT_TIMEOUT);

        let device_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 100));

        // Start monitoring and mark as accessible
        coordinator.on_first_subscription(device_ip).await;
        coordinator.on_event_received(device_ip).await;

        // Second subscription should return cached status
        let status = coordinator.on_first_subscription(device_ip).await;
        assert_eq!(status, FirewallStatus::Accessible);
    }

    /// Dropping the coordinator must stop its timeout monitor. The task holds only
    /// the state map, so without the abort it ran for the life of the runtime.
    #[tokio::test]
    async fn test_drop_stops_timeout_monitor() {
        let coordinator = FirewallDetectionCoordinator::new(DEFAULT_TIMEOUT);
        let states = Arc::downgrade(&coordinator.device_states);
        drop(coordinator);

        // The aborted task releases the map the next time the runtime polls it.
        for _ in 0..100 {
            if states.upgrade().is_none() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("the timeout monitor outlived its coordinator");
    }
}
