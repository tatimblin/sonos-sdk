//! Polling system for transparent event fallback
//!
//! When a registration's UPnP events cannot be delivered (no first NOTIFY, a lost
//! subscription, a known firewall, or a failed SUBSCRIBE), it is polled instead: its service state is read on an interval and an event is emitted
//! whenever it changes.

pub(crate) mod scheduler;
pub(crate) mod strategies;
