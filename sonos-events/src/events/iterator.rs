//! The consumer end of the broker's event stream.

use tokio::sync::mpsc;

use crate::events::types::EnrichedEvent;

/// Receives every event the broker emits, UPnP and polling alike, in arrival order.
///
/// Obtained once from [`EventBroker::event_iterator`](crate::EventBroker::event_iterator).
pub(crate) struct EventIterator {
    receiver: mpsc::UnboundedReceiver<EnrichedEvent>,
}

impl EventIterator {
    pub(crate) fn new(receiver: mpsc::UnboundedReceiver<EnrichedEvent>) -> Self {
        Self { receiver }
    }

    /// The next event, or `None` once the broker has been dropped and every
    /// buffered event has been delivered.
    pub(crate) async fn next_async(&mut self) -> Option<EnrichedEvent> {
        self.receiver.recv().await
    }
}
