//! Event processing and streaming
//!
//! This module defines the event types and turns UPnP NOTIFY payloads into
//! [`EnrichedEvent`](types::EnrichedEvent)s. Polling produces the same types, so the
//! consumer sees one stream whatever the source.

pub(crate) mod processor;
pub(crate) mod types;
