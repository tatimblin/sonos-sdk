//! Reading a service's state for polling.
//!
//! Each service delegates to its sonos-api `state::poll()` function, which produces the
//! same canonical State type a UPnP event's `into_state()` does, so polled and evented
//! updates are interchangeable downstream.
//!
//! Blocking I/O: sonos-api uses `ureq` (blocking HTTP), so every poll runs on
//! `tokio::task::spawn_blocking` to avoid starving the async runtime.

use sonos_api::services::{
    alarm_clock, audio_in, av_transport, content_directory, device_properties,
    group_management::state::GroupManagementState, group_rendering_control, ht_control, queue,
    rendering_control, zone_group_topology,
};
use std::net::IpAddr;

use sonos_api::{ApiError, Service, SonosClient};

use crate::error::{PollingError, PollingResult};
use crate::events::types::EventData;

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
    /// A poller that talks to real speakers. Its polls go out even to a speaker in
    /// sonos-api's unreachable memo: polling is how a registration notices the
    /// speaker is back, and its own backoff already paces the attempts.
    pub(crate) fn new() -> Self {
        Self::Sonos(SonosClient::new().always_attempting())
    }

    /// Poll the current state of `service` on the speaker at `ip`.
    pub(crate) async fn poll(&self, ip: IpAddr, service: Service) -> PollingResult<EventData> {
        match self {
            Self::Sonos(client) => poll_sonos(client, ip, service).await,
            #[cfg(test)]
            Self::Fake(poll) => poll().await,
        }
    }
}

/// Poll a real speaker on the blocking pool.
async fn poll_sonos(
    client: &SonosClient,
    ip: IpAddr,
    service: Service,
) -> PollingResult<EventData> {
    let poll: fn(&SonosClient, &str) -> Result<EventData, ApiError> = match service {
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
            return Ok(EventData::GroupManagement(GroupManagementState::default()));
        }
        // GetZoneAttributes (zone name, icon, configuration), plus GetLEDState and
        // GetButtonLockState. The other variables have no Get action and poll as `None`.
        Service::DeviceProperties => {
            |client, ip| device_properties::state::poll(client, ip).map(EventData::DeviceProperties)
        }
        // One request (ListAlarms) for the alarm-list version.
        Service::AlarmClock => {
            |client, ip| alarm_clock::state::poll(client, ip).map(EventData::AlarmClock)
        }
        // One request (GetIRRepeaterState). TOSLinkConnected has no Get action and
        // polls as `None`.
        Service::HTControl => {
            |client, ip| ht_control::state::poll(client, ip).map(EventData::HTControl)
        }
        // Three requests (GetSystemUpdateID, and a one-object Browse of FV:2 and of
        // SQ: for their container versions). No action returns FavoritesUpdateID or
        // the other household versions, so they poll as `None`.
        Service::ContentDirectory => {
            |client, ip| content_directory::state::poll(client, ip).map(EventData::ContentDirectory)
        }
        // One request (GetLineInLevel). LineInConnected has no Get action and polls
        // as `None`.
        Service::AudioIn => |client, ip| audio_in::state::poll(client, ip).map(EventData::AudioIn),
        // One request: a one-object ContentDirectory Browse of Q:0, whose UpdateID
        // is the queue version a NOTIFY carries.
        Service::Queue => |client, ip| queue::state::poll(client, ip).map(EventData::Queue),
        // New-service wildcard: `Service` is #[non_exhaustive], so rustc does not flag a
        // new service here. Give it an arm above; until then no request goes out, and
        // the registration task logs the error at `debug` and backs off.
        _ => return Err(PollingError::Unsupported(service)),
    };

    let client = client.clone();
    let ip = ip.to_string();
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
        let ip = "203.0.113.80".parse().unwrap();

        let first = poller.poll(ip, Service::GroupManagement).await.unwrap();
        let second = poller.poll(ip, Service::GroupManagement).await.unwrap();
        assert_eq!(first, second, "GroupManagement should return stable state");
        assert!(matches!(first, EventData::GroupManagement(_)));
    }
}
