# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.15.3](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.15.2...sonos-api-v0.15.3) - 2026-12-23

### Added

- *(api)* add SonosClient::mark_reachable and stop skipping speakers that are back ([#241](https://github.com/tatimblin/sonos-sdk/pull/241))

## [0.15.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.15.0...sonos-api-v0.15.1) - 2026-12-11

### Other

- *(sonos-api)* 1.5 s connect timeout and a 30 s memo of unreachable hosts ([#229](https://github.com/tatimblin/sonos-sdk/pull/229))

## [0.15.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.14.1...sonos-api-v0.15.0) - 2026-12-10

### Added

- set the line-in level with speaker.line_in_level.set() ([#223](https://github.com/tatimblin/sonos-sdk/pull/223))
- set the IR repeater and add led_feedback on home-theater speakers ([#220](https://github.com/tatimblin/sonos-sdk/pull/220))
- create, update, enable/disable and delete alarms ([#219](https://github.com/tatimblin/sonos-sdk/pull/219))
- add trueplay and trueplay_available from RenderingControl ([#218](https://github.com/tatimblin/sonos-sdk/pull/218))
- add the household's available software update on SonosSystem::software_update() ([#215](https://github.com/tatimblin/sonos-sdk/pull/215))
- [**breaking**] speech_enhancement keeps DialogLevel 0-4 and add speech_enhance_enabled ([#212](https://github.com/tatimblin/sonos-sdk/pull/212))
- add group name from ZoneGroupTopology and look groups up by live room name ([#209](https://github.com/tatimblin/sonos-sdk/pull/209))
- add alarm_running and snooze_running from AVTransport ([#208](https://github.com/tatimblin/sonos-sdk/pull/208))
- add the Queue service and the group's queue on speaker.queue ([#206](https://github.com/tatimblin/sonos-sdk/pull/206))
- household Sonos playlists on SonosSystem::playlists() ([#205](https://github.com/tatimblin/sonos-sdk/pull/205))
- add AudioIn service with line_in_connected and line_in_level ([#202](https://github.com/tatimblin/sonos-sdk/pull/202))
- add ContentDirectory service and household favorites on SonosSystem ([#203](https://github.com/tatimblin/sonos-sdk/pull/203))
- add read-only bonded_set (stereo pair / home theater) from channel maps ([#199](https://github.com/tatimblin/sonos-sdk/pull/199))
- add HTControl service with optical_connected and ir_repeater ([#197](https://github.com/tatimblin/sonos-sdk/pull/197))
- add queue_position property from CurrentTrack and NumberOfTracks ([#195](https://github.com/tatimblin/sonos-sdk/pull/195))
- add AlarmClock service and household alarms on SonosSystem ([#191](https://github.com/tatimblin/sonos-sdk/pull/191))
- add status_light and button_lock from DeviceProperties ([#190](https://github.com/tatimblin/sonos-sdk/pull/190))
- add event-only next_track from NextTrackURI and its metadata ([#189](https://github.com/tatimblin/sonos-sdk/pull/189))
- add height_channel_level from RenderingControl HeightChannelLevel ([#187](https://github.com/tatimblin/sonos-sdk/pull/187))
- add DeviceProperties service plumbing with diagnostics ([#185](https://github.com/tatimblin/sonos-sdk/pull/185))
- add media_source property from AVTransportURI and its metadata ([#184](https://github.com/tatimblin/sonos-sdk/pull/184))
- add read-only output_fixed from RenderingControl OutputFixed ([#183](https://github.com/tatimblin/sonos-sdk/pull/183))
- add valid_play_modes and refuse play modes the source does not allow ([#180](https://github.com/tatimblin/sonos-sdk/pull/180))
- [**breaking**] add transport_actions property from CurrentTransportActions ([#176](https://github.com/tatimblin/sonos-sdk/pull/176))
- [**breaking**] add speaker balance from the RenderingControl LF/RF volumes ([#175](https://github.com/tatimblin/sonos-sdk/pull/175))
- add speaker battery property from topology MoreInfo ([#173](https://github.com/tatimblin/sonos-sdk/pull/173))
- *(state)* evented sleep timer via SleepTimerGeneration ([#172](https://github.com/tatimblin/sonos-sdk/pull/172))
- [**breaking**] mark Service and EventData #[non_exhaustive] ([#169](https://github.com/tatimblin/sonos-sdk/pull/169))
- [**breaking**] mark growing state types #[non_exhaustive] ([#167](https://github.com/tatimblin/sonos-sdk/pull/167))

### Fixed

- [**breaking**] make a polled AVTransport state decode like the evented one ([#221](https://github.com/tatimblin/sonos-sdk/pull/221))
- *(api)* close soap test connections the way a speaker does ([#168](https://github.com/tatimblin/sonos-sdk/pull/168))

### Other

- read track metadata with DidlObject and log the current coordinator ([#225](https://github.com/tatimblin/sonos-sdk/pull/225))

## [0.14.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.13.2...sonos-api-v0.14.0) - 2026-12-08

### Other

- soap-client folded into sonos-api on ureq 3
- *(api)* [**breaking**] fold soap-client into sonos-api on ureq 3

## [0.13.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.12.1...sonos-api-v0.13.0) - 2026-12-08

### Other

- [**breaking**] merge the event crates into sonos-events ([#154](https://github.com/tatimblin/sonos-sdk/pull/154))

## [0.12.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.12.0...sonos-api-v0.12.1) - 2026-12-08

### Other

- drop TLS from ureq and ban TLS crates

## [0.12.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.11.3...sonos-api-v0.12.0) - 2026-12-08

### Other

- bring stream and callback-server docs in line with the trim
- drop the retired event framework and dead operation API
- *(soap-client)* drop dead API and unused dependency features
- *(api)* [**breaking**] delete the unused event framework and dead operation API
- *(discovery)* [**breaking**] shrink the public surface to Device, DeviceEvent and the four entry points

## [0.11.3](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.11.2...sonos-api-v0.11.3) - 2026-12-07

### Fixed

- *(api)* renew subscriptions at half the granted timeout ([#147](https://github.com/tatimblin/sonos-sdk/pull/147))

## [0.11.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.11.0...sonos-api-v0.11.1) - 2026-11-23

### Other

- make SDK logging quiet in normal operation and useful when debugging ([#140](https://github.com/tatimblin/sonos-sdk/pull/140))

## [0.11.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.10.1...sonos-api-v0.11.0) - 2026-11-23

### Added

- add home theater settings as speaker properties ([#137](https://github.com/tatimblin/sonos-sdk/pull/137))

## [0.10.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.9.0...sonos-api-v0.10.0) - 2026-11-22

### Added

- [**breaking**] make crossfade mode a watchable property ([#123](https://github.com/tatimblin/sonos-sdk/pull/123))

### Fixed

- log subscription renewals through tracing instead of stderr ([#130](https://github.com/tatimblin/sonos-sdk/pull/130))

### Other

- fix doc comments that reference nonexistent APIs ([#127](https://github.com/tatimblin/sonos-sdk/pull/127))

## [0.9.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.8.0...sonos-api-v0.9.0) - 2026-09-18

### Other

- remove verified dead code across the workspace ([#112](https://github.com/tatimblin/sonos-sdk/pull/112))

## [0.8.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.7.2...sonos-api-v0.8.0) - 2026-08-18

### Other

- [**breaking**] replace hand-rolled implementations with public crates ([#107](https://github.com/tatimblin/sonos-sdk/pull/107))

## [0.7.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.7.0...sonos-api-v0.7.1) - 2026-08-17

### Other

- release v0.7.0 ([#101](https://github.com/tatimblin/sonos-sdk/pull/101))

## [0.7.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.6.0...sonos-api-v0.7.0) - 2026-08-17

### Other

- release v0.7.0 ([#95](https://github.com/tatimblin/sonos-sdk/pull/95))

## [0.6.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.5.3...sonos-api-v0.6.0) - 2026-08-16

### Fixed

- correct AVTransport request element names and escape queue URIs ([#87](https://github.com/tatimblin/sonos-sdk/pull/87))
- parse RenderingControl EQ variables as per-channel ([#85](https://github.com/tatimblin/sonos-sdk/pull/85))
- detect SOAP faults instead of reporting them as network errors ([#88](https://github.com/tatimblin/sonos-sdk/pull/88))

### Other

- prune unused dependencies and fix stale docs ([#84](https://github.com/tatimblin/sonos-sdk/pull/84))

## [0.5.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.4.0...sonos-api-v0.5.0) - 2026-05-02

### Added

- read-time coordinator resolution for PerCoordinator properties ([#68](https://github.com/tatimblin/sonos-sdk/pull/68))

### Other

- release v0.4.0 ([#66](https://github.com/tatimblin/sonos-sdk/pull/66))

## [0.4.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.3.0...sonos-api-v0.4.0) - 2026-03-29

### Other

- release v0.4.0 ([#65](https://github.com/tatimblin/sonos-sdk/pull/65))

## [0.3.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.2.1...sonos-api-v0.3.0) - 2026-03-28

### Added

- RAII WatchHandle with 50ms grace period ([#59](https://github.com/tatimblin/sonos-sdk/pull/59))

## [0.2.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.2.0...sonos-api-v0.2.1) - 2026-03-20

### Other

- release v0.2.0 ([#56](https://github.com/tatimblin/sonos-sdk/pull/56))

## [0.2.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-api-v0.1.0...sonos-api-v0.2.0) - 2026-03-15

### Other

- release v0.2.0 ([#53](https://github.com/tatimblin/sonos-sdk/pull/53))
