//! Canonical AlarmClock service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use crate::SonosClient;

/// The AlarmClock variables the SDK reads.
///
/// An AlarmClock NOTIFY also carries the household's time zone, time servers,
/// clock generation, time and date formats and music-library refresh time.
/// Those reach consumers only as diagnostics.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `AlarmClockState::default()` and set the
/// fields you need:
///
/// ```
/// use sonos_api::services::alarm_clock::state::AlarmClockState;
///
/// let mut state = AlarmClockState::default();
/// state.alarm_list_version = Some("RINCON_000E583FEE3401400:7".to_string());
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct AlarmClockState {
    /// Household-wide alarm-list version (`AlarmListVersion`),
    /// `<UUID of the speaker that made the last edit>:<counter>`. The counter
    /// rises on every alarm created, changed or deleted, on any speaker; `0`
    /// means the list was never edited. The list itself comes from
    /// `ListAlarms`.
    pub alarm_list_version: Option<String>,
}

/// Poll a speaker for its AlarmClock state.
///
/// One request, `ListAlarms`, whose `CurrentAlarmListVersion` is the evented
/// `AlarmListVersion`.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<AlarmClockState> {
    let alarms = client.execute_enhanced(ip, super::list_alarms_operation().build()?)?;

    Ok(AlarmClockState {
        alarm_list_version: Some(alarms.current_alarm_list_version),
    })
}
