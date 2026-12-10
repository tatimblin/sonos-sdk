//! Internal implementation detail of [`sonos-sdk`](https://crates.io/crates/sonos-sdk). Not intended for direct use.
//!
//! # Sonos events
//!
//! UPnP event subscriptions for Sonos speakers behind a synchronous, reference-counted
//! facade. One background thread runs one Tokio runtime, which owns:
//!
//! - the HTTP callback server that receives NOTIFY requests;
//! - one task per `(ip, service)` registration, running a state machine that owns its
//!   subscription (renewed at half its granted timeout, resubscribed when the speaker
//!   has forgotten it, retried with backoff when a SUBSCRIBE fails) and its polling
//!   fallback, used wherever events do not arrive: no subscription, no first NOTIFY
//!   after a SUBSCRIBE, or a device already known to drop callbacks. An idle speaker
//!   that has sent its first NOTIFY stays on events however long it is quiet;
//! - the reference counts' grace-period teardowns, driven from the same loop, so there
//!   is no timer thread.
//!
//! Network calls run on Tokio's blocking pool and never on the worker's loop, so one
//! slow speaker holds up nothing else.
//!
//! A NOTIFY and a poll both produce sonos-api's state type for the service, delivered as
//! one stream of [`EnrichedEvent`]s whose [`EventSource`] says which it was.
//!
//! ## Usage
//!
//! ```rust,ignore
//! use sonos_events::SonosEventManager;
//! use sonos_api::{Service, SpeakerId};
//!
//! // `registry` implements `WatchRegistry`; sonos-state passes its own.
//! let (manager, events) = SonosEventManager::new(registry);
//!
//! // Subscribe while the guard lives (ref-counted per `(ip, service)`).
//! let ip = "192.168.1.100".parse()?;
//! let guard = manager.acquire_watch(&SpeakerId::new("RINCON_1"), "volume", ip, Service::RenderingControl)?;
//!
//! // Block on the event stream.
//! for event in events {
//!     println!("Event from {:?}: {:?}", event.speaker_ip, event.service);
//! }
//!
//! // Dropping the last guard unsubscribes after a 50 ms grace period.
//! drop(guard);
//! ```

// This workspace contains no `unsafe` code. Asserted here so a future
// addition is a hard compile error, not a silent change in guarantees.
#![forbid(unsafe_code)]
// Library code logs through `tracing`; stdout and stderr belong to the host app
// (a TUI draws on them).
#![warn(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

mod callback;
mod error;
mod events;
mod manager;
mod manager_error;
mod polling;
mod registration;
mod worker;

pub use events::types::{EnrichedEvent, EventData, EventSource};
pub use manager::{SonosEventManager, WatchGuard, WatchRegistry};
pub use manager_error::EventManagerError;
pub use registration::RegistrationId;

/// Where every event goes, UPnP and polling alike: straight to the consumer's
/// receiver, with no task in between. `send` never blocks, so the runtime's tasks can
/// call it.
pub(crate) type EventSender = std::sync::mpsc::Sender<EnrichedEvent>;

/// The next event on `rx`, awaited without blocking the runtime the producers run on;
/// `None` once every sender is gone.
#[cfg(test)]
pub(crate) async fn next_event(
    rx: &std::sync::mpsc::Receiver<EnrichedEvent>,
) -> Option<EnrichedEvent> {
    use std::sync::mpsc::TryRecvError;
    loop {
        match rx.try_recv() {
            Ok(event) => return Some(event),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        }
    }
}

/// Locks `127.0.0.1:1400` for the life of the returned file. Taken by every test that
/// binds a fake speaker there or sends a request there. The SOAP client always
/// targets port 1400, so those tests cannot pick their own port, and run in
/// parallel all but one would find it taken and skip.
///
/// A file lock rather than a mutex so that it also holds across processes: two
/// checkouts testing at once share the port, and a SUBSCRIBE from one would take
/// a SID the other's fake speaker scripted. sonos-sdk's tests that reach the
/// port take the same file.
#[cfg(test)]
pub(crate) fn speaker_port() -> std::fs::File {
    let path = std::env::temp_dir().join("sonos-sdk-port-1400.lock");
    let file = std::fs::File::create(&path).expect("create the port lock file");
    file.lock().expect("lock the port lock file");
    file
}

#[cfg(test)]
mod fake_speaker;
