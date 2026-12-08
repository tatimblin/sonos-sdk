//! Background worker thread for event processing
//!
//! Spawns a thread with its own tokio runtime to manage the async EventBroker
//! while exposing a sync API to the parent SonosEventManager.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use crate::broker::EventBroker;
use crate::{EnrichedEvent, RegistrationId};
use sonos_api::Service;
use tokio::sync::mpsc as tokio_mpsc;

/// Commands sent from the sync SonosEventManager to the background worker
pub(crate) enum Command {
    /// Subscribe to a service on a device
    Subscribe { ip: IpAddr, service: Service },
    /// Unsubscribe from a service on a device
    Unsubscribe { ip: IpAddr, service: Service },
}

/// Spawns the background event worker thread
///
/// The worker owns its own tokio runtime, which runs the EventBroker: the callback
/// server, subscriptions and polling. The broker sends every event straight to
/// `event_tx`.
pub(crate) fn spawn_event_worker(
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
            run_event_loop(command_rx, event_tx).await;
        });
    })
}

/// Main event loop running inside the tokio runtime
///
/// Commands are handled one at a time in arrival order, which keeps Subscribe and
/// Unsubscribe for the same pair ordered. Handling one awaits network I/O (a SUBSCRIBE
/// to an unreachable speaker takes the SOAP client's full timeout), but events do not
/// wait for it: the broker's own tasks send them to `event_tx` meanwhile.
async fn run_event_loop(
    mut command_rx: tokio_mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<EnrichedEvent>,
) {
    let broker = match EventBroker::new(event_tx).await {
        Ok(b) => b,
        Err(e) => {
            tracing::error!(error = %e, "failed to create event broker; no events will be delivered");
            return;
        }
    };

    // Track registration IDs for each (ip, service) pair
    let mut registration_ids: HashMap<(IpAddr, Service), RegistrationId> = HashMap::new();

    tracing::info!("event worker started");

    // Ends once every sender is gone and every buffered command has been handled,
    // including the pool's final teardowns, which arrive as the manager drops.
    while let Some(cmd) = command_rx.recv().await {
        match cmd {
            Command::Subscribe { ip, service } => {
                tracing::debug!(%ip, ?service, "worker subscribing");
                match broker.register_speaker_service(ip, service).await {
                    Ok(registration_id) => {
                        registration_ids.insert((ip, service), registration_id);
                        tracing::debug!(
                            %ip,
                            ?service,
                            %registration_id,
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
            Command::Unsubscribe { ip, service } => {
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
                    tracing::debug!(%ip, ?service, "no registration to unsubscribe");
                }
            }
        }
    }

    tracing::debug!("command channel closed, shutting down worker");
    drop(broker);
    tracing::info!("event worker shut down");
}
