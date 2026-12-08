//! Polling system for transparent event fallback
//!
//! When a registration's UPnP events cannot be relied on (no subscription, no first
//! NOTIFY on its subscription, or a device already known to drop callbacks), its
//! task polls instead: the service state is read on an interval and an event is
//! emitted whenever it changes. This module reads the state; the registration's
//! state machine decides when.

pub(crate) mod strategies;
