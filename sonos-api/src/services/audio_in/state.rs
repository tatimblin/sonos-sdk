//! Canonical AudioIn service state type.
//!
//! Used by both UPnP event streaming (via `into_state()`) and polling (via `poll()`).

use serde::{Deserialize, Serialize};

use crate::SonosClient;

/// The AudioIn variables the SDK reads.
///
/// `#[non_exhaustive]`, so a new event variable is not a breaking change.
/// Outside this crate, start from `AudioInState::default()` and set the
/// fields you need:
///
/// ```
/// use sonos_api::services::audio_in::state::AudioInState;
///
/// let mut state = AudioInState::default();
/// state.line_in_connected = Some(true);
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct AudioInState {
    /// Whether a cable is plugged into the line-in jack (`LineInConnected`).
    /// No action returns it: only a NOTIFY fills it, and a poll leaves it
    /// `None`.
    pub line_in_connected: Option<bool>,

    /// Left channel line-in level (`LeftLineInLevel`).
    pub left_line_in_level: Option<i32>,

    /// Right channel line-in level (`RightLineInLevel`).
    pub right_line_in_level: Option<i32>,
}

/// Poll a speaker for its AudioIn state.
///
/// One request, `GetLineInLevel`. `line_in_connected` has no Get action and
/// polls as `None`.
pub fn poll(client: &SonosClient, ip: &str) -> crate::Result<AudioInState> {
    let level = client.execute_enhanced(ip, super::get_line_in_level().build()?)?;

    Ok(AudioInState {
        line_in_connected: None,
        left_line_in_level: Some(level.current_left_line_in_level),
        right_line_in_level: Some(level.current_right_line_in_level),
    })
}
