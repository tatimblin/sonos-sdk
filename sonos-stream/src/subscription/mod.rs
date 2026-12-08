//! Subscription management and event detection
//!
//! This module handles subscription lifecycle management by integrating with SonosClient's
//! ManagedSubscription system and provides proactive firewall detection to enable immediate
//! polling fallback when needed.

pub(crate) mod event_detector;
pub(crate) mod manager;
