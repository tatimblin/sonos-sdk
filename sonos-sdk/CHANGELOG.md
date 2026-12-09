# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
