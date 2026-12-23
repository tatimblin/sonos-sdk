# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.15.3](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.15.2...sonos-sdk-v0.15.3) - 2026-12-23

### Added

- *(api)* add SonosClient::mark_reachable and stop skipping speakers that are back ([#241](https://github.com/tatimblin/sonos-sdk/pull/241))

### Fixed

- *(events)* poll for the first state 1 s after a SUBSCRIBE with no NOTIFY ([#242](https://github.com/tatimblin/sonos-sdk/pull/242))

## [0.15.2](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.15.1...sonos-sdk-v0.15.2) - 2026-12-11

### Added

- *(discovery)* pin SSDP sockets to their interface and add SonosSystem::from_ips ([#233](https://github.com/tatimblin/sonos-sdk/pull/233))

## [0.15.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.15.0...sonos-sdk-v0.15.1) - 2026-12-11

### Other

- *(sdk)* race topology probes and ask the last speaker that answered first ([#231](https://github.com/tatimblin/sonos-sdk/pull/231))
- *(sdk)* stop re-polling topology on every group lookup after a failure ([#230](https://github.com/tatimblin/sonos-sdk/pull/230))
- *(sonos-api)* 1.5 s connect timeout and a 30 s memo of unreachable hosts ([#229](https://github.com/tatimblin/sonos-sdk/pull/229))
- *(discovery)* give the SSDP sweep an absolute deadline ([#228](https://github.com/tatimblin/sonos-sdk/pull/228))

### Behaviour notes

- A speaker whose connection fails or times out is skipped for 30 s: calls to it fail at once with a network error, and the first answer from it clears this.
- After a topology fetch finds no speaker that answers, `groups()`, `group()`, `group_by_id()` and `group_for_speaker()` do not retry it for 15 s, and return what is already known (possibly nothing).

## [0.15.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.14.1...sonos-sdk-v0.15.0) - 2026-12-10

### Added

- refuse volume writes while the line-out is fixed ([#224](https://github.com/tatimblin/sonos-sdk/pull/224))
- set the line-in level with speaker.line_in_level.set() ([#223](https://github.com/tatimblin/sonos-sdk/pull/223))
- set the IR repeater and add led_feedback on home-theater speakers ([#220](https://github.com/tatimblin/sonos-sdk/pull/220))
- create, update, enable/disable and delete alarms ([#219](https://github.com/tatimblin/sonos-sdk/pull/219))
- add trueplay and trueplay_available from RenderingControl ([#218](https://github.com/tatimblin/sonos-sdk/pull/218))
- [**breaking**] Group::coordinator_id() resolves the group's coordinator now ([#216](https://github.com/tatimblin/sonos-sdk/pull/216))
- add the household's available software update on SonosSystem::software_update() ([#215](https://github.com/tatimblin/sonos-sdk/pull/215))
- [**breaking**] Group reads its members from the store; a dissolved group's watch releases its leases ([#214](https://github.com/tatimblin/sonos-sdk/pull/214))
- [**breaking**] speech_enhancement keeps DialogLevel 0-4 and add speech_enhance_enabled ([#212](https://github.com/tatimblin/sonos-sdk/pull/212))
- add group name from ZoneGroupTopology and look groups up by live room name ([#209](https://github.com/tatimblin/sonos-sdk/pull/209))
- add alarm_running and snooze_running from AVTransport ([#208](https://github.com/tatimblin/sonos-sdk/pull/208))
- add current_track.duration_ms from AVTransport CurrentTrackDuration ([#207](https://github.com/tatimblin/sonos-sdk/pull/207))
- add the Queue service and the group's queue on speaker.queue ([#206](https://github.com/tatimblin/sonos-sdk/pull/206))
- household Sonos playlists on SonosSystem::playlists() ([#205](https://github.com/tatimblin/sonos-sdk/pull/205))
- add transport_status property from AVTransport TransportStatus ([#204](https://github.com/tatimblin/sonos-sdk/pull/204))
- add AudioIn service with line_in_connected and line_in_level ([#202](https://github.com/tatimblin/sonos-sdk/pull/202))
- add ContentDirectory service and household favorites on SonosSystem ([#203](https://github.com/tatimblin/sonos-sdk/pull/203))
- *(sdk)* [**breaking**] remove Speaker::get_media_info() ([#198](https://github.com/tatimblin/sonos-sdk/pull/198))
- add read-only bonded_set (stereo pair / home theater) from channel maps ([#199](https://github.com/tatimblin/sonos-sdk/pull/199))
- add HTControl service with optical_connected and ir_repeater ([#197](https://github.com/tatimblin/sonos-sdk/pull/197))
- add queue_position property from CurrentTrack and NumberOfTracks ([#195](https://github.com/tatimblin/sonos-sdk/pull/195))
- add read-only mic_enabled from DeviceProperties MicEnabled ([#194](https://github.com/tatimblin/sonos-sdk/pull/194))
- add AlarmClock service and household alarms on SonosSystem ([#191](https://github.com/tatimblin/sonos-sdk/pull/191))
- add status_light and button_lock from DeviceProperties ([#190](https://github.com/tatimblin/sonos-sdk/pull/190))
- add event-only next_track from NextTrackURI and its metadata ([#189](https://github.com/tatimblin/sonos-sdk/pull/189))
- add height_channel_level from RenderingControl HeightChannelLevel ([#187](https://github.com/tatimblin/sonos-sdk/pull/187))
- add read-only software_version from ZGT SoftwareVersion ([#186](https://github.com/tatimblin/sonos-sdk/pull/186))
- add media_source property from AVTransportURI and its metadata ([#184](https://github.com/tatimblin/sonos-sdk/pull/184))
- add read-only output_fixed from RenderingControl OutputFixed ([#183](https://github.com/tatimblin/sonos-sdk/pull/183))
- add live room_name property that follows a rename ([#181](https://github.com/tatimblin/sonos-sdk/pull/181))
- add valid_play_modes and refuse play modes the source does not allow ([#180](https://github.com/tatimblin/sonos-sdk/pull/180))
- [**breaking**] drop Speaker getters that duplicate a property handle ([#178](https://github.com/tatimblin/sonos-sdk/pull/178))
- [**breaking**] add transport_actions property from CurrentTransportActions ([#176](https://github.com/tatimblin/sonos-sdk/pull/176))
- [**breaking**] add speaker balance from the RenderingControl LF/RF volumes ([#175](https://github.com/tatimblin/sonos-sdk/pull/175))
- add speaker battery property from topology MoreInfo ([#173](https://github.com/tatimblin/sonos-sdk/pull/173))
- *(state)* evented sleep timer via SleepTimerGeneration ([#172](https://github.com/tatimblin/sonos-sdk/pull/172))
- [**breaking**] opt-in diagnostic stream of raw NOTIFY variables ([#171](https://github.com/tatimblin/sonos-sdk/pull/171))
- [**breaking**] mark growing state types #[non_exhaustive] ([#167](https://github.com/tatimblin/sonos-sdk/pull/167))
- add DeviceProperties service plumbing with diagnostics ([#185](https://github.com/tatimblin/sonos-sdk/pull/185))
- [**breaking**] mark Service and EventData #[non_exhaustive] ([#169](https://github.com/tatimblin/sonos-sdk/pull/169))
- *(state)* chain setters for CurrentTrack and a RawVariable constructor ([#177](https://github.com/tatimblin/sonos-sdk/pull/177))

### Fixed

- *(test)* fix the speaker-name proptest and the port-1400 cross-process flakes ([#227](https://github.com/tatimblin/sonos-sdk/pull/227))
- [**breaking**] make a polled AVTransport state decode like the evented one ([#221](https://github.com/tatimblin/sonos-sdk/pull/221))
- hide a stereo pair's second speaker like a satellite ([#213](https://github.com/tatimblin/sonos-sdk/pull/213))
- *(sdk)* Group methods use the current coordinator; a dissolved group watch lets go of its pair ([#201](https://github.com/tatimblin/sonos-sdk/pull/201))
- *(sdk)* group watches follow their group's coordinator ([#200](https://github.com/tatimblin/sonos-sdk/pull/200))
- *(events)* [**breaking**] a dropped watch stops emitting while its subscription lives on ([#196](https://github.com/tatimblin/sonos-sdk/pull/196))
- *(state)* move coordinator-owned watches when a speaker regroups ([#182](https://github.com/tatimblin/sonos-sdk/pull/182))
- *(state)* forget coordinator values when a speaker regroups ([#179](https://github.com/tatimblin/sonos-sdk/pull/179))
- *(api)* close soap test connections the way a speaker does ([#168](https://github.com/tatimblin/sonos-sdk/pull/168))
- tell a moved group watch the group values that changed when coordination moves ([#217](https://github.com/tatimblin/sonos-sdk/pull/217))
- refetch a member's watched values when it moves straight to another group ([#210](https://github.com/tatimblin/sonos-sdk/pull/210))
- *(state)* tell group members only of coordinator changes that changed ([#193](https://github.com/tatimblin/sonos-sdk/pull/193))
- *(state)* a member's coordinator watch no longer makes its coordinator emit ([#192](https://github.com/tatimblin/sonos-sdk/pull/192))
- *(state)* coordinator watches follow regroups on their own and report what they now read ([#188](https://github.com/tatimblin/sonos-sdk/pull/188))
- *(state)* take a speaker's topology attributes from its own view ([#174](https://github.com/tatimblin/sonos-sdk/pull/174))

### Other

- diagnostic-only variable table and home-theater handle listings ([#226](https://github.com/tatimblin/sonos-sdk/pull/226))
- read track metadata with DidlObject and log the current coordinator ([#225](https://github.com/tatimblin/sonos-sdk/pull/225))
- [**breaking**] keep BootSeq unexposed and drop sonos-state's unused BootSeq store ([#222](https://github.com/tatimblin/sonos-sdk/pull/222))
- [**breaking**] generalize position refresh into a keyed refresh worker ([#170](https://github.com/tatimblin/sonos-sdk/pull/170))
- *(sonos-state)* share list properties' items instead of copying them ([#211](https://github.com/tatimblin/sonos-sdk/pull/211))

## [0.14.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.14.0...sonos-sdk-v0.14.1) - 2026-12-09

### Fixed

- *(events)* notice a rebooted speaker within seconds, or 150 s at most

## [0.14.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.13.2...sonos-sdk-v0.14.0) - 2026-12-08

### Other

- soap-client folded into sonos-api on ureq 3
- *(api)* [**breaking**] fold soap-client into sonos-api on ureq 3

## [0.13.2](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.13.1...sonos-sdk-v0.13.2) - 2026-12-08

### Other

- *(events)* keep 412 tests' late UNSUBSCRIBE out of the next test

## [0.13.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.13.0...sonos-sdk-v0.13.1) - 2026-12-08

### Fixed

- *(events)* log a registration task that panics
- *(events)* drop a poll result that lands after polling stopped

### Other

- describe the per-registration state machine and worker
- *(events)* shutdown unsubscribes concurrently from the tasks
- *(events)* run registrations as tasks; the worker drives the lease timer
- *(events)* add the registration task that runs the machine
- *(events)* add the per-registration state machine

## [0.13.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.12.1...sonos-sdk-v0.13.0) - 2026-12-08

### Other

- [**breaking**] merge the event crates into sonos-events ([#154](https://github.com/tatimblin/sonos-sdk/pull/154))

## [0.12.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.12.0...sonos-sdk-v0.12.1) - 2026-12-08

### Fixed

- *(sdk,state)* report the live watch mode; document that watch() starts empty
- *(stream)* keep polling through failures instead of giving up after five
- *(stream)* poll only when events cannot be delivered, not when a speaker is idle

### Other

- drop TLS from ureq and ban TLS crates
- describe the first-NOTIFY fallback rule and never-ending polling retries

## [0.12.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.11.3...sonos-sdk-v0.12.0) - 2026-12-08

### Fixed

- *(state)* let dropping the StateManager drop the event manager
- *(discovery)* ship the description fixtures the unit tests include
- *(stream)* poll at the configured interval instead of ratcheting to 2s

### Other

- *(sdk)* [**breaking**] remove dead and deprecated surface
- *(event-manager)* [**breaking**] trim the public surface
- *(state)* [**breaking**] tighten the decoder and derive satellite IDs
- *(state)* [**breaking**] delete test-only StateManager methods and Clone
- *(state)* [**breaking**] prune StateError to the variant that is built
- *(state)* [**breaking**] drop the manual subscription path and the builder
- bring stream and callback-server docs in line with the trim
- drop the retired event framework and dead operation API
- *(soap-client)* drop dead API and unused dependency features
- *(api)* [**breaking**] delete the unused event framework and dead operation API
- *(discovery)* [**breaking**] shrink the public surface to Device, DeviceEvent and the four entry points
- *(stream,callback-server)* [**breaking**] delete dead API; stop background tasks on drop
- *(event-manager)* [**breaking**] rebuild subscription lifecycle on sublease
- *(state)* drop leftover System scope and ApiError mentions
- *(state)* [**breaking**] trim the public surface of sonos-state
- *(state)* [**breaking**] drop the write-only system property bag
- *(stream)* delete the examples and their dev-dependencies
- trim tokio, axum, futures and ureq features to what is used
- *(event-manager)* [**breaking**] delete ensure/release_service_subscription

## [0.11.3](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.11.2...sonos-sdk-v0.11.3) - 2026-12-07

### Fixed

- *(api)* renew subscriptions at half the granted timeout ([#147](https://github.com/tatimblin/sonos-sdk/pull/147))
- *(callback-server)* bind the callback port once instead of probe-then-bind ([#148](https://github.com/tatimblin/sonos-sdk/pull/148))
- *(stream)* resubscribe when a speaker forgets its subscription ([#146](https://github.com/tatimblin/sonos-sdk/pull/146))
- *(stream)* run GENA calls off the event runtime so one dead speaker can't stall the rest ([#145](https://github.com/tatimblin/sonos-sdk/pull/145))

## [0.11.2](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.11.1...sonos-sdk-v0.11.2) - 2026-11-23

### Fixed

- *(stream)* back off failed polling starts and drop firewall checks for failed subscriptions ([#142](https://github.com/tatimblin/sonos-sdk/pull/142))

## [0.11.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.11.0...sonos-sdk-v0.11.1) - 2026-11-23

### Fixed

- *(sdk)* stop warning about a home theater's shared room name on every start ([#139](https://github.com/tatimblin/sonos-sdk/pull/139))
- *(state)* keep satellites in display order whatever order they are stored in ([#138](https://github.com/tatimblin/sonos-sdk/pull/138))

### Other

- make SDK logging quiet in normal operation and useful when debugging ([#140](https://github.com/tatimblin/sonos-sdk/pull/140))

## [0.11.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.10.1...sonos-sdk-v0.11.0) - 2026-11-23

### Added

- add home theater settings as speaker properties ([#137](https://github.com/tatimblin/sonos-sdk/pull/137))
- report home theater satellites and their roles ([#136](https://github.com/tatimblin/sonos-sdk/pull/136))

## [0.10.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.10.0...sonos-sdk-v0.10.1) - 2026-11-22

### Added

- keep watched playback positions current ([#132](https://github.com/tatimblin/sonos-sdk/pull/132))

## [0.10.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.9.0...sonos-sdk-v0.10.0) - 2026-11-22

### Added

- add a generic set() to property handles ([#125](https://github.com/tatimblin/sonos-sdk/pull/125))
- [**breaking**] make crossfade mode a watchable property ([#123](https://github.com/tatimblin/sonos-sdk/pull/123))
- make play mode and sleep timer watchable properties ([#121](https://github.com/tatimblin/sonos-sdk/pull/121))
- *(state)* classify the playback source of a speaker ([#124](https://github.com/tatimblin/sonos-sdk/pull/124))
- *(sdk)* expose a network-error predicate on SdkError ([#128](https://github.com/tatimblin/sonos-sdk/pull/128))
- *(state)* resolve album art URIs to absolute URLs ([#122](https://github.com/tatimblin/sonos-sdk/pull/122))

### Fixed

- log subscription renewals through tracing instead of stderr ([#130](https://github.com/tatimblin/sonos-sdk/pull/130))
- *(sdk)* return groups from SonosSystem::groups() in a stable order ([#120](https://github.com/tatimblin/sonos-sdk/pull/120))
- *(deps)* clear RUSTSEC advisories failing cargo-deny ([#126](https://github.com/tatimblin/sonos-sdk/pull/126))
- keep group properties across topology snapshots ([#129](https://github.com/tatimblin/sonos-sdk/pull/129))

### Other

- fix doc comments that reference nonexistent APIs ([#127](https://github.com/tatimblin/sonos-sdk/pull/127))

## [0.9.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.8.0...sonos-sdk-v0.9.0) - 2026-09-18

### Fixed

- share one teardown timer thread and make grace-period expiry race-safe ([#108](https://github.com/tatimblin/sonos-sdk/pull/108))

### Other

- move to Rust 1.98.1 and make the msrv job actually test MSRV ([#110](https://github.com/tatimblin/sonos-sdk/pull/110))
- remove verified dead code across the workspace ([#112](https://github.com/tatimblin/sonos-sdk/pull/112))

## [0.8.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.7.2...sonos-sdk-v0.8.0) - 2026-08-18

### Other

- [**breaking**] replace hand-rolled implementations with public crates ([#107](https://github.com/tatimblin/sonos-sdk/pull/107))

## [0.7.2](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.7.1...sonos-sdk-v0.7.2) - 2026-08-18

### Added

- let downstream crates write generic property code and seed group topology ([#104](https://github.com/tatimblin/sonos-sdk/pull/104))

## [0.7.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.7.0...sonos-sdk-v0.7.1) - 2026-08-17

### Fixed

- exclude satellites before name-keying so bonded home theaters survive ([#102](https://github.com/tatimblin/sonos-sdk/pull/102))

### Other

- release v0.7.0 ([#101](https://github.com/tatimblin/sonos-sdk/pull/101))

## [0.7.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.6.0...sonos-sdk-v0.7.0) - 2026-08-17

### Added

- [**breaking**] give every iter() its own event stream instead of splitting one ([#100](https://github.com/tatimblin/sonos-sdk/pull/100))
- [**breaking**] make WatchHandle a live view instead of a frozen snapshot ([#99](https://github.com/tatimblin/sonos-sdk/pull/99))
- [**breaking**] carry changed value on ChangeEvent and order writes by observation ([#94](https://github.com/tatimblin/sonos-sdk/pull/94))

### Fixed

- stamp event writes at observation time, not apply time ([#96](https://github.com/tatimblin/sonos-sdk/pull/96))
- stamp polling events at poll request, not at response ([#98](https://github.com/tatimblin/sonos-sdk/pull/98))
- close duplicate-registration SID leak and unblock polling stats ([#97](https://github.com/tatimblin/sonos-sdk/pull/97))

## [0.6.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.5.3...sonos-sdk-v0.6.0) - 2026-08-16

### Fixed

- break SDK Arc cycle and stop one watcher release silencing others ([#93](https://github.com/tatimblin/sonos-sdk/pull/93))
- correct AVTransport request element names and escape queue URIs ([#87](https://github.com/tatimblin/sonos-sdk/pull/87))
- parse RenderingControl EQ variables as per-channel ([#85](https://github.com/tatimblin/sonos-sdk/pull/85))
- detect SOAP faults instead of reporting them as network errors ([#88](https://github.com/tatimblin/sonos-sdk/pull/88))
- stop unrelated topology events from wiping all group state ([#90](https://github.com/tatimblin/sonos-sdk/pull/90))
- select callback URL per interface instead of by default route ([#92](https://github.com/tatimblin/sonos-sdk/pull/92))
- stop polling fallback from running forever on healthy UPnP events ([#91](https://github.com/tatimblin/sonos-sdk/pull/91))
- harden unauthenticated UPnP callback endpoint against resource exhaustion ([#86](https://github.com/tatimblin/sonos-sdk/pull/86))

### Other

- make SDK unit and property tests fully offline ([#83](https://github.com/tatimblin/sonos-sdk/pull/83))
- prune unused dependencies and fix stale docs ([#84](https://github.com/tatimblin/sonos-sdk/pull/84))

## [0.5.3](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.5.2...sonos-sdk-v0.5.3) - 2026-08-15

### Fixed

- send SSDP M-SEARCH per interface instead of from 0.0.0.0 ([#80](https://github.com/tatimblin/sonos-sdk/pull/80))

## [0.5.2](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.5.1...sonos-sdk-v0.5.2) - 2026-05-03

### Other

- watch or fetch ([#73](https://github.com/tatimblin/sonos-sdk/pull/73))

## [0.5.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.5.0...sonos-sdk-v0.5.1) - 2026-05-02

### Other

- remove print ([#70](https://github.com/tatimblin/sonos-sdk/pull/70))

## [0.5.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.4.0...sonos-sdk-v0.5.0) - 2026-05-02

### Added

- read-time coordinator resolution for PerCoordinator properties ([#68](https://github.com/tatimblin/sonos-sdk/pull/68))

### Fixed

- data freshness — topology overhaul + fetch coordinator routing ([#69](https://github.com/tatimblin/sonos-sdk/pull/69))

### Other

- release v0.4.0 ([#66](https://github.com/tatimblin/sonos-sdk/pull/66))

## [0.4.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.3.0...sonos-sdk-v0.4.0) - 2026-03-29

### Added

- Integration test suite for real speaker validation ([#61](https://github.com/tatimblin/sonos-sdk/pull/61))

### Fixed

- *(sdk)* move EventInitFn to StateManager to fix watch() propagation ([#64](https://github.com/tatimblin/sonos-sdk/pull/64))
- *(callback-server)* buffer + replay events for unregistered SIDs ([#63](https://github.com/tatimblin/sonos-sdk/pull/63))

## [0.3.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.2.1...sonos-sdk-v0.3.0) - 2026-03-28

### Added

- RAII WatchHandle with 50ms grace period ([#59](https://github.com/tatimblin/sonos-sdk/pull/59))

## [0.2.1](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.2.0...sonos-sdk-v0.2.1) - 2026-03-20

### Other

- move smart_dashboard example to sonos-sdk crate ([#58](https://github.com/tatimblin/sonos-sdk/pull/58))
- release v0.2.0 ([#56](https://github.com/tatimblin/sonos-sdk/pull/56))

## [0.2.0](https://github.com/tatimblin/sonos-sdk/compare/sonos-sdk-v0.1.0...sonos-sdk-v0.2.0) - 2026-03-15

### Added

- *(sdk)* add with_groups() test helper for group topology
- *(sdk)* add prelude module and #[non_exhaustive] on SdkError
- *(sdk)* method renames and fluent entity navigation
- *(sdk)* lazy event manager initialization
- *(sdk)* re-export sonos_discovery for consumer access to Device type
- *(sdk)* add discovery caching and auto-rediscovery

### Fixed

- *(sdk)* use room names for speaker and group identity ([#51](https://github.com/tatimblin/sonos-sdk/pull/51))
- *(ci)* resolve P1 CI failures and add comprehensive SDK demo

### Other

- add contributing guide ([#52](https://github.com/tatimblin/sonos-sdk/pull/52))
- Merge branch 'feat/sdk-api-best-practices' into main
- *(sdk)* fix clippy warning and suppress dead_code on event_manager
- update lib.rs examples, spec, and plan status
- *(sdk)* tighten public API and add test-support feature
- address code review findings (wave 1-3)
