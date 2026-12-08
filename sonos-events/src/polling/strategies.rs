//! Reading a service's state for polling.
//!
//! Each service delegates to its sonos-api `state::poll()` function, which produces the
//! same canonical State type a UPnP event's `into_state()` does, so polled and evented
//! updates are interchangeable downstream.
//!
//! Blocking I/O: sonos-api uses `ureq` (blocking HTTP), so every poll runs on
//! `tokio::task::spawn_blocking` to avoid starving the async runtime.

use sonos_api::services::{
    av_transport, group_management::state::GroupManagementState, group_rendering_control,
    rendering_control, zone_group_topology,
};
use sonos_api::{ApiError, Service, SonosClient};

use crate::error::{PollingError, PollingResult};
use crate::events::types::EventData;
use crate::registry::SpeakerServicePair;

/// A poll that stands in for a speaker in tests.
#[cfg(test)]
pub(crate) type FakePoll = Box<
    dyn Fn()
            -> std::pin::Pin<Box<dyn std::future::Future<Output = PollingResult<EventData>> + Send>>
        + Send
        + Sync,
>;

/// Reads the current state of a speaker's service.
pub(crate) enum DeviceStatePoller {
    /// Polls real speakers over SOAP.
    Sonos(SonosClient),
    /// Answers every poll from a closure, with no network I/O.
    #[cfg(test)]
    Fake(FakePoll),
}

impl DeviceStatePoller {
    /// A poller that talks to real speakers.
    pub(crate) fn new() -> Self {
        Self::Sonos(SonosClient::new())
    }

    /// Poll the current state of `pair`'s service.
    pub(crate) async fn poll(&self, pair: &SpeakerServicePair) -> PollingResult<EventData> {
        match self {
            Self::Sonos(client) => poll_sonos(client, pair).await,
            #[cfg(test)]
            Self::Fake(poll) => poll().await,
        }
    }
}

/// Poll a real speaker on the blocking pool.
async fn poll_sonos(client: &SonosClient, pair: &SpeakerServicePair) -> PollingResult<EventData> {
    let poll: fn(&SonosClient, &str) -> Result<EventData, ApiError> = match pair.service {
        Service::AVTransport => {
            |client, ip| av_transport::state::poll(client, ip).map(EventData::AVTransport)
        }
        Service::RenderingControl => {
            |client, ip| rendering_control::state::poll(client, ip).map(EventData::RenderingControl)
        }
        Service::GroupRenderingControl => |client, ip| {
            group_rendering_control::state::poll(client, ip).map(EventData::GroupRenderingControl)
        },
        Service::ZoneGroupTopology => |client, ip| {
            zone_group_topology::state::poll(client, ip).map(EventData::ZoneGroupTopology)
        },
        // GroupManagement is an action-only service with no Get operations, so there
        // is nothing to read. A constant empty state means the first poll emits one
        // all-`None` event and no change is ever detected after it; the sonos-state
        // decoder ignores GroupManagement events anyway.
        Service::GroupManagement => {
            return Ok(EventData::GroupManagement(GroupManagementState {
                group_coordinator_is_local: None,
                local_group_uuid: None,
                reset_volume_after: None,
                virtual_line_in_group_id: None,
                volume_av_transport_uri: None,
            }));
        }
    };

    let client = client.clone();
    let ip = pair.speaker_ip.to_string();
    tokio::task::spawn_blocking(move || poll(&client, &ip))
        .await
        .map_err(|e| PollingError::TaskFailed(format!("polling task panicked: {e}")))?
        .map_err(|e| PollingError::Network(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_group_management_poll_is_stable_and_offline() {
        let poller = DeviceStatePoller::new();
        // RFC 5737 TEST-NET-3: a request to it would time out, not answer.
        let pair =
            SpeakerServicePair::new("203.0.113.80".parse().unwrap(), Service::GroupManagement);

        let first = poller.poll(&pair).await.unwrap();
        let second = poller.poll(&pair).await.unwrap();
        assert_eq!(first, second, "GroupManagement should return stable state");
        assert!(matches!(first, EventData::GroupManagement(_)));
    }
}
