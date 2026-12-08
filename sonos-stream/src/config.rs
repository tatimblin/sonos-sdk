//! The broker's tunables.
//!
//! Production always runs on [`BrokerConfig::default`]. The struct exists so tests can
//! pick an OS-assigned callback port and polling intervals that never fire.

use std::time::Duration;

/// Configuration for the EventBroker
#[derive(Debug)]
pub(crate) struct BrokerConfig {
    /// Port range for the callback server. The first free port is used.
    pub(crate) callback_port_range: (u16, u16),

    /// How long a registration may go without a UPnP event before it falls back to
    /// polling.
    pub(crate) event_timeout: Duration,

    /// Interval between polls. Fixed: it does not adapt to how often state changes.
    pub(crate) base_polling_interval: Duration,

    /// Cap on the backoff between retries after a failed poll
    pub(crate) max_polling_interval: Duration,

    /// Maximum number of concurrent polling tasks
    pub(crate) max_concurrent_polls: usize,

    /// How long to wait for a device's first event before calling it firewalled
    pub(crate) firewall_event_wait_timeout: Duration,

    /// Maximum number of registrations allowed
    pub(crate) max_registrations: usize,

    /// Caps the renewal loop's sleep at half this value, so it checks at least that
    /// often (150 s by default). The loop otherwise sleeps until the earliest
    /// subscription is due, which is once half of that subscription's granted timeout
    /// has passed; this value does not decide when renewal is due.
    pub(crate) renewal_threshold: Duration,
}

impl Default for BrokerConfig {
    fn default() -> Self {
        Self {
            callback_port_range: (3400, 3500),
            event_timeout: Duration::from_secs(30),
            base_polling_interval: Duration::from_secs(5),
            max_polling_interval: Duration::from_secs(30),
            max_concurrent_polls: 50,
            firewall_event_wait_timeout: Duration::from_secs(15),
            max_registrations: 1000,
            renewal_threshold: Duration::from_secs(300),
        }
    }
}
