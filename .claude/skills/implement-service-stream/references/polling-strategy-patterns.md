# Polling Patterns

## Overview

Polling is the fallback when a service's UPnP events do not arrive: the SUBSCRIBE failed (it is
retried meanwhile), no first NOTIFY arrived within 1 s of the SUBSCRIBE (the first poll goes
out at once, and the device is marked silent at 15 s), or the device already missed one and the
worker marked it silent. The registration's state machine
(`sonos-events/src/registration/machine.rs`) decides when; its task does the polling. Each service needs one arm in
the `match` in `poll_sonos()` in `sonos-events/src/polling/strategies.rs`.

## How a Poll Works

```rust
async fn poll_sonos(
    client: &SonosClient,
    ip: IpAddr,
    service: Service,
) -> PollingResult<EventData> {
    let poll: fn(&SonosClient, &str) -> Result<EventData, ApiError> = match service {
        Service::AVTransport => {
            |client, ip| av_transport::state::poll(client, ip).map(EventData::AVTransport)
        }
        // ... one arm per service ...
        // New-service wildcard: `Service` is #[non_exhaustive] ...
        _ => return Err(PollingError::Unsupported(service)),
    };

    let client = client.clone();
    let ip = ip.to_string();
    tokio::task::spawn_blocking(move || poll(&client, &ip))
        .await
        .map_err(|e| PollingError::TaskFailed(format!("polling task panicked: {e}")))?
        .map_err(|e| PollingError::Network(e.to_string()))
}
```

- **The arm** is a non-capturing closure, so it coerces to the `fn` pointer. It calls the
  service's sonos-api `state::poll()` and wraps the result in the service's `EventData` variant.
- **Blocking I/O** stays off the runtime: `poll()` uses blocking `ureq`, so `poll_sonos` runs it
  on `spawn_blocking`.
- **Change detection** is the registration task's job (`sonos-events/src/registration/task.rs`).
  It compares each poll's `EventData` with the previous one using `PartialEq` and emits an event only when they differ, so the State type
  must derive `PartialEq` (sonos-api's State types all do).

## Adding a Service

```rust
Service::NewService => |client, ip| {
    new_service::state::poll(client, ip).map(EventData::NewService)
},
```

Put it above the `New-service wildcard` arm. `Service` is `#[non_exhaustive]`, so a new
variant without an arm is not a compile error: it falls into the wildcard, which sends no
request and returns `PollingError::Unsupported`, so the service never polls.

### Action-Only Services

A service with no Get operations (GroupManagement) has nothing to read. Its arm returns a
constant state without a request. sonos-api's State types are `#[non_exhaustive]`, so
sonos-events cannot write a struct literal; it uses `Default`:

```rust
Service::GroupManagement => {
    return Ok(EventData::GroupManagement(GroupManagementState::default()));
}
```

The first poll emits that state once; every later poll equals it, so nothing more is emitted.

## State Guidelines

`poll()` in sonos-api should produce a State that is equal across two polls of an unchanged
device:

- Leave out values that change on their own between polls without being state, such as a
  free-running position counter, or the service will look changed on every poll.
- Use `None` for a value the device did not report, consistently, rather than a default that
  differs from what a UPnP event would carry.
- `HashMap` fields are fine: `PartialEq` on a map ignores iteration order.

## Errors

A failed request becomes `PollingError::Network`; the polling loop retries it with exponential
backoff, capped at `max_polling_interval`, and never gives up. A panic
inside the blocking task becomes `PollingError::TaskFailed`.

## Testing

The arm calls a real speaker, so test it with the script:

```bash
python .claude/skills/implement-service-stream/scripts/test_polling.py <speaker_ip> NewService
```

Polling behaviour (when it starts and stops, change detection, observation stamping, backoff)
is tested in `sonos-events/src/registration/machine.rs` and `sonos-events/src/registration/task.rs`,
the latter with the test-only `DeviceStatePoller::Fake`, which answers each poll from a closure
with no network I/O.

## Checklist

- [ ] `state::poll()` in sonos-api returns the service's State type
- [ ] The State type derives `PartialEq` and is stable across polls of an unchanged device
- [ ] Arm added to the `match` in `poll_sonos()`
- [ ] Integration tested with a real speaker
