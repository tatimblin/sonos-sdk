//! Event processing and streaming
//!
//! This module handles event processing, enrichment, and provides the iterator interface
//! for consuming events. It supports both UPnP events and synthetic polling events,
//! providing transparent switching between event sources.

pub(crate) mod iterator;
pub(crate) mod processor;
pub(crate) mod types;
