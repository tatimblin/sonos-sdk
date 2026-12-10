//! Property handles for DOM-like property access
//!
//! This module provides the `PropertyHandle<P>` generic type and type aliases
//! for all supported property types.

mod handles;

// Re-export the generic PropertyHandle, SpeakerContext, and the Fetchable/Settable traits
pub use handles::{Fetchable, PropertyHandle, Settable, SpeakerContext};

// Re-export group property handle types
pub use handles::{GroupContext, GroupFetchable, GroupPropertyHandle, GroupSettable};

// Re-export watch handle types
pub use handles::{DiagnosticsHandle, WatchHandle, WatchMode};

// Re-export type aliases for all property handles
pub use handles::{
    AlarmRunningHandle, AlarmsHandle, AudioDelayHandle, BalanceHandle, BassHandle, BatteryHandle,
    BondedSetHandle, ButtonLockHandle, CrossfadeModeHandle, CurrentTrackHandle, FavoritesHandle,
    GroupMembershipHandle, GroupMuteHandle, GroupNameHandle, GroupVolumeChangeableHandle,
    GroupVolumeHandle, HeightChannelLevelHandle, IrRepeaterHandle, LedFeedbackHandle,
    LineInConnectedHandle, LineInLevelHandle, LoudnessHandle, MediaSourceHandle, MicEnabledHandle,
    MusicSurroundLevelHandle, MuteHandle, NextTrackHandle, NightModeHandle, OpticalConnectedHandle,
    OutputFixedHandle, PlayModeHandle, PlaybackStateHandle, PlaylistsHandle, PositionHandle,
    QueueHandle, QueuePositionHandle, RoomNameHandle, SleepTimerHandle, SnoozeRunningHandle,
    SoftwareUpdateHandle, SoftwareVersionHandle, SpeechEnhanceEnabledHandle,
    SpeechEnhancementHandle, StatusLightHandle, SubEnabledHandle, SubLevelHandle,
    SurroundEnabledHandle, SurroundLevelHandle, SurroundModeHandle, TransportActionsHandle,
    TransportStatusHandle, TrebleHandle, TrueplayAvailableHandle, TrueplayHandle,
    ValidPlayModesHandle, VolumeHandle,
};
