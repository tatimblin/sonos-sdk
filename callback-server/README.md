# callback-server

A generic UPnP callback server for receiving event notifications.

## Overview

This is an internal implementation detail of [sonos-sdk](https://crates.io/crates/sonos-sdk). It is published to crates.io as `sonos-sdk-callback-server` as a transitive dependency, and is not intended for direct use.

The callback-server crate provides a lightweight HTTP server for handling UPnP NOTIFY requests. It is generic and has no knowledge of device-specific protocols or implementations.

## Purpose

Keeping the HTTP layer separate from device logic means:

- HTTP server concerns stay out of business logic
- The same foundation serves any UPnP eventing consumer
- Device-specific crates stay focused on their domain
- Both sides are testable on their own

## Components

- **CallbackServer**: HTTP server that receives UPnP NOTIFY requests on a local port.
  Dropping it shuts it down gracefully
- **EventRouter**: Routes incoming events based on subscription IDs
- **NotificationPayload**: Generic data structure containing subscription ID, event XML and
  arrival instant
- **FirewallDetectionCoordinator** / **FirewallStatus**: per-device detection of whether
  callbacks reach the server at all, decided by whether a first event arrives in time

## Usage

Depend on it by its published name, bound to the `callback_server` lib name:

```toml
[dependencies]
callback-server = { package = "sonos-sdk-callback-server", path = "../callback-server", version = "0.11.2" }
```

The only consumer is `sonos-sdk-stream`, which maps each subscription ID back to the
speaker and service it belongs to and parses the event XML.

## Architecture

The callback-server is a thin layer that:

1. Binds to an available port in a specified range
2. Validates incoming UPnP NOTIFY requests
3. Extracts subscription IDs and event XML
4. Routes events to registered handlers via channels

All device-specific logic (speaker IDs, service types, event parsing) is handled by the consuming crate.

Requests are rejected with a status code rather than forwarded when the method is not NOTIFY
(404), `Content-Length` is absent (411), the body exceeds the size cap (413), or the SID header
is missing or an `NT`/`NTS` header is present with the wrong value (400; each is checked on its
own). A NOTIFY for a subscription that is not registered is answered 200 and held briefly, then
replayed once registration lands, since Sonos can deliver the first event before the SUBSCRIBE
response has been processed.

## Dependencies

- `tokio`: Async runtime
- `axum`: HTTP server framework (one catch-all NOTIFY route)
- `if-addrs`: IPv4 interface enumeration for callback address selection
- `tracing`: Structured logging

Dev-only: `reqwest` (test client for driving the server end to end).

## Testing

Run tests from the crate directory:

```bash
cd callback-server
cargo test
```

Or from the workspace root, using the published package name:

```bash
cargo test -p sonos-sdk-callback-server
```

## License

Licensed under either of [Apache License, Version 2.0](../LICENSE-APACHE) or
[MIT license](../LICENSE-MIT), at your option.
