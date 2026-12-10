//! Drops the DeviceProperties NOTIFYs that only say a household setting changed.
//!
//! `SettingsReplicationState` is a household-wide list of counters. A settings
//! change on any speaker bumps it on every speaker, and every DeviceProperties
//! subscriber gets a full NOTIFY whose only difference is that list. Nothing in
//! such a NOTIFY is news about the speaker that sent it, so it is dropped before
//! diagnostics, decoding and refresh triggers see it.
//!
//! A NOTIFY in which nothing changed at all is kept: that is how a speaker says
//! its status light or button lock changed, since neither is evented.

use std::collections::HashMap;
use std::net::IpAddr;

use sonos_api::Service;
use sonos_events::{EnrichedEvent, RegistrationId};

use crate::diagnostic::{raw_variables, RawVariable};

const SETTINGS_REPLICATION_STATE: &str = "SettingsReplicationState";

/// The last DeviceProperties NOTIFY seen from each speaker.
#[derive(Default)]
pub(crate) struct ReplicationFilter {
    last: HashMap<IpAddr, LastNotify>,
}

struct LastNotify {
    /// A new subscription's first NOTIFY is never dropped.
    registration: RegistrationId,
    counters: Option<String>,
    /// Every other variable, in document order.
    rest: Vec<RawVariable>,
}

impl ReplicationFilter {
    /// Whether `event` is a DeviceProperties NOTIFY that differs from its
    /// subscription's previous one only in `SettingsReplicationState`.
    pub(crate) fn is_replication_only(&mut self, event: &EnrichedEvent) -> bool {
        if event.service != Service::DeviceProperties {
            return false;
        }
        let Some(body) = &event.notify_body else {
            return false;
        };
        let (counters, rest): (Vec<_>, Vec<_>) = raw_variables(event.service, body)
            .into_iter()
            .partition(|raw| raw.variable == SETTINGS_REPLICATION_STATE);
        let next = LastNotify {
            registration: event.registration_id,
            counters: counters.into_iter().next().map(|raw| raw.value),
            rest,
        };
        let replication_only = self.last.get(&event.speaker_ip).is_some_and(|last| {
            last.registration == next.registration
                && last.rest == next.rest
                && last.counters != next.counters
        });
        self.last.insert(event.speaker_ip, next);
        replication_only
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use sonos_api::services::device_properties::state::DevicePropertiesState;
    use sonos_events::{EventData, EventSource};

    use super::*;

    const IP: [u8; 4] = [192, 0, 2, 1];

    /// A DeviceProperties NOTIFY on registration `registration`.
    fn notify(registration: u64, counters: &str, zone_name: &str) -> EnrichedEvent {
        let mut event = EnrichedEvent::observed_at(
            RegistrationId::new(registration),
            IpAddr::from(IP),
            Service::DeviceProperties,
            EventSource::UPnPNotification {
                subscription_id: "uuid:sub".into(),
            },
            EventData::DeviceProperties(DevicePropertiesState::default()),
            Instant::now(),
        );
        event.notify_body = Some(format!(
            r#"<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0"><e:property><ZoneName>{zone_name}</ZoneName></e:property><e:property><SettingsReplicationState>{counters}</SettingsReplicationState></e:property></e:propertyset>"#
        ));
        event
    }

    /// Whether each event in turn is dropped.
    fn dropped(events: &[EnrichedEvent]) -> Vec<bool> {
        let mut filter = ReplicationFilter::default();
        events
            .iter()
            .map(|event| filter.is_replication_only(event))
            .collect()
    }

    #[test]
    fn drops_a_notify_that_only_bumps_the_counters() {
        let events = [notify(1, "R_A,4", "Den"), notify(1, "R_A,5", "Den")];
        assert_eq!(dropped(&events), [false, true]);
    }

    /// A status light or button lock change.
    #[test]
    fn keeps_a_notify_in_which_nothing_changed() {
        let events = [notify(1, "R_A,4", "Den"), notify(1, "R_A,4", "Den")];
        assert_eq!(dropped(&events), [false, false]);
    }

    #[test]
    fn keeps_a_notify_that_also_changes_another_variable() {
        let events = [notify(1, "R_A,4", "Den"), notify(1, "R_A,5", "Study")];
        assert_eq!(dropped(&events), [false, false]);
    }

    #[test]
    fn keeps_a_new_subscriptions_first_notify() {
        let events = [notify(1, "R_A,4", "Den"), notify(2, "R_A,5", "Den")];
        assert_eq!(dropped(&events), [false, false]);
    }

    #[test]
    fn ignores_other_services() {
        let mut first = notify(1, "R_A,4", "Den");
        let mut second = notify(1, "R_A,5", "Den");
        first.service = Service::RenderingControl;
        second.service = Service::RenderingControl;
        assert_eq!(dropped(&[first, second]), [false, false]);
    }
}
