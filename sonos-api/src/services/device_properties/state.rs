//! Canonical DeviceProperties service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use crate::SonosClient;

/// The DeviceProperties variables the SDK reads.
///
/// Every DeviceProperties NOTIFY is a full dump of 25 to 28 variables. This
/// models the ones the SDK uses or will type; the rest (network, Trueplay
/// calibration id, orientation, ...) reach consumers only as diagnostics.
///
/// Status light and button lock are not evented at all: changing either sends
/// a NOTIFY whose variables are all unchanged, so their values must be fetched
/// with `GetLEDState` / `GetButtonLockState`. Only `poll()` fills them.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `DevicePropertiesState::default()` (every
/// field empty) and set the fields you need:
///
/// ```
/// use sonos_api::services::device_properties::state::DevicePropertiesState;
///
/// let mut state = DevicePropertiesState::default();
/// state.zone_name = Some("Kitchen".to_string());
/// ```
///
/// A struct literal does not compile:
///
/// ```compile_fail
/// use sonos_api::services::device_properties::state::DevicePropertiesState;
///
/// let state = DevicePropertiesState {
///     zone_name: Some("Kitchen".to_string()),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct DevicePropertiesState {
    /// Room name (`ZoneName`). A bonded satellite reports its room's name.
    pub zone_name: Option<String>,

    /// Legacy room icon (`Icon`), empty on current firmware
    pub icon: Option<String>,

    /// Zone configuration code (`Configuration`)
    pub configuration: Option<String>,

    /// Whether the speaker is hidden from the room list (`Invisible`): a
    /// bonded satellite or a stereo pair's secondary
    pub invisible: Option<bool>,

    /// Whether the device is a Boost or Bridge (`IsZoneBridge`). Players do
    /// not send it.
    pub is_zone_bridge: Option<bool>,

    /// Comma-separated `key:value` pairs (`MoreInfo`): battery levels on a
    /// portable speaker (`BattPct:100,...`), `TargetRoomName:<room>` on others
    pub more_info: Option<String>,

    /// Stereo-pair channel map (`ChannelMapSet`), `uuid:LF,LF;uuid:RF,RF`;
    /// empty when the speaker is not paired
    pub channel_map_set: Option<String>,

    /// Home-theater channel map (`HTSatChanMapSet`), `uuid:LF,RF;uuid:LR;...`;
    /// empty without satellites. Players without a home-theater role do not send it.
    pub ht_sat_chan_map_set: Option<String>,

    /// Whether the microphone is on (`MicEnabled`). Only voice-capable
    /// speakers send it.
    pub mic_enabled: Option<bool>,

    /// Household-wide settings-replication counters (`SettingsReplicationState`),
    /// `RINCON_…,<counter>` pairs. Every speaker reports the same list, and a
    /// settings change on any speaker sends a NOTIFY to every DeviceProperties
    /// subscriber that differs only here.
    pub settings_replication_state: Option<String>,

    /// Whether the status light is on (`GetLEDState`). Not evented: only
    /// `poll()` fills it, and a NOTIFY leaves it `None`.
    pub led_state: Option<bool>,

    /// Whether the physical buttons are locked (`GetButtonLockState`). Not
    /// evented: only `poll()` fills it, and a NOTIFY leaves it `None`.
    pub button_lock_state: Option<bool>,
}

/// Poll a speaker for its DeviceProperties state.
///
/// `GetZoneAttributes` fills `zone_name`, `icon` and `configuration`;
/// `GetLEDState` and `GetButtonLockState` (optional: `None` on failure) fill
/// `led_state` and `button_lock_state`. No action returns the other fields, so
/// they poll as `None`.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<DevicePropertiesState> {
    let zone = client.execute_enhanced(ip, super::get_zone_attributes_operation().build()?)?;
    let led = crate::services::poll_optional(client, ip, super::get_led_state_operation().build());
    let button_lock = crate::services::poll_optional(
        client,
        ip,
        super::get_button_lock_state_operation().build(),
    );

    Ok(DevicePropertiesState {
        zone_name: Some(zone.current_zone_name),
        icon: Some(zone.current_icon),
        configuration: Some(zone.current_configuration),
        led_state: led.map(|r| r.current_led_state),
        button_lock_state: button_lock.map(|r| r.current_button_lock_state),
        ..Default::default()
    })
}
