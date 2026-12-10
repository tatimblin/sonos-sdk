/// Represents the different UPnP services exposed by Sonos devices
///
/// Each service provides a specific set of operations for controlling different
/// aspects of the Sonos device functionality.
///
/// `#[non_exhaustive]`, so adding a service is not a breaking change. A `match`
/// outside this crate needs a wildcard arm:
///
/// ```
/// use sonos_api::Service;
///
/// fn has_get_operations(service: Service) -> bool {
///     match service {
///         Service::GroupManagement => false,
///         _ => true,
///     }
/// }
/// assert!(has_get_operations(Service::AVTransport));
/// ```
///
/// Without one, it does not compile:
///
/// ```compile_fail
/// use sonos_api::Service;
///
/// fn label(service: Service) -> &'static str {
///     match service {
///         Service::AVTransport => "AVTransport",
///         Service::RenderingControl => "RenderingControl",
///         Service::GroupRenderingControl => "GroupRenderingControl",
///         Service::ZoneGroupTopology => "ZoneGroupTopology",
///         Service::GroupManagement => "GroupManagement",
///         Service::DeviceProperties => "DeviceProperties",
///         Service::AlarmClock => "AlarmClock",
///         Service::HTControl => "HTControl",
///         Service::ContentDirectory => "ContentDirectory",
///         Service::AudioIn => "AudioIn",
///         Service::Queue => "Queue",
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Service {
    /// AVTransport service - Controls playback (play, pause, stop, seek, etc.)
    AVTransport,

    /// RenderingControl service - Controls audio rendering (volume, mute, etc.)
    RenderingControl,

    /// GroupRenderingControl service - Controls group-wide audio settings
    GroupRenderingControl,

    /// ZoneGroupTopology service - Manages speaker grouping and topology
    ZoneGroupTopology,

    /// GroupManagement service - Manages speaker group membership operations
    GroupManagement,

    /// DeviceProperties service - One speaker's own settings and identity
    /// (room name, bonding, status light, button lock, microphone)
    DeviceProperties,

    /// AlarmClock service - The household's alarms and clock settings
    AlarmClock,

    /// HTControl service - A home-theater speaker's TV inputs and IR remote
    /// (optical input, IR repeater). Only home-theater speakers (soundbars,
    /// Amp) serve it; others refuse its SUBSCRIBE with 503
    HTControl,

    /// ContentDirectory service - The speaker's media server: the queue,
    /// Sonos favorites and Sonos playlists, read with `Browse`. Satellites do
    /// not serve it
    ContentDirectory,

    /// AudioIn service - A speaker's analog line-in input (cable connected,
    /// input level). Only speakers with a line-in jack (Connect, Connect:Amp,
    /// Amp, Port, Play:5, Five, Era 100/300) serve it; others refuse its
    /// SUBSCRIBE with 503
    AudioIn,

    /// Queue service - The versions of the speaker's queues. Only its events
    /// are used: `ContentDirectory` `Browse` of `Q:0` reads the queue itself.
    /// A group plays its coordinator's queue. Satellites do not serve it
    Queue,
}

/// Contains the endpoint and service URI information for a UPnP service
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInfo {
    /// The HTTP endpoint path for this service (relative to device base URL)
    pub endpoint: &'static str,

    /// The UPnP service URI used in SOAP requests
    pub service_uri: &'static str,

    /// The HTTP event endpoint path for UPnP event subscriptions
    pub event_endpoint: &'static str,
}

/// Defines the subscription scope for UPnP services
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServiceScope {
    /// Per-speaker service - allows independent subscriptions on each speaker
    PerSpeaker,
    /// Per-network service - only one subscription should exist across entire network
    PerNetwork,
    /// Per-coordinator service - only run on speakers that are the coordinator for a group
    PerCoordinator,
}

impl Service {
    /// Get the name of this service as a string
    ///
    /// # Returns
    /// The service name as a string slice
    pub fn name(&self) -> &'static str {
        match self {
            Service::AVTransport => "AVTransport",
            Service::RenderingControl => "RenderingControl",
            Service::GroupRenderingControl => "GroupRenderingControl",
            Service::ZoneGroupTopology => "ZoneGroupTopology",
            Service::GroupManagement => "GroupManagement",
            Service::DeviceProperties => "DeviceProperties",
            Service::AlarmClock => "AlarmClock",
            Service::HTControl => "HTControl",
            Service::ContentDirectory => "ContentDirectory",
            Service::AudioIn => "AudioIn",
            Service::Queue => "Queue",
        }
    }

    /// Get the service information (endpoint and URI) for this service
    ///
    /// # Returns
    /// A `ServiceInfo` struct containing the endpoint path, service URI, and event endpoint
    pub fn info(&self) -> ServiceInfo {
        match self {
            Service::AVTransport => ServiceInfo {
                endpoint: "MediaRenderer/AVTransport/Control",
                service_uri: "urn:schemas-upnp-org:service:AVTransport:1",
                event_endpoint: "MediaRenderer/AVTransport/Event",
            },
            Service::RenderingControl => ServiceInfo {
                endpoint: "MediaRenderer/RenderingControl/Control",
                service_uri: "urn:schemas-upnp-org:service:RenderingControl:1",
                event_endpoint: "MediaRenderer/RenderingControl/Event",
            },
            Service::GroupRenderingControl => ServiceInfo {
                endpoint: "MediaRenderer/GroupRenderingControl/Control",
                service_uri: "urn:schemas-upnp-org:service:GroupRenderingControl:1",
                event_endpoint: "MediaRenderer/GroupRenderingControl/Event",
            },
            Service::ZoneGroupTopology => ServiceInfo {
                endpoint: "ZoneGroupTopology/Control",
                service_uri: "urn:schemas-upnp-org:service:ZoneGroupTopology:1",
                event_endpoint: "ZoneGroupTopology/Event",
            },
            Service::GroupManagement => ServiceInfo {
                endpoint: "GroupManagement/Control",
                service_uri: "urn:schemas-upnp-org:service:GroupManagement:1",
                event_endpoint: "GroupManagement/Event",
            },
            Service::DeviceProperties => ServiceInfo {
                endpoint: "DeviceProperties/Control",
                service_uri: "urn:schemas-upnp-org:service:DeviceProperties:1",
                event_endpoint: "DeviceProperties/Event",
            },
            Service::AlarmClock => ServiceInfo {
                endpoint: "AlarmClock/Control",
                service_uri: "urn:schemas-upnp-org:service:AlarmClock:1",
                event_endpoint: "AlarmClock/Event",
            },
            Service::HTControl => ServiceInfo {
                endpoint: "HTControl/Control",
                service_uri: "urn:schemas-upnp-org:service:HTControl:1",
                event_endpoint: "HTControl/Event",
            },
            Service::ContentDirectory => ServiceInfo {
                endpoint: "MediaServer/ContentDirectory/Control",
                service_uri: "urn:schemas-upnp-org:service:ContentDirectory:1",
                event_endpoint: "MediaServer/ContentDirectory/Event",
            },
            Service::AudioIn => ServiceInfo {
                endpoint: "AudioIn/Control",
                service_uri: "urn:schemas-upnp-org:service:AudioIn:1",
                event_endpoint: "AudioIn/Event",
            },
            Service::Queue => ServiceInfo {
                endpoint: "MediaRenderer/Queue/Control",
                service_uri: "urn:schemas-sonos-com:service:Queue:1",
                event_endpoint: "MediaRenderer/Queue/Event",
            },
        }
    }

    /// Get the subscription scope for this service
    ///
    /// # Returns
    /// A `ServiceScope` indicating whether this service should have per-speaker,
    /// per-network, or per-coordinator subscriptions
    pub fn scope(&self) -> ServiceScope {
        match self {
            Service::AVTransport => ServiceScope::PerCoordinator,
            Service::RenderingControl => ServiceScope::PerSpeaker,
            Service::GroupRenderingControl => ServiceScope::PerCoordinator,
            Service::ZoneGroupTopology => ServiceScope::PerNetwork,
            Service::GroupManagement => ServiceScope::PerCoordinator,
            Service::DeviceProperties => ServiceScope::PerSpeaker,
            Service::AlarmClock => ServiceScope::PerNetwork,
            Service::HTControl => ServiceScope::PerSpeaker,
            Service::ContentDirectory => ServiceScope::PerNetwork,
            Service::AudioIn => ServiceScope::PerSpeaker,
            Service::Queue => ServiceScope::PerCoordinator,
        }
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn test_service_scopes() {
        assert_eq!(Service::AVTransport.scope(), ServiceScope::PerCoordinator);
        assert_eq!(Service::RenderingControl.scope(), ServiceScope::PerSpeaker);
        assert_eq!(
            Service::GroupRenderingControl.scope(),
            ServiceScope::PerCoordinator
        );
        assert_eq!(Service::ZoneGroupTopology.scope(), ServiceScope::PerNetwork);
        assert_eq!(
            Service::GroupManagement.scope(),
            ServiceScope::PerCoordinator
        );
        assert_eq!(Service::DeviceProperties.scope(), ServiceScope::PerSpeaker);
        assert_eq!(Service::AlarmClock.scope(), ServiceScope::PerNetwork);
        assert_eq!(Service::HTControl.scope(), ServiceScope::PerSpeaker);
        assert_eq!(Service::ContentDirectory.scope(), ServiceScope::PerNetwork);
        assert_eq!(Service::AudioIn.scope(), ServiceScope::PerSpeaker);
        assert_eq!(Service::Queue.scope(), ServiceScope::PerCoordinator);
    }
}
