# Project Status

Service completion matrix and development roadmap for the Sonos SDK.

**Last updated:** 2026-12-09

## Service Completion Matrix

Tracks each Sonos UPnP service across the 4-layer SDK architecture (6 checkpoints).

**Status values:** Done | Partial _(see footnotes)_ | Stub _(placeholder, returns error)_ | None _(not started)_

### Active Services

| Service | API | Stream Events | Stream Polling | State Decoder | SDK Handles | SDK Fetch | SDK Actions |
|---|---|---|---|---|---|---|---|
| AVTransport | Done | Done | Done | Done | Done | Done | Done |
| RenderingControl | Done | Done | Done | Done | Done | Done | Done |
| GroupRenderingControl | Done | Done | Done | Done | Done | Partial [1] | Done |
| ZoneGroupTopology | Done | Done | Done | Done | Partial [2] | Partial [2] | — |
| GroupManagement | Done | Done | Done [3] | None | None | — | Deferred [4] |
| DeviceProperties | Partial [5] | Done | Partial [6] | Partial [7] | Partial [7] | Partial [7] | Partial [7] |
| AlarmClock | Partial [8] | Done | Done [9] | Done [10] | Done [11] | Done | Done [12] |
| HTControl | Partial [13] | Done | Partial [14] | Done | Done [15] | Partial [14] | Done [16] |
| ContentDirectory | Partial [17] | Done | Partial [18] | Partial [19] | Partial [20] | Done | None [21] |
| AudioIn | Partial [22] | Done | Partial [23] | Done | Done [24] | Partial [23] | None [25] |
| Queue | Partial [26] | Done | Done [27] | Done [28] | Done [29] | Done | — [30] |

**Footnotes:**

1. `GroupVolume` and `GroupMute` implement `GroupFetchable`; `GroupVolumeChangeable` is event-only and has no fetch path, as are AVTransport's `ValidPlayModes`, `NextTrack`, `AlarmRunning` and `SnoozeRunning` and DeviceProperties' `MicEnabled`
2. `GroupMembership`, `Battery`, `RoomName`, `SoftwareVersion` and `BondedSet` (from `HTSatChanMapSet`/`ChannelMapSet`) on Speaker; `GroupName` (`group.name`, the coordinator's `ZoneName` plus `+ N` for the other visible members, which is what Sonos sends as the coordinator's `ZoneGroupName`) on Group; `SoftwareUpdate` (`AvailableSoftwareUpdate`, the firmware update Sonos offers the household) on `SonosSystem::software_update()`, system-scoped like `Alarms`. `SoftwareUpdate` is event-only: the one action that returns it, `CheckForUpdate`, asks Sonos to check for updates, so it has no fetch and the poll (`GetZoneGroupState`) does not carry it. `Topology` is system-level with no SDK handle. The other `ZoneGroupState` attributes and ZoneGroupTopology variables are diagnostic-only ([Diagnostic-only variables](#diagnostic-only-variables)). `BootSeq` is not exposed on purpose: sonos-events reads each member's value from the topology event to renew a restarted speaker's subscriptions, but it also rises on a network rejoin, so it is no reboot signal for consumers. sonos-state no longer stores it (`StateManager::get_boot_seq` is removed: nothing read it, and the SDK groups over AVTransport, not GroupManagement's `AddMember`). A member's `BootSeq` stays readable on sonos-api's `ZoneGroupMemberInfo` and in the `ZoneGroupState` diagnostic. `<Satellite>` elements' `BootSeq` is not parsed: the SDK holds no subscription on a satellite, so there is nothing to renew; it is seen only in the `ZoneGroupState` diagnostic
3. GroupManagement is action-only (`AddMember`, `RemoveMember`, `ReportTrackBufferingResult`, `SetSourceAreaIds` — no Get operations); poller returns stable empty state so polling never emits spurious change events
4. The GroupManagement UPnP operations are unexposed in the SDK. The ergonomic group-lifecycle API is implemented over AVTransport instead: `Group::add_speaker` (`x-rincon:` via `SetAVTransportURI`), `Group::remove_speaker` and `Group::dissolve` (`BecomeCoordinatorOfStandaloneGroup`) in `sonos-sdk/src/group.rs`
5. `Service::DeviceProperties` (per-speaker), `DevicePropertiesEvent`/`DevicePropertiesState` and five operations: `GetZoneAttributes`, `GetLEDState`/`SetLEDState` and `GetButtonLockState`/`SetButtonLockState`. Other DeviceProperties actions are not added
6. Polls `GetZoneAttributes` (zone name, icon, configuration), `GetLEDState` and `GetButtonLockState`; the other modelled variables have no Get action and change only through NOTIFYs
7. `StatusLight` and `ButtonLock` on Speaker (`status_light`, `button_lock`: get, fetch, watch, set). Neither is evented: a change sends a NOTIFY in which nothing changed, so each watched one is fetched again after every DeviceProperties event. `MicEnabled` on Speaker (`mic_enabled`: get, watch) is read-only and event-only: no action returns or sets it, so it has no fetch, and a speaker without a microphone never sends it, so its value stays `None`. The other variables are diagnostic-only ([Diagnostic-only variables](#diagnostic-only-variables)); `ChannelMapSet` and `HTSatChanMapSet` are typed as `bonded_set`, read from ZoneGroupTopology instead (footnote 2). sonos-state drops NOTIFYs that only bump the household-wide `SettingsReplicationState`
8. `Service::AlarmClock` (per-network), `AlarmClockEvent`/`AlarmClockState` (`AlarmListVersion` only) and four operations: `ListAlarms`, `CreateAlarm`, `UpdateAlarm` and `DestroyAlarm`. The clock and time-zone actions are not added
9. Polls `ListAlarms` for `CurrentAlarmListVersion`
10. `Alarms` is the first system-scoped property (`Scope::System`): the store keeps one household copy. Events never carry the list; a moved `AlarmListVersion` counter refetches it (`Trigger::Counter`). The clock variables (time zone, time server, formats) are diagnostic-only ([Diagnostic-only variables](#diagnostic-only-variables))
11. `SonosSystem::alarms()`, a handle that reads and subscribes through the speaker with the lowest id
12. `SonosSystem::create_alarm`, `update_alarm`, `delete_alarm` and `set_alarm_enabled`, which send to the same speaker. Each validates the alarm (times `hh:mm:ss`, volume 0-100, a recurrence Sonos accepts) before any request. None writes the store: the write bumps `AlarmListVersion`, and a watched `alarms()` fetches the list again. Verified by payload and response unit tests only; no alarm was written to a live speaker
13. `Service::HTControl` (per-speaker), `HTControlEvent`/`HTControlState` (`TOSLinkConnected`, `IRRepeaterState`, the only evented variables) and four operations, `Get`/`SetIRRepeaterState` and `Get`/`SetLEDFeedbackState`. `IsRemoteConfigured` and the IR-learning actions are not added. Only home-theater speakers (soundbars, Amp) serve HTControl; others answer SUBSCRIBE with 503 and actions with HTTP 500
14. Polls `GetIRRepeaterState`. No action returns `TOSLinkConnected`, so `OpticalConnected` has no fetch and polls as `None`
15. `optical_connected` (`TOSLinkConnected`, get and watch) and `ir_repeater` (`IRRepeaterState`, get, fetch, watch) on Speaker, as `Option`s: `None` unless the model is a soundbar or the Amp (`serves_ht_control` in `sonos-sdk/src/speaker.rs`), so no speaker is subscribed to a service it refuses. `led_feedback` (`LEDFeedbackState`, get, fetch, set, watch) is not evented: a change sends no NOTIFY at all, so `watch()` fetches it once when it starts and a change made in another app is seen only by `fetch()`. `RemoteConfigured` (not evented) is not modelled ([Diagnostic-only variables](#diagnostic-only-variables))
16. `ir_repeater.set()` (`SetIRRepeaterState`) and `led_feedback.set()` (`SetLEDFeedbackState`). The IR-learning actions are not exposed
17. `Service::ContentDirectory` (per-network), `ContentDirectoryEvent`/`ContentDirectoryState` (`SystemUpdateID`, `ContainerUpdateIDs`, `FavoritesUpdateID`, `SavedQueuesUpdateID`) and two operations, `Browse` and `GetSystemUpdateID`. `browse_children(client, ip, object_id)` pages `Browse` 100 at a time until `TotalMatches`, and `DidlObject::parse_list` reads the DIDL-Lite of any container (queue, favorites, playlists). `CreateObject`, `DestroyObject`, `UpdateObject` and the music-library actions are not added. Satellites do not serve ContentDirectory
18. Polls `GetSystemUpdateID` and a one-object `Browse` of `FV:2` and of `SQ:`, reported as `ContainerUpdateIDs` `FV:2,<UpdateID>,SQ:,<UpdateID>`. No action returns `FavoritesUpdateID`, `SavedQueuesUpdateID` or the other household versions; under polling a watched `Favorites` or `Playlists` is read again when its container version moves
19. `Favorites` and `Playlists` (system-scoped, like `Alarms`): events never carry the lists; a moved `FavoritesUpdateID` counter reads favorites again with `Browse` of `FV:2`, a moved `SavedQueuesUpdateID` counter reads Sonos playlists again with `Browse` of `SQ:` (`Trigger::Counter`). The queue (`Q:0`) is modelled through the Queue service (footnote 28); the other variables are diagnostic-only ([Diagnostic-only variables](#diagnostic-only-variables))
20. `SonosSystem::favorites()` and `SonosSystem::playlists()`, handles on the speaker with the lowest id, like `alarms()`. A `Playlist` has no track count: `Browse` of `SQ:` does not give one
21. Read-only: no adding, renaming or removing favorites or playlists
22. `Service::AudioIn` (per-speaker), `AudioInEvent`/`AudioInState` (`LineInConnected`, `LeftLineInLevel`, `RightLineInLevel`) and two operations, `GetLineInLevel` and `SetLineInLevel` (each level 1 to 10, the range the Sonos app offers; the service description gives none). `GetAudioInputAttributes`, `SetAudioInputAttributes`, `SelectAudio` and `Start`/`StopTransmissionToGroup` are not added. Only speakers with a line-in jack serve AudioIn; others answer SUBSCRIBE with 503 and actions with HTTP 500
23. Polls `GetLineInLevel`. No action returns `LineInConnected`, so `LineInConnected` has no fetch and polls as `None`
24. `line_in_connected` (`LineInConnected`, get and watch) and `line_in_level` (`LeftLineInLevel`/`RightLineInLevel`, get, fetch, watch, set) on Speaker, as `Option`s: `None` unless the model has a line-in (`serves_audio_in` in `sonos-sdk/src/speaker.rs`: Connect, Connect:Amp, Amp, Port, Play:5, Five, Era 100/300). `AudioInputName` and `Icon` are diagnostic-only ([Diagnostic-only variables](#diagnostic-only-variables)). `Playing` is in the service description but no speaker has been seen to send it, so it is not modelled
25. `line_in_level.set()` sends `SetLineInLevel` and refuses a level outside 1 to 10 before any network call. There is no input-name setter: `AudioInputName` and `Icon` are not typed properties, so `SetAudioInputAttributes` has nothing to hang on
26. `Service::Queue` (per-coordinator: a group plays its coordinator's queue), `QueueEvent`/`QueueState` (the `UpdateID` of `QueueID` 0, the queue the transport plays) and no operations: ContentDirectory `Browse` of `Q:0` reads the tracks, and the AVTransport queue operations, sent to the coordinator, edit them. `Curated`, `QueueOwnerID` and `QueueID` 1 are diagnostic-only ([Diagnostic-only variables](#diagnostic-only-variables)). Satellites do not serve Queue
27. Polls a one-object ContentDirectory `Browse` of `Q:0`, whose `UpdateID` is the one Queue events carry
28. `Queue` and `QueueItem` (coordinator-owned, in `COORDINATOR_OWNED`): events never carry the tracks; a moved Queue `UpdateID` on the coordinator reads them again with `Browse` of `Q:0` (`Trigger::Counter`). A member's own `Q:0` is not the group's (live: 0 tracks, or a stale copy), so its Queue events are held like any per-coordinator event
29. `speaker.queue` (get, fetch, watch); `fetch()` pages `Browse` of `Q:0` on the coordinator, so it is not `Fetchable`. A new watch reads the queue (`REFRESHED_ON_WATCH`)
30. Queue edits are `Speaker` methods over AVTransport (`add_uri_to_queue`, `remove_track_from_queue`, `remove_all_tracks_from_queue`, ...). They run on the speaker they are called on, so they edit the group's queue only when called on the coordinator; a track's object ID is `Q:0/<position>`. The Queue service's own actions are not added

### Diagnostic-only variables

Evented variables of the active services that the SDK deliberately gives no typed property.
Each still reaches consumers through `Speaker::watch_diagnostics()` (`PropertyChange::Diagnostic`)
while another watch holds that service's subscription, except GroupManagement's, which no
watch subscribes to. "Read internally" means the SDK uses the variable itself (as a counter
that triggers a fetch, or to renew subscriptions) but does not expose it. The list was
checked against the code and against the first NOTIFYs captured from eight speakers on
2026-12-09. Variables that a service description lists but no speaker here sent are left out.

| Service | Variable | Why it has no typed property |
|---|---|---|
| AVTransport | `SleepTimerGeneration` | Read internally: a change fetches `sleep_timer` (`0` means no timer) |
| AVTransport | `NextAVTransportURI`, `NextAVTransportURIMetaData` | UPnP gapless next transport; empty in every capture. `next_track` reads `NextTrackURI` |
| AVTransport | `EnqueuedTransportURI`, `EnqueuedTransportURIMetaData` | The container the queue was filled from. Low value, and its metadata carries no title to name it by |
| AVTransport | `DirectControlClientID`, `DirectControlIsSuspended`, `DirectControlAccountID` | The external controller of a Spotify Connect style session. `media_source.source()` already says Spotify Connect or AirPlay; the account id was empty in every capture |
| AVTransport | `RestartPending` | Low value: set when the player needs a restart, for example after a downloaded update |
| AVTransport | `CurrentSection` | Chapter within a track; `0` in every capture |
| AVTransport | `PlaybackStorageMedium` | `NONE` or `NETWORK`; `media_source` says the same |
| AVTransport | `TransportPlaySpeed`, `CurrentMediaDuration`, `PossiblePlaybackStorageMedia`, `RecordStorageMedium`, `PossibleRecordStorageMedia`, `RecordMediumWriteStatus`, `CurrentRecordQualityMode`, `PossibleRecordQualityModes` | Constants (`NOT_IMPLEMENTED` and the like). `AVTransportState` no longer parses the play speed |
| RenderingControl | `Mute` channels `LF`, `RF` | Always `0`; no controller sets them. The `LF`/`RF` volumes are `balance` |
| RenderingControl | `AudioDelayLeftRear`, `AudioDelayRightRear` | Rear-surround distance compensation that Trueplay manages: switching `trueplay` flips them |
| RenderingControl | `SubPolarity`, `SubCrossover` | Sub-out tuning; `0` on every speaker here. Not modelled |
| RenderingControl | `SpeakerSize` | Opaque device-class code for sub tuning |
| RenderingControl | `PresetNameList` | Constant `FactoryDefaults` |
| ZoneGroupTopology | `ZoneGroupState` member `BootSeq` (and `<Satellite>` `BootSeq`) | Read internally to renew a restarted speaker's subscriptions. It also rises on a network rejoin, so it is no reboot signal (footnote 2) |
| ZoneGroupTopology | `ZoneGroupState` member `RoomCalibrationState` | The same facts as `trueplay` and `trueplay_available` (1 on, 3 off, 4 no calibration, 5 satellite) |
| ZoneGroupTopology | `ZoneGroupState` member `WirelessMode`, `WifiEnabled`, `EthLink`, `ChannelFreq`, `BehindWifiExtender`, `WirelessLeafOnly` | How the speaker is connected. Parsed into sonos-api's `NetworkInfo` (all but `WirelessLeafOnly`); low value as a property |
| ZoneGroupTopology | `ZoneGroupState` member `MinCompatibleVersion`, `LegacyCompatibleVersion`, `SWGen` | Firmware compatibility floors; `software_version` and `software_update` cover what a consumer needs |
| ZoneGroupTopology | `ZoneGroupState` member `IdleState` and the other flags (`Configuration`, `Icon`, `ActiveZoneID`, `Orientation`, `SecureRegState`, `VoiceConfigState`, `MicEnabled`, `HeadphoneSwapActive`, `AirPlayEnabled`, `HdmiCecAvailable`, `TVConfigurationError`, `VirtualLineInSource`, `SSLPort`, `HHSSLPort`, `IsZoneBridge`, `HasConfiguredSSID`) | Low-value configuration and capability flags. `mic_enabled` is typed, from DeviceProperties |
| ZoneGroupTopology | `ZoneGroupState` `VanishedDevices` | Empty in every capture |
| ZoneGroupTopology | `ZoneGroupName` | Only the coordinator's own view sends it (members send `""`), so `group.name` is built from the coordinator's `ZoneName` instead (footnote 2) |
| ZoneGroupTopology | `ZoneGroupID`, `ZonePlayerUUIDsInGroup` | The same facts as `group_membership` and `Group::member_ids()`, which read `ZoneGroupState` |
| ZoneGroupTopology | `AlarmRunSequence` | `<UUID>:<BootSeq>:<count>`, internal to Sonos alarms |
| ZoneGroupTopology | `MuseHouseholdId` | The Sonos cloud household id; constant |
| ZoneGroupTopology | `AreasUpdateID`, `SourceAreasUpdateID`, `NetsettingsUpdateID` | Opaque counters for configuration the SDK does not read |
| ZoneGroupTopology | `ThirdPartyMediaServersX` | Encrypted blob, different on each subscription |
| GroupManagement | `GroupCoordinatorIsLocal`, `LocalGroupUUID` | The same facts as `group_membership`. GroupManagement has no decoder (Tier 2), and no watch subscribes to it |
| GroupManagement | `VirtualLineInGroupID` | Set while a virtual line-in session (Spotify Connect, AirPlay) is attached; `media_source` reports that source. Not decoded, as above |
| GroupManagement | `SourceAreaIds` | The counterpart of `SetSourceAreaIds`; the SDK does not use source areas. Not decoded, as above |
| DeviceProperties | `ZoneName`, `MoreInfo`, `Invisible`, `ChannelMapSet`, `HTSatChanMapSet` | The same facts as `room_name`, `battery`, a stereo pair's hidden second speaker and `bonded_set`, read from ZoneGroupTopology, which carries them for every member at once. A satellite's own `HTSatChanMapSet` lists only the main speaker and itself |
| DeviceProperties | `RoomCalibrationState`, `AvailableRoomCalibration` | The same facts as `trueplay` and `trueplay_available` |
| DeviceProperties | `IsIdle`, `LastChangedPlayState` | `playback_state` says whether the group plays |
| DeviceProperties | `WirelessMode`, `WirelessLeafOnly`, `ChannelFreq`, `EthLink`, `WifiEnabled`, `BehindWifiExtender` | Network diagnostics, as in ZoneGroupTopology |
| DeviceProperties | `SettingsReplicationState` | Household-wide settings versions. sonos-state drops a NOTIFY that only bumps it (footnote 7) |
| DeviceProperties | `HTBondedZoneCommitState`, `ActiveZoneID`, `SecureRegState`, `Configuration`, `Icon`, `ConfigMode` | Internal bonding, registration and setup state, or constant |
| DeviceProperties | `Orientation`, `VoiceConfigState`, `AirPlayEnabled`, `SupportsAudioIn`, `SupportsAudioClip`, `TVConfigurationError`, `HdmiCecAvailable` | Low-value configuration and capability flags. The line-in handles are gated by model, not by `SupportsAudioIn` |
| AlarmClock | `AlarmListVersion` | Read internally: a change fetches `alarms()` |
| AlarmClock | `TimeZone`, `TimeServer`, `TimeGeneration`, `TimeFormat`, `DateFormat`, `DailyIndexRefreshTime` | The clock and time-zone actions are not added (footnote 8) |
| ContentDirectory | `FavoritesUpdateID`, `SavedQueuesUpdateID` | Read internally: a change reads `favorites()` or `playlists()` again |
| ContentDirectory | `SystemUpdateID`, `ContainerUpdateIDs` | Speaker-local change counters. The poll reports the `FV:2` and `SQ:` versions in `ContainerUpdateIDs` (footnote 18) |
| ContentDirectory | `RadioFavoritesUpdateID`, `RadioLocationUpdateID` | Legacy "My Radio Stations" and radio location versions |
| ContentDirectory | `ShareListUpdateID`, `ShareIndexInProgress`, `ShareIndexLastError` | Music-library shares and indexing; music-library browsing is not supported yet (Tier 4) |
| Queue | `UpdateID` of `QueueID` 0 | Read internally: a change on the coordinator reads `queue` again |
| Queue | `Curated`, `QueueOwnerID`, `QueueID` 1 | A hand-edited flag, the owner of a cloud queue, and a second queue the transport does not play |
| AudioIn | `AudioInputName`, `Icon` | Deferred: the line-in source's name and icon would need a property and `SetAudioInputAttributes` together (Tier 4, footnote 25) |

Not evented and not modelled: HTControl `RemoteConfigured` (`IsRemoteConfigured`, footnote 15),
RenderingControl `RoomCalibrationID`, `RoomCalibrationCoefficients` and
`RoomCalibrationCalibrationMode`, and AVTransport `AlarmIDRunning` and `AlarmLoggedStartTime`
(`Speaker::get_running_alarm_properties()` reads the running alarm). AudioIn `Playing` is
in the service description as evented, but no speaker has sent it (footnote 24).

### Unstarted Services

These services are known from Sonos device descriptions but have no implementation yet. Documentation links are available in [docs/adding-services.md](adding-services.md).

| Service | API | Stream Events | Stream Polling | State Decoder | SDK Handles | SDK Fetch | SDK Actions |
|---|---|---|---|---|---|---|---|
| ConnectionManager | None | None | None | None | None | — | — |
| MusicServices | None | None | None | None | None | — | — |
| SystemProperties | None | None | None | None | None | — | — |
| VirtualLineIn | None | None | None | None | None | — | — |

### Column Reference

| Column | Layer | Crate | What It Means |
|---|---|---|---|
| API | Layer 1 | `sonos-api` | `Service` enum variant, operations module, event parsing |
| Stream Events | Layer 2 | `sonos-events` | `EventData` variant, event processor case |
| Stream Polling | Layer 2 | `sonos-events` | Arm in `poll_sonos` (fallback when firewall blocks UPnP events) |
| State Decoder | Layer 3 | `sonos-state` | Property structs, decoder functions, `PropertyChange` variants |
| SDK Handles | Layer 4 | `sonos-sdk` | Property handles on `Speaker`/`Group` structs |
| SDK Fetch | Layer 4 | `sonos-sdk` | `Fetchable`/`GroupFetchable` trait impl for on-demand reads |
| SDK Actions | Layer 4 | `sonos-sdk` | Write operation methods on `Speaker`/`Group` (play, set_volume, etc.) |

## Development Roadmap

Prioritized by user-facing impact, not by service or layer.

### Tier 1: Users Can't Get Initial Values

Missing `fetch()` on SDK properties means users must wait for an event before reading a value. This is the most impactful gap.

- [x] Add `GetMute`, `GetBass`, `GetTreble`, `GetLoudness` operations to `sonos-api` RenderingControl service
- [x] Add `fetch()` to Mute, Bass, Treble, Loudness SDK handles
- [x] Add `fetch()` to CurrentTrack handle (uses `GetPositionInfo`)
- [x] Add `fetch()` to GroupMembership handle (uses `GetZoneGroupState` via `FetchableWithContext`)

### Tier 2: Incomplete Existing Services

Services that are started but have gaps across layers.

- [x] GroupRenderingControl decoder: extract `GroupMute` and `GroupVolumeChangeable` from events
- [ ] GroupManagement: add state decoder and SDK handles (API and stream layers are done)
- [x] RenderingControl polling: query mute instead of hardcoding `false`
- [x] AVTransport polling: add `GetPositionInfo` call for position/track data
- [x] AVTransport events: sleep timer follows `SleepTimerGeneration` (fetched on change; polled too)
- [x] RenderingControl: `balance` from the `LF`/`RF` channel volumes (evented and polled; the dead `<Balance>` field is gone)
- [x] RenderingControl: `output_fixed` from `OutputFixed` (evented; fetched and polled with the new `GetOutputFixed`). Read-only: the SDK has no `SetOutputFixed`. While watched and delivered by a NOTIFY on the live subscription (not a poll), a `true` makes `set_volume`, `set_relative_volume` and `volume.set()` refuse instead of the silent no-op
- [x] RenderingControl: `trueplay` from `SonarEnabled` and `trueplay_available` from `SonarCalibrationAvailable` (evented; fetched and polled with the new `GetRoomCalibrationStatus`; `trueplay` is set with `SetRoomCalibrationStatus`). The ZoneGroupTopology member attribute `RoomCalibrationState` (1 on, 3 off, 4 no calibration, 5 satellite) and DeviceProperties `RoomCalibrationState`/`AvailableRoomCalibration` carry the same facts and are not modelled ([Diagnostic-only variables](#diagnostic-only-variables))
- [x] RenderingControl: `height_channel_level` from `HeightChannelLevel` (-10 to +10; evented by home theater players; fetched and set with `GetEQ`/`SetEQ` like the other home theater settings, and not polled)
- [x] RenderingControl: `speech_enhancement` is the `DialogLevel` level, 0 (off) to 4, instead of a bool. Events used to read levels 2 to 4 as off. `speech_enhance_enabled` (read-only) is the separate `SpeechEnhanceEnabled` switch that newer soundbars report; the Playbar and Amp always say 0 and refuse to set it (UPnP 501). No soundbar here reports levels, so the meaning of each newer-bar value is unverified
- [x] AVTransport events: `transport_actions` from `CurrentTransportActions` (evented; polled with `GetCurrentTransportActions`)
- [x] AVTransport events: `transport_status` from `TransportStatus` (evented; fetched and polled with `GetTransportInfo`'s `CurrentTransportStatus`, the call that gives `playback_state`): `OK`, or `ERROR_OCCURRED` after a failed playback
- [x] AVTransport events: `valid_play_modes` from `CurrentValidPlayModes` (event-only: no action returns it). While watched and delivered by NOTIFY, `set_play_mode` refuses a mode it leaves out instead of the Spotify Connect silent no-op
- [x] AVTransport events: `media_source` from `AVTransportURI` and `AVTransportURIMetaData` (evented; polled with `GetMediaInfo`): what the group plays from (queue, TV, line-in, Spotify Connect...) and the source's name
- [x] AVTransport events: `next_track` from `NextTrackURI` and `NextTrackMetaData` (event-only: no action returns them; `GetMediaInfo`'s `NextURI` is `NextAVTransportURI`). The poll no longer copies `NextURI` into `next_track_uri`
- [x] AVTransport events: `current_track.duration_ms` from `CurrentTrackDuration` (evented; fetched and polled with `GetPositionInfo`'s `TrackDuration`; `None` for streams, Spotify Connect and nothing loaded). It used to be decoded and dropped, because events never carry `RelTime` and `Position` needs both
- [x] AVTransport events: `queue_position` from `CurrentTrack` and `NumberOfTracks` (evented; fetched and polled with `GetPositionInfo`'s `Track` and `GetMediaInfo`'s `NrTracks`): the current track's number and the track count. The poll now reads the track number from `Track` instead of `RelCount` (always 2147483647)
- [x] AVTransport polling parity: a poll and a NOTIFY of the same state decode to the same values (a table test over three live captures). While Spotify Connect plays, the poll and the fetches now take the current track's URI from its metadata and read `Track` `0` as `1`, as the NOTIFY does; an empty `CurrentTrackURI` reads as no URI, as the fetch did. `AVTransportState` loses `speed`, `abs_time` and `abs_count`, which no NOTIFY carried and no consumer read. Household lists refresh under polling too: the alarm, favorites, playlist and queue counters all come from the polls (`ListAlarms`, and one-object `Browse`s of `FV:2`, `SQ:` and `Q:0`)
- [x] ZoneGroupTopology events: `software_update` from `AvailableSoftwareUpdate` on `SonosSystem::software_update()` (household, read-only, event-only). `SoftwareUpdate::is_newer_than(&SoftwareVersion)` tells whether a speaker is behind. Live 2026-12-09 every speaker offers `98.1-83231` while they run `86.2-70230` and `92.0-71170`; the item does not say which models it applies to, so a model Sonos no longer updates also reads as behind
- [x] ZoneGroupTopology events: `BootSeq` stays unexposed, for members and satellites alike (footnote 2), and sonos-state's unused `boot_seq` store and `StateManager::get_boot_seq` are removed. No `boot_seq` or `rebooted` property: resubscribing after a restart is sonos-events' job, and BootSeq also counts network rejoins (live 2026-12-09: 27 to 39 on the Amp and Connect:Amps, 204 on the Roam 2, 506 on the Playbar). Satellites (live: 107 and 113) refuse RenderingControl SUBSCRIBE, serve no AVTransport and have no `Speaker` handle, so no registration sits on one for their BootSeq to restart
- [x] AVTransport events: `alarm_running` and `snooze_running` from `AlarmRunning` and `SnoozeRunning` (event-only: no action returns them; `GetRunningAlarmProperties` fails with UPnP error 800 when no alarm runs). Verified live only as `false`: the household has no alarm, and none was created to fire one

### Tier 3: Reliability Under Firewall

Polling fallbacks that matter when UPnP events are blocked by firewalls.

- [x] ZoneGroupTopology polling strategy (now delegates to sonos-api `poll()`)
- [x] GroupRenderingControl polling strategy (now delegates to sonos-api `poll()`)
- [x] GroupManagement polling strategy (action-only; returns stable empty state)

### Tier 3.5: SDK Operation Methods (Phase 5)

Write operations exposed as ergonomic methods on Speaker and Group.

- [x] Speaker: 26 AVTransport methods (play, pause, stop, seek, queue ops, sleep timer, alarms, coordinator delegation)
- [x] Speaker: 7 RenderingControl methods (set_volume, set_mute, set_bass, set_treble, set_loudness, set_balance, set_relative_volume)
- [x] Group: 4 GroupRenderingControl methods (set_volume, set_relative_volume, set_mute, snapshot_volume)
- [x] Response type re-exports at crate root
- [ ] GroupManagement actions (deferred to Phase 6 for ergonomic API)

### Tier 4: New Service Expansion

Adding entirely new services end-to-end using the [4-layer pattern](adding-services.md).

- [x] DeviceProperties plumbing: API service, events, polling, diagnostics (no typed properties)
- [x] DeviceProperties properties: status light, button lock
- [x] DeviceProperties properties: microphone (`mic_enabled`, read-only, event-only)
- [x] Bonded sets: `bonded_set` (stereo pair, home theater; read-only). Read from ZoneGroupTopology, which carries the same `HTSatChanMapSet`/`ChannelMapSet` as DeviceProperties for every member at once
- [x] Stereo pairs are one `Speaker`: the second speaker (`Invisible="1"` in ZoneGroupTopology) has no handle and is not counted in `Group::members()`, like a satellite; `bonded_set` names both
- [x] Queue: the group's queue on `speaker.queue` (coordinator-owned, read-only), read with `Browse` of `Q:0` when the coordinator's Queue `UpdateID` moves
- [x] ContentDirectory plumbing: `Browse` (paged) and a DIDL-Lite reader shared by every container, plus household Sonos favorites on `SonosSystem::favorites()` (read-only)
- [x] ContentDirectory: household Sonos playlists (`SQ:`, `SavedQueuesUpdateID`) on `SonosSystem::playlists()` (read-only)
- [ ] ContentDirectory: music-library browsing and search
- [x] AlarmClock: household alarm list on `SonosSystem::alarms()`
- [x] AlarmClock writes: create, change, enable/disable and delete alarms on `SonosSystem`
- [x] HTControl: `optical_connected` and `ir_repeater` on home-theater speakers
- [x] HTControl: `ir_repeater.set()` and `led_feedback` (not evented: fetched when a watch starts)
- [ ] HTControl: remote configured
- [x] AudioIn: `line_in_connected` and `line_in_level` on line-in speakers
- [x] AudioIn: `line_in_level.set()` (`SetLineInLevel`)
- [ ] AudioIn: input name and icon (property plus `SetAudioInputAttributes`), line-in playing
- [ ] MusicServices, ConnectionManager, SystemProperties, VirtualLineIn

- [x] Diagnostic stream: `Speaker::watch_diagnostics()` reports every evented variable of a
      subscribed service as `PropertyChange::Diagnostic`, so a service added later is covered
      once its events reach sonos-state

### Tier 5: Quality and Testing

- [ ] Add integration tests for polling fallback paths (start/stop lifecycle now has
      offline unit coverage; see the polling section of `specs/sonos-events.md`)
- [x] Replace the hand-rolled XML and HTTP helpers with public crates: deleted
      `strip_namespaces`, `extract_xml_value` and `extract_xml_element`; `quick-xml` is now
      the only XML parser, `url::Url` parses every URL, `axum` replaces `warp`, and all error
      types are `thiserror`-derived. `xmltree` and `warp` are gone from the tree
