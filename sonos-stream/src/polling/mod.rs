//! Polling system for transparent event fallback
//!
//! When firewall blocking is detected or events stop arriving, a registration is
//! polled instead: its service state is read on an interval and an event is emitted
//! whenever it changes.

pub(crate) mod scheduler;
pub(crate) mod strategies;
