# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
