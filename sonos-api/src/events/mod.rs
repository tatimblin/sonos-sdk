//! Event parsing for Sonos UPnP services
//!
//! Each service module (av_transport, rendering_control, etc.) defines its own
//! event type with a `from_xml` constructor and an `into_state` conversion in an
//! `events` submodule. [`EventProcessor`] dispatches a notification body to the
//! right one when the service is only known at runtime.
//!
//! ```rust,ignore
//! use sonos_api::{events::EventProcessor, Service};
//!
//! let processor = EventProcessor::new();
//! let event = processor.process_upnp_event(Service::AVTransport, xml_content)?;
//! let event = event
//!     .downcast::<sonos_api::services::av_transport::AVTransportEvent>()
//!     .expect("AVTransport parses to AVTransportEvent");
//! ```

mod processor;
pub(crate) mod xml_utils;

pub use processor::EventProcessor;
