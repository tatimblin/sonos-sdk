//! Background worker thread for event processing
//!
//! Spawns a thread with its own tokio runtime to manage the async EventBroker
//! while exposing a sync API to the parent SonosEventManager.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use sonos_api::Service;
use sonos_stream::events::EnrichedEvent;
use sonos_stream::registry::RegistrationId;
use sonos_stream::{BrokerConfig, EventBroker, EventIterator};
use tokio::sync::mpsc as tokio_mpsc;

/// Commands sent from the sync SonosEventManager to the background worker
#[derive(Debug)]
pub enum Command {
    /// Subscribe to a service on a device
    Subscribe { ip: IpAddr, service: Service },
    /// Unsubscribe from a service on a device
    Unsubscribe { ip: IpAddr, service: Service },
}

/// Spawns the background event worker thread
///
/// The worker owns its own tokio runtime and manages:
/// - The EventBroker (async)
/// - Subscription management
/// - Event forwarding to sync channels
pub fn spawn_event_worker(
    config: BrokerConfig,
    command_rx: tokio_mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<EnrichedEvent>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        // Create a new single-threaded tokio runtime for this worker
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                tracing::error!(error = %e, "failed to create tokio runtime for event worker; no events will be delivered");
                return;
            }
        };

        rt.block_on(async {
            run_event_loop(config, command_rx, event_tx).await;
        });
    })
}

/// Main event loop running inside the tokio runtime
async fn run_event_loop(
    config: BrokerConfig,
    mut command_rx: tokio_mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<EnrichedEvent>,
) {
    // Create EventBroker (async)
    let mut broker = match EventBroker::new(config).await {
        Ok(b) => b,
        Err(e) => {
            tracing::error!(error = %e, "failed to create event broker; no events will be delivered");
            return;
        }
    };

    // Get event iterator
    let events = match broker.event_iterator() {
        Ok(iter) => iter,
        Err(e) => {
            tracing::error!(error = %e, "failed to get event iterator; no events will be delivered");
            return;
        }
    };

    // Track registration IDs for each (ip, service) pair
    let mut registration_ids: HashMap<(IpAddr, Service), RegistrationId> = HashMap::new();

    // Events are forwarded on their own task. Handling a command awaits network I/O
    // (a SUBSCRIBE to an unreachable speaker takes the SOAP client's full timeout), and
    // when forwarding shared this loop no event reached the sync side until that
    // command finished. Commands stay on this loop, handled one at a time in arrival
    // order, which keeps Subscribe and Unsubscribe for the same pair ordered.
    let mut forwarder = tokio::spawn(forward_events(events, event_tx));
    let mut forwarding_done = false;

    tracing::info!("event worker started");

    loop {
        tokio::select! {
            biased;

            cmd = command_rx.recv() => {
                match cmd {
                    Some(Command::Subscribe { ip, service }) => {
                        tracing::debug!(%ip, ?service, "worker subscribing");
                        match broker.register_speaker_service(ip, service).await {
                            Ok(result) => {
                                registration_ids.insert((ip, service), result.registration_id);
                                tracing::debug!(
                                    %ip,
                                    ?service,
                                    registration_id = %result.registration_id,
                                    "registered speaker service"
                                );
                            }
                            Err(e) => {
                                tracing::warn!(
                                    %ip,
                                    ?service,
                                    error = %e,
                                    "failed to register speaker service; no events or polling for it"
                                );
                            }
                        }
                    }
                    Some(Command::Unsubscribe { ip, service }) => {
                        tracing::debug!(%ip, ?service, "worker unsubscribing");
                        if let Some(reg_id) = registration_ids.remove(&(ip, service)) {
                            if let Err(e) = broker.unregister_speaker_service(reg_id).await {
                                tracing::debug!(
                                    %ip,
                                    ?service,
                                    error = %e,
                                    "failed to unregister speaker service"
                                );
                            }
                        } else {
                            // Expected when the matching Subscribe failed to register.
                            tracing::debug!(
                                %ip,
                                ?service,
                                "no registration to unsubscribe"
                            );
                        }
                    }
                    // Every sender is gone and every buffered command has been
                    // handled, including the pool's final teardowns.
                    None => {
                        tracing::debug!("command channel closed, shutting down worker");
                        break;
                    }
                }
            }

            // The forwarder finishes when the event receiver is dropped or the
            // event stream ends. Keep handling commands anyway: the last ones
            // are the pool's teardowns, which arrive as the manager drops.
            _ = &mut forwarder, if !forwarding_done => forwarding_done = true,
        }
    }

    forwarder.abort();
    tracing::info!("event worker shut down");
}

/// Forward broker events to the sync channel until either side goes away.
async fn forward_events(mut events: EventIterator, event_tx: mpsc::Sender<EnrichedEvent>) {
    while let Some(event) = events.next_async().await {
        if event_tx.send(event).is_err() {
            tracing::debug!("event receiver dropped, stopping event forwarding");
            return;
        }
    }
    tracing::debug!("event stream ended, stopping event forwarding");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_command_debug() {
        let cmd = Command::Subscribe {
            ip: "192.168.1.100".parse().unwrap(),
            service: Service::RenderingControl,
        };
        assert!(format!("{cmd:?}").contains("Subscribe"));
    }
}
