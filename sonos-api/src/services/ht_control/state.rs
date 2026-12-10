//! Canonical HTControl service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use crate::SonosClient;

/// The HTControl variables the SDK reads: both evented ones.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `HTControlState::default()` and set the
/// fields you need:
///
/// ```
/// use sonos_api::services::ht_control::state::HTControlState;
///
/// let mut state = HTControlState::default();
/// state.toslink_connected = Some(true);
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct HTControlState {
    /// Whether an optical (TOSLINK) cable is plugged into the speaker's
    /// optical input (`TOSLinkConnected`). No action returns it: only a
    /// NOTIFY fills it, and a poll leaves it `None`.
    pub toslink_connected: Option<bool>,

    /// IR repeater mode (`IRRepeaterState`): `On`, `Off` or `Disabled`.
    pub ir_repeater_state: Option<String>,
}

/// Poll a speaker for its HTControl state.
///
/// One request, `GetIRRepeaterState`. `toslink_connected` has no Get action
/// and polls as `None`.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<HTControlState> {
    let ir = client.execute_enhanced(ip, super::get_ir_repeater_state().build()?)?;

    Ok(HTControlState {
        toslink_connected: None,
        ir_repeater_state: Some(ir.current_ir_repeater_state),
    })
}
