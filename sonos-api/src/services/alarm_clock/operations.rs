//! AlarmClock service operations

use crate::operation::define_operation_with_response;
use crate::Validate;

// =============================================================================
// LIST ALARMS
// =============================================================================

define_operation_with_response! {
    operation: ListAlarmsOperation,
    action: "ListAlarms",
    service: AlarmClock,
    request: {},
    response: ListAlarmsResponse {
        current_alarm_list: String,
        current_alarm_list_version: String,
    },
    xml_mapping: {
        current_alarm_list: "CurrentAlarmList",
        current_alarm_list_version: "CurrentAlarmListVersion",
    },
}

impl Validate for ListAlarmsOperationRequest {}

pub use list_alarms_operation as list_alarms;

// =============================================================================
// SERVICE CONSTANT AND SUBSCRIPTION HELPERS
// =============================================================================

/// Service constant for AlarmClock
pub const SERVICE: crate::Service = crate::Service::AlarmClock;

/// Subscribe to AlarmClock events
pub fn subscribe(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe(ip, SERVICE, callback_url)
}

/// Subscribe to AlarmClock events with custom timeout
pub fn subscribe_with_timeout(
    client: &crate::SonosClient,
    ip: &str,
    callback_url: &str,
    timeout_seconds: u32,
) -> crate::Result<crate::ManagedSubscription> {
    client.subscribe_with_timeout(ip, SERVICE, callback_url, timeout_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::UPnPOperation;

    #[test]
    fn list_alarms_reads_the_list_and_its_version() {
        // A Playbar's answer (2026-12-09). The household had no alarms, so
        // the one in the list is made up.
        let xml = r#"<u:ListAlarmsResponse xmlns:u="urn:schemas-upnp-org:service:AlarmClock:1"><CurrentAlarmList>&lt;Alarms&gt;&lt;Alarm ID="4" StartTime="07:00:00"/&gt;&lt;/Alarms&gt;</CurrentAlarmList><CurrentAlarmListVersion>RINCON_5CAAFDAE58BD01400:3</CurrentAlarmListVersion></u:ListAlarmsResponse>"#;

        let response = ListAlarmsOperation::parse_response(xml).unwrap();

        assert_eq!(
            response.current_alarm_list,
            r#"<Alarms><Alarm ID="4" StartTime="07:00:00"/></Alarms>"#
        );
        assert_eq!(
            response.current_alarm_list_version,
            "RINCON_5CAAFDAE58BD01400:3"
        );
    }

    #[test]
    fn list_alarms_is_an_alarm_clock_action() {
        let op = list_alarms().build().unwrap();
        assert_eq!(op.action(), "ListAlarms");
        assert_eq!(ListAlarmsOperation::SERVICE, SERVICE);
        assert_eq!(SERVICE, crate::Service::AlarmClock);
    }
}
