//! AlarmClock service operations

use crate::operation::{
    define_operation_with_response, define_upnp_operation, response_field, xml_escape,
    OperationBuilder, UPnPOperation, ValidationError, ValidationLevel,
};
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
// ALARM SETTINGS (CreateAlarm and UpdateAlarm)
// =============================================================================

/// One alarm's settings, as `CreateAlarm` and `UpdateAlarm` take them
///
/// Each field is the UPnP argument of the same name, in the form
/// `ListAlarms` reports it. Building either operation validates them, so a
/// bad value fails before any network call.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AlarmSettings {
    /// When it starts, household local time, `hh:mm:ss` (`StartLocalTime`)
    pub start_local_time: String,
    /// How long it plays, `hh:mm:ss` (`Duration`)
    pub duration: String,
    /// `ONCE`, `WEEKDAYS`, `WEEKENDS`, `DAILY`, or `ON_` and the days it
    /// rings, `0` for Sunday to `6` for Saturday (`ON_135`) (`Recurrence`)
    pub recurrence: String,
    /// Whether it is switched on (`Enabled`)
    pub enabled: bool,
    /// UUID of the speaker it plays on, `RINCON_...` (`RoomUUID`)
    pub room_uuid: String,
    /// What it plays; `x-rincon-buzzer:0` is the Sonos chime (`ProgramURI`)
    pub program_uri: String,
    /// DIDL-Lite metadata of what it plays, empty for the chime
    /// (`ProgramMetaData`)
    pub program_metadata: String,
    /// `NORMAL`, `REPEAT_ALL`, `REPEAT_ONE`, `SHUFFLE_NOREPEAT`, `SHUFFLE` or
    /// `SHUFFLE_REPEAT_ONE` (`PlayMode`)
    pub play_mode: String,
    /// 0-100 (`Volume`)
    pub volume: u8,
    /// Whether the speakers grouped with the room play it too
    /// (`IncludeLinkedZones`)
    pub include_linked_zones: bool,
}

impl AlarmSettings {
    fn validate(&self) -> Result<(), ValidationError> {
        for (parameter, value) in [
            ("start_local_time", &self.start_local_time),
            ("duration", &self.duration),
        ] {
            if !is_clock_time(value) {
                return Err(ValidationError::Custom {
                    parameter: parameter.to_string(),
                    message: format!("'{value}' is not a time of the form hh:mm:ss"),
                });
            }
        }
        if !is_recurrence(&self.recurrence) {
            return Err(ValidationError::Custom {
                parameter: "recurrence".to_string(),
                message: format!(
                    "'{}' is not ONCE, WEEKDAYS, WEEKENDS, DAILY or ON_ and the days 0-6",
                    self.recurrence
                ),
            });
        }
        if self.room_uuid.trim().is_empty() {
            return Err(ValidationError::invalid_value("room_uuid", &self.room_uuid));
        }
        match self.play_mode.as_str() {
            "NORMAL" | "REPEAT_ALL" | "REPEAT_ONE" | "SHUFFLE_NOREPEAT" | "SHUFFLE"
            | "SHUFFLE_REPEAT_ONE" => {}
            other => {
                return Err(ValidationError::Custom {
                    parameter: "play_mode".to_string(),
                    message: format!("'{other}' is not a play mode"),
                })
            }
        }
        if self.volume > 100 {
            return Err(ValidationError::range_error("volume", 0, 100, self.volume));
        }
        Ok(())
    }

    /// The arguments after `ID`, in the SCPD's order
    fn arguments(&self) -> String {
        let flag = |on: bool| if on { "1" } else { "0" };
        format!(
            "<StartLocalTime>{}</StartLocalTime><Duration>{}</Duration><Recurrence>{}</Recurrence>\
             <Enabled>{}</Enabled><RoomUUID>{}</RoomUUID><ProgramURI>{}</ProgramURI>\
             <ProgramMetaData>{}</ProgramMetaData><PlayMode>{}</PlayMode><Volume>{}</Volume>\
             <IncludeLinkedZones>{}</IncludeLinkedZones>",
            xml_escape(&self.start_local_time),
            xml_escape(&self.duration),
            xml_escape(&self.recurrence),
            flag(self.enabled),
            xml_escape(&self.room_uuid),
            xml_escape(&self.program_uri),
            xml_escape(&self.program_metadata),
            xml_escape(&self.play_mode),
            self.volume,
            flag(self.include_linked_zones),
        )
    }
}

/// `hh:mm:ss`, two digits each, within a day
fn is_clock_time(value: &str) -> bool {
    let parts: Vec<&str> = value.split(':').collect();
    let [h, m, s] = parts.as_slice() else {
        return false;
    };
    let field = |part: &str, max: u8| {
        part.len() == 2
            && part.bytes().all(|b| b.is_ascii_digit())
            && part.parse::<u8>().is_ok_and(|n| n <= max)
    };
    field(h, 23) && field(m, 59) && field(s, 59)
}

/// A recurrence Sonos accepts: a named one, or `ON_` and one to seven
/// distinct days `0`-`6`
fn is_recurrence(value: &str) -> bool {
    if matches!(value, "ONCE" | "WEEKDAYS" | "WEEKENDS" | "DAILY") {
        return true;
    }
    let Some(days) = value.strip_prefix("ON_") else {
        return false;
    };
    let mut seen = [false; 7];
    !days.is_empty()
        && days.bytes().all(|b| {
            let day = b.wrapping_sub(b'0') as usize;
            day < 7 && !std::mem::replace(&mut seen[day], true)
        })
}

// =============================================================================
// CREATE ALARM
// =============================================================================

/// Request for [`CreateAlarmOperation`]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CreateAlarmOperationRequest {
    pub settings: AlarmSettings,
}

impl Validate for CreateAlarmOperationRequest {
    fn validate_basic(&self) -> Result<(), ValidationError> {
        self.settings.validate()
    }
}

/// `CreateAlarm`'s answer
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct CreateAlarmResponse {
    /// The new alarm's id (`AssignedID`)
    pub assigned_id: u32,
}

/// Add an alarm to the household's list
pub struct CreateAlarmOperation;

impl UPnPOperation for CreateAlarmOperation {
    type Request = CreateAlarmOperationRequest;
    type Response = CreateAlarmResponse;

    const SERVICE: crate::Service = crate::Service::AlarmClock;
    const ACTION: &'static str = "CreateAlarm";

    fn build_payload(request: &Self::Request) -> Result<String, ValidationError> {
        request.validate(ValidationLevel::Basic)?;
        Ok(request.settings.arguments())
    }

    fn parse_response(xml: &str) -> Result<Self::Response, crate::ApiError> {
        Ok(CreateAlarmResponse {
            assigned_id: response_field(xml, "AssignedID"),
        })
    }
}

/// Create a `CreateAlarm` operation builder
pub fn create_alarm_operation(settings: AlarmSettings) -> OperationBuilder<CreateAlarmOperation> {
    OperationBuilder::new(CreateAlarmOperationRequest { settings })
}

pub use create_alarm_operation as create_alarm;

// =============================================================================
// UPDATE ALARM
// =============================================================================

/// Request for [`UpdateAlarmOperation`]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UpdateAlarmOperationRequest {
    /// The alarm to change (`ID`)
    pub id: u32,
    /// Every setting it should have afterwards
    pub settings: AlarmSettings,
}

impl Validate for UpdateAlarmOperationRequest {
    fn validate_basic(&self) -> Result<(), ValidationError> {
        self.settings.validate()
    }
}

/// Replace every setting of one alarm
pub struct UpdateAlarmOperation;

impl UPnPOperation for UpdateAlarmOperation {
    type Request = UpdateAlarmOperationRequest;
    type Response = ();

    const SERVICE: crate::Service = crate::Service::AlarmClock;
    const ACTION: &'static str = "UpdateAlarm";

    fn build_payload(request: &Self::Request) -> Result<String, ValidationError> {
        request.validate(ValidationLevel::Basic)?;
        Ok(format!(
            "<ID>{}</ID>{}",
            request.id,
            request.settings.arguments()
        ))
    }

    fn parse_response(_xml: &str) -> Result<Self::Response, crate::ApiError> {
        Ok(())
    }
}

/// Create an `UpdateAlarm` operation builder
pub fn update_alarm_operation(
    id: u32,
    settings: AlarmSettings,
) -> OperationBuilder<UpdateAlarmOperation> {
    OperationBuilder::new(UpdateAlarmOperationRequest { id, settings })
}

pub use update_alarm_operation as update_alarm;

// =============================================================================
// DESTROY ALARM
// =============================================================================

define_upnp_operation! {
    operation: DestroyAlarmOperation,
    action: "DestroyAlarm",
    service: AlarmClock,
    request: {
        id: u32,
    },
    response: (),
    // The SCPD's only argument is ID: no InstanceID.
    payload: |req| format!("<ID>{}</ID>", req.id),
    parse: |_xml| Ok(()),
}

impl Validate for DestroyAlarmOperationRequest {}

pub use destroy_alarm_operation as destroy_alarm;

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

    fn weekday_chime() -> AlarmSettings {
        AlarmSettings {
            start_local_time: "07:00:00".into(),
            duration: "02:00:00".into(),
            recurrence: "ON_135".into(),
            enabled: true,
            room_uuid: "RINCON_000E58334A8601400".into(),
            program_uri: "x-rincon-buzzer:0".into(),
            program_metadata: "<DIDL-Lite></DIDL-Lite>".into(),
            play_mode: "SHUFFLE_NOREPEAT".into(),
            volume: 25,
            include_linked_zones: false,
        }
    }

    /// The SCPD's arguments, in its order, with no InstanceID
    const WEEKDAY_CHIME_ARGS: &str = "<StartLocalTime>07:00:00</StartLocalTime><Duration>02:00:00</Duration><Recurrence>ON_135</Recurrence><Enabled>1</Enabled><RoomUUID>RINCON_000E58334A8601400</RoomUUID><ProgramURI>x-rincon-buzzer:0</ProgramURI><ProgramMetaData>&lt;DIDL-Lite&gt;&lt;/DIDL-Lite&gt;</ProgramMetaData><PlayMode>SHUFFLE_NOREPEAT</PlayMode><Volume>25</Volume><IncludeLinkedZones>0</IncludeLinkedZones>";

    #[test]
    fn create_alarm_sends_every_setting_in_scpd_order() {
        let request = create_alarm(weekday_chime()).build().unwrap();
        assert_eq!(request.action(), "CreateAlarm");
        assert_eq!(
            CreateAlarmOperation::build_payload(request.request()).unwrap(),
            WEEKDAY_CHIME_ARGS
        );
    }

    #[test]
    fn create_alarm_reads_the_assigned_id() {
        let xml = r#"<u:CreateAlarmResponse xmlns:u="urn:schemas-upnp-org:service:AlarmClock:1"><AssignedID>17</AssignedID></u:CreateAlarmResponse>"#;
        let response = CreateAlarmOperation::parse_response(xml).unwrap();
        assert_eq!(response.assigned_id, 17);
    }

    #[test]
    fn update_alarm_sends_the_id_then_every_setting() {
        let request = update_alarm(17, weekday_chime()).build().unwrap();
        assert_eq!(request.action(), "UpdateAlarm");
        assert_eq!(
            UpdateAlarmOperation::build_payload(request.request()).unwrap(),
            format!("<ID>17</ID>{WEEKDAY_CHIME_ARGS}")
        );
    }

    #[test]
    fn destroy_alarm_sends_only_the_id() {
        let request = destroy_alarm(17).build().unwrap();
        assert_eq!(request.action(), "DestroyAlarm");
        assert_eq!(
            DestroyAlarmOperation::build_payload(request.request()).unwrap(),
            "<ID>17</ID>"
        );
    }

    #[test]
    fn alarm_settings_accept_every_recurrence_and_play_mode_sonos_uses() {
        for recurrence in [
            "ONCE",
            "WEEKDAYS",
            "WEEKENDS",
            "DAILY",
            "ON_0",
            "ON_0123456",
        ] {
            let settings = AlarmSettings {
                recurrence: recurrence.into(),
                ..weekday_chime()
            };
            assert!(create_alarm(settings).build().is_ok(), "{recurrence}");
        }
        for play_mode in [
            "NORMAL",
            "REPEAT_ALL",
            "REPEAT_ONE",
            "SHUFFLE_NOREPEAT",
            "SHUFFLE",
            "SHUFFLE_REPEAT_ONE",
        ] {
            let settings = AlarmSettings {
                play_mode: play_mode.into(),
                ..weekday_chime()
            };
            assert!(create_alarm(settings).build().is_ok(), "{play_mode}");
        }
        let edges = AlarmSettings {
            start_local_time: "23:59:59".into(),
            duration: "00:00:00".into(),
            volume: 100,
            ..weekday_chime()
        };
        assert!(update_alarm(1, edges).build().is_ok());
    }

    #[test]
    fn alarm_settings_refuse_bad_values_before_any_request() {
        type Edit = fn(&mut AlarmSettings);
        let cases: [(&str, Edit); 14] = [
            ("7:00:00", |s| s.start_local_time = "7:00:00".into()),
            ("24:00:00", |s| s.start_local_time = "24:00:00".into()),
            ("07:60:00", |s| s.start_local_time = "07:60:00".into()),
            ("07:00", |s| s.start_local_time = "07:00".into()),
            ("+1:00:00", |s| s.duration = "+1:00:00".into()),
            ("01:00:60", |s| s.duration = "01:00:60".into()),
            ("HOURLY", |s| s.recurrence = "HOURLY".into()),
            ("ON_", |s| s.recurrence = "ON_".into()),
            ("ON_7", |s| s.recurrence = "ON_7".into()),
            ("ON_11", |s| s.recurrence = "ON_11".into()),
            ("weekdays", |s| s.recurrence = "weekdays".into()),
            ("room", |s| s.room_uuid = " ".into()),
            ("play mode", |s| s.play_mode = "Shuffle".into()),
            ("volume", |s| s.volume = 101),
        ];
        for (name, edit) in cases {
            let mut settings = weekday_chime();
            edit(&mut settings);
            assert!(
                create_alarm(settings.clone()).build().is_err(),
                "create {name}"
            );
            assert!(update_alarm(1, settings).build().is_err(), "update {name}");
        }
    }

    #[test]
    fn list_alarms_is_an_alarm_clock_action() {
        let op = list_alarms().build().unwrap();
        assert_eq!(op.action(), "ListAlarms");
        assert_eq!(ListAlarmsOperation::SERVICE, SERVICE);
        assert_eq!(SERVICE, crate::Service::AlarmClock);
    }
}
