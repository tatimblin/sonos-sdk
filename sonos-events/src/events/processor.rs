//! Turns UPnP NOTIFY payloads from the callback server into [`EnrichedEvent`]s.
//!
//! Parsing is delegated to sonos-api's event processor. This module adds the
//! registration context, reports delivery to the event detector and the firewall
//! coordinator, and forwards the result to the broker's event channel.

use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc;
use tracing::{debug, trace, warn};

use crate::callback::NotificationPayload;
use crate::firewall::FirewallDetectionCoordinator;
use sonos_api::events::EventProcessor as ApiEventProcessor;

use crate::error::{EventProcessingError, EventProcessingResult};
use crate::events::types::{EnrichedEvent, EventData, EventSource};
use crate::registry::{RegistrationId, SpeakerServicePair};
use crate::subscription::event_detector::EventDetector;
use crate::subscription::manager::SubscriptionManager;

/// Parses and enriches UPnP notifications.
pub(crate) struct EventProcessor {
    /// The sonos-api event processor that handles service-specific parsing
    api_processor: ApiEventProcessor,

    /// Subscription manager for looking up subscriptions by SID
    subscription_manager: Arc<SubscriptionManager>,

    /// Sender for enriched events
    event_sender: mpsc::UnboundedSender<EnrichedEvent>,

    /// Firewall detection coordinator for event arrival notifications
    firewall_coordinator: Arc<FirewallDetectionCoordinator>,

    /// Event activity detector.
    ///
    /// The processor is the only place in the crate that knows a UPnP event
    /// actually arrived, so it owns the job of reporting delivery to the detector.
    /// Without this no subscription ever confirms its first NOTIFY, and every
    /// registration is wrongly sent to polling after `first_event_timeout`.
    event_detector: Arc<EventDetector>,
}

impl EventProcessor {
    /// Create a new event processor
    pub(crate) fn new(
        subscription_manager: Arc<SubscriptionManager>,
        event_sender: mpsc::UnboundedSender<EnrichedEvent>,
        firewall_coordinator: Arc<FirewallDetectionCoordinator>,
        event_detector: Arc<EventDetector>,
    ) -> Self {
        Self {
            api_processor: ApiEventProcessor::new(),
            subscription_manager,
            event_sender,
            firewall_coordinator,
            event_detector,
        }
    }

    /// Process UPnP events from the callback server until its channel closes.
    pub(crate) async fn start_upnp_processing(
        &self,
        mut upnp_receiver: mpsc::UnboundedReceiver<NotificationPayload>,
    ) {
        debug!("starting UPnP event processing");

        while let Some(payload) = upnp_receiver.recv().await {
            let subscription_id = payload.subscription_id.clone();
            trace!(subscription_id = %subscription_id, "processing UPnP event");

            match self.process_upnp_notification(payload).await {
                Ok(()) => {}
                // An event for a subscription that was just removed, or a receiver
                // gone at shutdown.
                Err(
                    e @ (EventProcessingError::UnknownSubscription(_)
                    | EventProcessingError::ChannelClosed),
                ) => debug!(
                    subscription_id = %subscription_id,
                    error = %e,
                    "dropped UPnP event"
                ),
                Err(e) => warn!(
                    subscription_id = %subscription_id,
                    error = %e,
                    "failed to process UPnP event; update dropped"
                ),
            }
        }

        debug!("UPnP event processing stopped");
    }

    /// Process a UPnP notification payload from the callback server
    async fn process_upnp_notification(
        &self,
        payload: NotificationPayload,
    ) -> EventProcessingResult<()> {
        let subscription = self
            .subscription_manager
            .get_subscription_by_sid(&payload.subscription_id)
            .await
            .ok_or_else(|| {
                EventProcessingError::UnknownSubscription(payload.subscription_id.clone())
            })?;

        // Everything from here on needs only the registration context, not the
        // subscription wrapper, so it lives in a separately testable function.
        self.process_notification_for_registration(
            subscription.registration_id(),
            subscription.speaker_service_pair(),
            payload.subscription_id,
            &payload.event_xml,
            payload.received_at,
        )
        .await
    }

    /// Handle a UPnP notification once its registration context is known.
    ///
    /// Split out of [`Self::process_upnp_notification`] for testability: the SID
    /// lookup needs a subscription created by a real SUBSCRIBE. Everything that was
    /// historically broken, notably the `EventDetector::record_event` delivery
    /// report, is inside this function and is therefore reachable from unit tests.
    ///
    /// `received_at` is the callback server's arrival instant for this
    /// notification. It is threaded through rather than re-taken here because
    /// everything between arrival and this call — the SID lookup, the parse, the
    /// channel hop — happens *after* the observation and must not be counted as
    /// part of it.
    async fn process_notification_for_registration(
        &self,
        registration_id: RegistrationId,
        pair: &SpeakerServicePair,
        subscription_id: String,
        event_xml: &str,
        received_at: Instant,
    ) -> EventProcessingResult<()> {
        // Report delivery to the event detector. This confirms the subscription
        // works, so it is never sent to polling for want of a first NOTIFY, and, if
        // polling fallback is active for this registration, stops it.
        self.event_detector.record_event(registration_id).await;

        self.firewall_coordinator
            .on_event_received(pair.speaker_ip)
            .await;

        let api_event_data = self
            .api_processor
            .process_upnp_event(pair.service, event_xml)
            .map_err(|e| EventProcessingError::Parsing(format!("API processing failed: {e}")))?;

        let event_data = convert_api_event_data(pair.service, api_event_data)?;

        // Stamped with the arrival instant, not "now": a NOTIFY that queued
        // behind a slow parse or a busy runtime still describes the device as of
        // when it landed.
        let enriched_event = EnrichedEvent::observed_at(
            registration_id,
            pair.speaker_ip,
            pair.service,
            EventSource::UPnPNotification { subscription_id },
            event_data,
            received_at,
        );

        trace!(
            speaker_ip = %enriched_event.speaker_ip,
            service = ?enriched_event.service,
            "routing event to event iterator channel"
        );
        self.event_sender
            .send(enriched_event)
            .map_err(|_| EventProcessingError::ChannelClosed)
    }
}

/// Convert from sonos-api event data to sonos-stream's EventData.
///
/// Each match arm downcasts the type-erased event and calls `into_state()`
/// to produce the canonical State type used by EventData.
fn convert_api_event_data(
    service: sonos_api::Service,
    api_event_data: Box<dyn std::any::Any + Send + Sync>,
) -> EventProcessingResult<EventData> {
    use sonos_api::services::{
        av_transport::AVTransportEvent, group_management::GroupManagementEvent,
        group_rendering_control::GroupRenderingControlEvent,
        rendering_control::RenderingControlEvent, zone_group_topology::ZoneGroupTopologyEvent,
    };

    let mismatch =
        |_| EventProcessingError::Parsing(format!("Failed to downcast {service:?} event"));

    Ok(match service {
        sonos_api::Service::AVTransport => EventData::AVTransport(
            api_event_data
                .downcast::<AVTransportEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::RenderingControl => EventData::RenderingControl(
            api_event_data
                .downcast::<RenderingControlEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::GroupRenderingControl => EventData::GroupRenderingControl(
            api_event_data
                .downcast::<GroupRenderingControlEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::ZoneGroupTopology => EventData::ZoneGroupTopology(
            api_event_data
                .downcast::<ZoneGroupTopologyEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
        sonos_api::Service::GroupManagement => EventData::GroupManagement(
            api_event_data
                .downcast::<GroupManagementEvent>()
                .map_err(mismatch)?
                .into_state(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscription::event_detector::{PollingAction, PollingReason, PollingRequest};
    use std::time::Duration;

    /// A processor wired to a fresh detector, plus the detector's polling-request
    /// receiver and the processor's event receiver. No network involved.
    fn test_processor() -> (
        EventProcessor,
        Arc<EventDetector>,
        mpsc::UnboundedReceiver<PollingRequest>,
        mpsc::UnboundedReceiver<EnrichedEvent>,
    ) {
        let (event_sender, event_receiver) = mpsc::unbounded_channel();
        let subscription_manager =
            Arc::new(SubscriptionManager::new("http://callback.url".to_string()));
        let mut detector = EventDetector::new(Duration::from_secs(30));
        let (request_sender, request_receiver) = mpsc::unbounded_channel();
        detector.set_polling_request_sender(request_sender);
        let detector = Arc::new(detector);
        let processor = EventProcessor::new(
            subscription_manager,
            event_sender,
            Arc::new(FirewallDetectionCoordinator::new(Duration::from_secs(15))),
            Arc::clone(&detector),
        );
        (processor, detector, request_receiver, event_receiver)
    }

    /// A real AVTransport UPnP NOTIFY body, so the test drives the actual parse and
    /// enrichment path rather than a stub.
    const AVTRANSPORT_NOTIFY_XML: &str = r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">
            <e:property>
                <LastChange>&lt;Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/"&gt;
                    &lt;InstanceID val="0"&gt;
                        &lt;TransportState val="PLAYING"/&gt;
                        &lt;TransportStatus val="OK"/&gt;
                        &lt;CurrentTrack val="1"/&gt;
                        &lt;NumberOfTracks val="5"/&gt;
                    &lt;/InstanceID&gt;
                &lt;/Event&gt;</LastChange>
            </e:property>
        </e:propertyset>"#;

    /// Regression test for the headline defect: `EventDetector::record_event` had no
    /// production caller, so no event was ever recorded and every registration was
    /// declared timed out — activating polling on top of working UPnP events.
    ///
    /// This drives the real notification-handling path with a real UPnP event body,
    /// so deleting the `record_event` call from that path fails the test. The
    /// observable is the `Stop` request the detector emits when an event arrives for
    /// a registration that is polling.
    #[tokio::test]
    async fn test_processor_records_event_with_detector() {
        let (processor, detector, mut requests, mut events) = test_processor();

        let registration_id = RegistrationId::new(1);
        let pair = SpeakerServicePair::new(
            "192.168.1.100".parse().unwrap(),
            sonos_api::Service::AVTransport,
        );
        detector
            .register_subscription(registration_id, pair.clone())
            .await;
        detector
            .mark_polling_active(registration_id, PollingReason::NoFirstEvent)
            .await;

        // A UPnP notification arrives and is processed for real.
        processor
            .process_notification_for_registration(
                registration_id,
                &pair,
                "uuid:sub-1".to_string(),
                AVTRANSPORT_NOTIFY_XML,
                Instant::now(),
            )
            .await
            .expect("notification should process");

        let request = requests.try_recv().expect(
            "processing a UPnP notification must record the event with the detector, \
             otherwise polling is never stopped and is activated on top of healthy events",
        );
        assert_eq!(request.registration_id, registration_id);
        assert!(matches!(request.action, PollingAction::Stop));

        // Sanity check that the event really flowed through.
        let event = events.try_recv().expect("enriched event should be emitted");
        assert_eq!(event.registration_id, registration_id);
        assert!(matches!(
            event.event_source,
            EventSource::UPnPNotification { .. }
        ));
    }

    /// The enriched event must carry the notification's *arrival* instant, not
    /// the instant enrichment finished. Everything in between — the SID lookup,
    /// the XML parse, the channel hop — is latency, and counting it as part of
    /// the observation is what let a stale NOTIFY outrank a newer local write
    /// downstream in `sonos-state`.
    #[tokio::test]
    async fn test_enriched_event_carries_arrival_instant_not_processing_instant() {
        let (processor, detector, _requests, mut events) = test_processor();

        let registration_id = RegistrationId::new(1);
        // RFC 5737 TEST-NET-1.
        let pair = SpeakerServicePair::new(
            "192.0.2.100".parse().unwrap(),
            sonos_api::Service::AVTransport,
        );
        detector
            .register_subscription(registration_id, pair.clone())
            .await;

        // The notification arrives, then a delay stands in for the processing
        // latency between arrival and enrichment.
        let received_at = Instant::now();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let before_processing = Instant::now();

        processor
            .process_notification_for_registration(
                registration_id,
                &pair,
                "uuid:sub-1".to_string(),
                AVTRANSPORT_NOTIFY_XML,
                received_at,
            )
            .await
            .expect("notification should process");

        let event = events.try_recv().expect("enriched event should be emitted");
        assert_eq!(
            event.observed_at, received_at,
            "observed_at must be the arrival instant threaded in from the callback \
             server, not a fresh Instant::now() taken during enrichment"
        );
        assert!(
            event.observed_at < before_processing,
            "observed_at must precede the start of processing"
        );
    }
}
