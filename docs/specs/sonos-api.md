# sonos-api Specification

---

## 1. Purpose & Motivation

### 1.1 Problem Statement

Sonos devices expose functionality through a UPnP/SOAP interface that is verbose, untyped, and error-prone to work with directly. Developers building Sonos integrations face several challenges:

1. **XML Boilerplate**: Every UPnP operation requires constructing XML SOAP envelopes with precise formatting
2. **Lack of Type Safety**: Raw SOAP calls accept strings and return XML, with no compile-time guarantees
3. **Protocol Complexity**: The UPnP protocol has separate Control and Event endpoints, subscription management, and service-specific URIs that must be correctly addressed
4. **Inconsistent Patterns**: Each operation has slightly different request/response structures requiring custom parsing logic

Without this crate, developers must manually construct SOAP XML, manage HTTP connections, parse responses, and handle the UPnP subscription protocol - leading to duplicated code, runtime errors, and increased maintenance burden.

### 1.2 Design Goals

| Priority | Goal | Rationale |
|----------|------|-----------|
| P0 | Type-safe operation definitions | Compile-time guarantees prevent runtime XML errors and ensure API consistency |
| P0 | Stateless client design | Simplifies resource management and enables multiple concurrent clients without connection conflicts |
| P0 | Comprehensive error types | Domain-specific errors enable proper error handling and recovery strategies |
| P1 | Composable operations with validation | Builder pattern enables flexible operation configuration while preventing invalid requests |
| P1 | Efficient resource sharing | Singleton SOAP client reduces memory usage by ~95% in multi-client scenarios |
| P1 | Service-specific event parsing | Type-safe event handling enables reactive applications built on top of this crate |
| P2 | Macro-based operation definitions | Reduces boilerplate when adding new UPnP operations |

### 1.3 Non-Goals

- **Connection Management**: HTTP connection pooling is left to the one `ureq::Agent` inside the private `soap` module (§4.6). No API here opens, holds or tunes a connection.
- **Async Runtime**: Operations are blocking by design to simplify integration. Async wrappers can be added by consumers using `tokio::task::spawn_blocking`.
- **Device State Caching**: No caching of device responses. Each operation is independent and stateless.
- **Business Logic**: This crate provides raw UPnP operations. Higher-level abstractions (grouping, playback queues) belong in downstream crates like `sonos-state`.

### 1.4 Success Criteria

- [x] All UPnP operations compile with type-checked requests and responses
- [x] Invalid operation parameters are rejected at build time with descriptive errors
- [x] All UPnP services (AVTransport, RenderingControl, ZoneGroupTopology, GroupRenderingControl, GroupManagement, DeviceProperties, AlarmClock, HTControl, ContentDirectory, AudioIn) have operation and event support; Queue has event support only (ContentDirectory `Browse` reads the queue)
- [x] Error types cover all failure modes with actionable information
- [x] Operation execution requires no XML knowledge from consuming code

---

## 2. Architecture

### 2.1 High-Level Design

```
┌─────────────────────────────────────────────────────────────────────────┐
│                           Public API                                     │
│  SonosClient  │  services::*  │  ManagedSubscription  │  EventProcessor │
├─────────────────────────────────────────────────────────────────────────┤
│                        Operation Framework                               │
│  UPnPOperation  │  OperationBuilder  │  ComposableOperation            │
│  Validate trait  │  ValidationLevel                                     │
├─────────────────────────────────────────────────────────────────────────┤
│                        Service Definitions                               │
│  av_transport  │  rendering_control  │  zone_group_topology             │
│  group_rendering_control  │  group_management                            │
│  (operations + events + state per service)                               │
├─────────────────────────────────────────────────────────────────────────┤
│                        Support Infrastructure                            │
│  Service enum  │  ServiceInfo  │  ServiceScope  │  xml_utils            │
├─────────────────────────────────────────────────────────────────────────┤
│                        Error Handling                                    │
│  ApiError  │  ValidationError  │  Result<T>                             │
└─────────────────────────────────────────────────────────────────────────┘
                                    │
                                    ▼
                    ┌───────────────────────────────┐
                    │   soap (private module)       │
                    │  SOAP + GENA over ureq 3,     │
                    │  blocking                     │
                    └───────────────────────────────┘
```

**Design Rationale**: The layered architecture separates concerns cleanly:
- Public API provides user-facing types with maximum ergonomics
- Operation framework provides extensibility without exposing implementation details
- Service definitions group related operations logically
- Support infrastructure handles cross-cutting concerns like service routing
- All network I/O goes through the private `soap` module (§4.6), so the rest of the crate is
  about API semantics

### 2.2 Module Structure

```
src/
├── lib.rs                     # Public API surface, re-exports
├── client.rs                  # SonosClient implementation
├── error.rs                   # ApiError and Result types
├── service.rs                 # Service enum and ServiceInfo
├── subscription.rs            # ManagedSubscription lifecycle management
├── types.rs                   # SpeakerId, GroupId newtypes
├── operation/
│   ├── mod.rs                 # UPnPOperation, Validate, ValidationLevel,
│   │                          #   response helpers
│   ├── builder.rs             # OperationBuilder, ComposableOperation
│   └── macros.rs              # define_upnp_operation!,
│                              #   define_operation_with_response! (crate-private)
├── events/
│   ├── mod.rs                 # Re-exports EventProcessor
│   ├── processor.rs           # EventProcessor: NOTIFY body -> service event type
│   └── xml_utils.rs           # quick-xml/serde helpers (crate-private)
├── soap/                      # SOAP + GENA transport (private, §4.6)
│   ├── mod.rs                 # SoapClient singleton, device_url, envelope scan
│   └── error.rs               # SoapError
└── services/
    ├── mod.rs                 # Service modules
    ├── events.rs              # Subscription operations (Subscribe, Renew, Unsubscribe; crate-private)
    ├── alarm_clock/           # 4 operations
    │   ├── mod.rs
    │   ├── operations.rs      # ListAlarms, CreateAlarm, UpdateAlarm, DestroyAlarm (AlarmSettings)
    │   ├── events.rs          # AlarmClockEvent (plain properties, no LastChange)
    │   └── state.rs           # AlarmClockState + poll()
    ├── audio_in/              # 2 operations; line-in speakers only
    │   ├── mod.rs
    │   ├── operations.rs      # GetLineInLevel, SetLineInLevel (1-10)
    │   ├── events.rs          # AudioInEvent (plain properties, no LastChange)
    │   └── state.rs           # AudioInState + poll()
    ├── av_transport/          # 30 operations
    │   ├── mod.rs             # AVTransport service
    │   ├── operations.rs      # Play, Pause, Stop, Seek, queue, alarms, ...
    │   ├── events.rs          # AVTransportEvent parsing
    │   └── state.rs           # AVTransportState + poll()
    ├── content_directory/     # 2 operations; not on satellites
    │   ├── mod.rs
    │   ├── operations.rs      # Browse (+ paged browse_children), GetSystemUpdateID
    │   ├── didl.rs            # DidlObject: DIDL-Lite of any container (queue, favorites, playlists)
    │   ├── events.rs          # ContentDirectoryEvent (plain properties, no LastChange)
    │   └── state.rs           # ContentDirectoryState + poll()
    ├── rendering_control/     # 16 operations
    │   ├── mod.rs
    │   ├── operations.rs      # GetVolume, SetVolume, mute, bass, treble, loudness, output fixed, Trueplay, EQ
    │   ├── events.rs
    │   └── state.rs
    ├── group_rendering_control/   # 6 operations
    │   ├── mod.rs
    │   ├── operations.rs      # group volume / mute / snapshot
    │   ├── events.rs
    │   └── state.rs
    ├── device_properties/     # 5 operations
    │   ├── mod.rs
    │   ├── operations.rs      # GetZoneAttributes, Get/SetLEDState, Get/SetButtonLockState
    │   ├── events.rs          # DevicePropertiesEvent (plain properties, no LastChange)
    │   └── state.rs           # DevicePropertiesState + poll()
    ├── ht_control/            # 4 operations; home-theater speakers only
    │   ├── mod.rs
    │   ├── operations.rs      # Get/SetIRRepeaterState, Get/SetLEDFeedbackState
    │   ├── events.rs          # HTControlEvent (plain properties, no LastChange)
    │   └── state.rs           # HTControlState + poll()
    ├── queue/                 # no operations (events only); not on satellites
    │   ├── mod.rs
    │   ├── operations.rs      # SERVICE + subscribe helpers
    │   ├── events.rs          # QueueEvent (LastChange, one QueueID block per queue)
    │   └── state.rs           # QueueState + poll() (one-object Browse of Q:0)
    ├── group_management/      # 4 operations
    │   ├── mod.rs             # SERVICE + subscribe helpers live here, not in operations.rs
    │   ├── operations.rs      # AddMember, RemoveMember, ...
    │   ├── events.rs
    │   └── state.rs           # no poll(): the service is action-only
    └── zone_group_topology/   # 1 operation
        ├── mod.rs
        ├── operations.rs      # GetZoneGroupState
        ├── events.rs
        └── state.rs
```

Every service directory has the same four-file shape: `mod.rs`, `operations.rs`, `events.rs`,
`state.rs`. There are exactly eleven of them. `content_directory` adds a fifth, `didl.rs`.

| Module | Responsibility | Visibility |
|--------|---------------|------------|
| `client` | Execute operations via SOAP client | `pub` |
| `error` | Error types for all failure modes | `pub` |
| `service` | Service routing and metadata | `pub` |
| `subscription` | UPnP subscription lifecycle | `pub` |
| `operation` | Operation traits and builder | `pub` |
| `events` | `EventProcessor`, which dispatches a NOTIFY body to its service's event type | `pub` |
| `services::*` | Service-specific operations and events | `pub` |
| `soap` | HTTP transport for SOAP control calls and GENA subscriptions | private |

### 2.3 Key Types

#### `SonosClient`

```rust
#[derive(Debug, Clone)]
pub struct SonosClient {
    soap_client: SoapClient,
}
```

**Purpose**: Primary entry point for executing operations and managing subscriptions.

**Invariants**:
- Always holds a clone of the shared SOAP client
- Cheap to clone and share across threads: `SoapClient` wraps a `ureq::Agent`, whose clones
  share one connection pool, and an `Arc` of the unreachable-host memo

**Reachability**: `mark_reachable(ip)` tells the shared memo a speaker is up;
`always_attempting()` returns a client that tries even a skipped speaker (§4.6). With the
`test-support` feature, `mark_unreachable(ip)` and `is_skipping(ip)` let tests set and read
the memo.

**Ownership**: Created by users, owned by users. Multiple clients can coexist sharing the same underlying HTTP resources.

#### `Service`

```rust
// src/service.rs — eleven variants
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Service {
    AVTransport,            // :46
    RenderingControl,       // :49
    GroupRenderingControl,  // :52
    ZoneGroupTopology,      // :55
    GroupManagement,        // :58
    DeviceProperties,       // :62
    AlarmClock,             // :65
    HTControl,              // :70
    ContentDirectory,       // :75
    AudioIn,                // :81
    Queue,                  // :86
}
```

**Purpose**: identifies UPnP services for routing operations and subscriptions.

**Invariants**: each variant maps to exactly one UPnP service with known endpoints.

`#[non_exhaustive]` since 0.15, so adding a service is not a breaking change. Inside sonos-api
the `name()`, `info()` and `scope()` matches stay exhaustive, so a new variant cannot compile
without its endpoints and scope. Other crates need a wildcard arm. The workspace's are in
sonos-events (`poll_sonos`, `convert_api_event_data`); each is commented so a new service's
author knows to replace it with a real arm.

**Methods**: `name()` (`:118`), `info()` (`:138`, returning `ServiceInfo { endpoint, service_uri,
event_endpoint }`, `:91`), and `scope()` (`:203`, returning `ServiceScope`, `:104`). The scope
mapping is what downstream crates use to decide whether a subscription is per-speaker
(`RenderingControl`, `DeviceProperties`, `HTControl`, `AudioIn`), per-network (`ZoneGroupTopology`, `AlarmClock`, `ContentDirectory`) or per-coordinator (`AVTransport`,
`GroupRenderingControl`, `GroupManagement`, `Queue`). `Queue` is per-coordinator because a
group plays its coordinator's queue; ContentDirectory serves that same queue as `Q:0` but
stays per-network for the household's favorites and playlists, so the queue's version is
read from the coordinator's Queue events instead of its `ContainerUpdateIDs`.

There is no `Display` impl, no `FromStr`, and no `all()` iterator.

#### `ManagedSubscription`

```rust
pub struct ManagedSubscription {
    sid: String,
    device_ip: String,
    service: Service,
    state: Arc<Mutex<SubscriptionState>>,
    soap_client: SoapClient,
}
```

**Purpose**: Manages UPnP subscription lifecycle with expiration tracking and automatic cleanup.

**Invariants**:
- `sid` is a valid UPnP subscription ID returned by the device
- `state.active` is `false` after `unsubscribe()` or `drop()`
- Renewal must happen before `expires_at` to maintain subscription; it falls due once half the
  granted timeout has passed (see 4.3)

**Ownership**: Created by `SonosClient`, owned by users. `Drop` implementation sends unsubscribe request.

---

## 3. Code Flow

### 3.1 Primary Flow: Execute Operation

```
┌──────────────────┐     ┌──────────────────┐     ┌──────────────────┐
│  Convenience fn  │────▶│  .build()        │────▶│ execute_enhanced │
│  -> Builder      │     │  validates       │     │                  │
└──────────────────┘     └──────────────────┘     └──────────────────┘
       │                        │                        │
       ▼                        ▼                        ▼
  macros.rs:73             builder.rs:57           client.rs:70
                                                          │
                                        ┌─────────────────┴────────────────┐
                                        ▼                                  ▼
                              ┌──────────────────┐             ┌──────────────────┐
                              │ build_payload    │             │  soap_client     │
                              │ (revalidates)    │             │  .call()         │
                              └──────────────────┘             └──────────────────┘
                                 builder.rs:97                     client.rs:81
                                                                          │
                                                                          ▼
                                                                 ┌──────────────────┐
                                                                 │  parse_response  │
                                                                 │  XML to struct   │
                                                                 └──────────────────┘
                                                                    builder.rs:108
```

**Step-by-step**:

1. **Construct** (`src/operation/macros.rs:73`): a macro-generated convenience function — e.g.
   `av_transport::play_operation(..)` — returns an `OperationBuilder<Op>`.

2. **Build** (`src/operation/builder.rs:57`): `.build()` runs `Validate::validate` at the
   configured `ValidationLevel` and freezes the result into a `ComposableOperation<Op>`.

3. **Entry** (`src/client.rs:70`): the caller invokes
   `client.execute_enhanced::<Op>(ip, operation)`. This is the only execution path real call
   sites use — for example `sonos-sdk/src/speaker.rs:287`,
   `sonos-sdk/src/property/handles.rs:585`, and each service's `state::poll` such as
   `sonos-api/src/services/rendering_control/state.rs:55`.

4. **Payload Construction** (`src/operation/builder.rs:97`): `ComposableOperation::build_payload()`
   calls `Op::build_payload(&request)`, which the macros generate to revalidate at
   `ValidationLevel::Basic` before emitting XML. A rejection converts through
   `From<ValidationError>` to `ApiError::InvalidParameter`.

5. **SOAP Transport** (`src/client.rs:81`): the client resolves `Op::SERVICE.info()` and
   calls `soap_client.call()` with `device_url(ip, endpoint)`, the service URI, the action
   name and the payload (§4.6).

6. **Response Parsing** (`src/operation/builder.rs:108`): `parse_response(&xml)` forwards to
   `Op::parse_response`, deserializing the raw envelope text into the typed response struct.

### 3.2 Secondary Flow: Subscribe to Events

```
┌──────────────────┐     ┌──────────────────┐     ┌──────────────────┐
│  client.subscribe│────▶│  SubscribeOp     │────▶│  Create Managed  │
│  (ip, service,   │     │  ::execute()     │     │  Subscription    │
│   callback_url)  │     │                  │     │                  │
└──────────────────┘     └──────────────────┘     └──────────────────┘
       │                        │                        │
       ▼                        ▼                        ▼
  client.rs:125            services/events.rs:47   subscription.rs:105
```

**Step-by-step**:

1. **Entry** (`src/client.rs:125`): the caller invokes `client.subscribe(ip, service, callback_url)`,
   which hard-codes a 1800-second timeout and delegates to `create_managed_subscription()`
   (`:193`). `subscribe_with_timeout()` (`:146`) is the variant that takes the timeout.

2. **Subscribe Request** (`src/services/events.rs:47`): `SubscribeOperation::execute()` sends
   HTTP SUBSCRIBE to `device_url(ip, event_endpoint)`. This and its siblings
   (`UnsubscribeOperation::execute`, `:99`; `RenewOperation::execute`, `:149`) take a raw
   `&SoapClient` and do not implement `UPnPOperation` — the UPnP subscription verbs are not
   SOAP actions. All three are crate-private: `ManagedSubscription` is their only caller.

3. **Managed Subscription** (`src/subscription.rs:105`): `ManagedSubscription::create()` — which
   is `pub(crate)`, so the client is the only way in — stores the SID, calculates expiration,
   and returns the managed wrapper.

### 3.3 Error Flow

```
[SoapError]         ──▶ [From<SoapError>]     ──▶ [Result<T, ApiError>]
[validation error]  ──▶ [ValidationError]     ──▶ [ApiError::InvalidParameter]
[subscription error]──▶ [ApiError::SubscriptionError]
```

`From<SoapError>` (`src/error.rs`) maps `Network` → `NetworkError`, `Parse` → `ParseError`,
`Fault { code, .. }` → `SoapFault(code)` and `Status(code)` → `HttpStatus(code)`. Only the GENA
calls produce `Status`, so a SOAP control call never returns `HttpStatus`.

**Error handling philosophy**: Errors are domain-specific and actionable. Network errors are distinguished from parse errors, SOAP faults include error codes, and validation errors specify which parameter failed and why.

---

## 4. Features

### 4.1 Feature: Type-Safe Operations

#### What

Operations are unit structs implementing `UPnPOperation` (`src/operation/mod.rs:103`) with
associated request and response types. 74 operations implement it across ten of the eleven services (`queue` has none):
60 generated by `define_upnp_operation!` / `define_operation_with_response!`
(`src/operation/macros.rs:26`, `:138`) and 14 hand-written where the request or response needs
handling the macros cannot express — `AddURIToQueueOperation`
(`src/services/av_transport/operations.rs:460`), `GetMuteOperation`
(`src/services/rendering_control/operations.rs:130`), `GetLoudnessOperation` (`:332`),
`GetOutputFixedOperation` (`:423`), `GetRoomCalibrationStatusOperation` (`:473`),
`GetEQOperation` (`:618`), `SetEQOperation` (`:665`),
`GetGroupMuteOperation` (`src/services/group_rendering_control/operations.rs:129`),
`AddMemberOperation` (`src/services/group_management/operations.rs:50`), and
`GetLEDStateOperation` (`src/services/device_properties/operations.rs:64`),
`GetButtonLockStateOperation` (`:124`) and `GetLEDFeedbackStateOperation`
(`src/services/ht_control/operations.rs:81`), whose `On`/`Off` answers are read as `bool`, and
`CreateAlarmOperation` and `UpdateAlarmOperation`
(`src/services/alarm_clock/operations.rs`), which take their ten settings as one validated
`AlarmSettings` and send no `InstanceID` (the AlarmClock SCPD has none).

#### Why

Compile-time type checking prevents common errors like:
- Missing required parameters
- Wrong parameter types
- Incorrect service/action combinations

#### How

```rust
// src/operation/mod.rs:103
pub trait UPnPOperation {
    type Request: Serialize + Validate;              // :105
    type Response: for<'de> Deserialize<'de>;        // :108
    const SERVICE: Service;                          // :111
    const ACTION: &'static str;                      // :114

    fn build_payload(request: &Self::Request) -> Result<String, ValidationError>;  // :126
    fn parse_response(xml: &str) -> Result<Self::Response, ApiError>;              // :138
}
```

Two methods, no provided ones. The `Serialize`/`Deserialize` bounds are not exercised: every
payload and response goes through `build_payload`/`parse_response`.
The macros do not generate a `Validate` impl (`src/operation/macros.rs:45`, `:237`), so each
operation module hand-writes its own — which is where per-parameter range and enum checks live.

A safety rail sits in the no-mapping macro arm: it emits
`assert_derivable_arg_name(stringify!($field))` (`src/operation/macros.rs:264`), a `const fn`
(`src/operation/mod.rs:283`) that makes a multi-word request field a **compile error** unless
`request_xml_mapping:` is supplied.

`parse_response` receives the **raw response body as text**, not a parsed DOM.
`SoapClient::call` deliberately returns `String`: the `soap` module owns transport and
SOAP-fault detection, so an `Ok` body is guaranteed to be a fault-free `<{action}Response>`
envelope, but response *shape* is service-specific and is the operation's business. That
split keeps the transport free of any per-service knowledge, with one XML library
(`quick-xml`) end to end.

```rust
// Example usage
let play_op = av_transport::play_operation("1".to_string()).build()?;
client.execute_enhanced("192.168.1.100", play_op)?;
```

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Traits over dynamic dispatch | Runtime operation registry | Type safety, zero-cost abstractions, IDE support |
| Associated types | Generic parameters | Cleaner API, each operation has exactly one request/response type |
| Const ACTION | Method returning &str | Compile-time string embedding, no runtime overhead |

### 4.2 Feature: Operation Builder Pattern

#### What

`OperationBuilder<Op>` provides a fluent API for choosing an operation's validation level before execution.

#### Why

- Separates operation configuration from execution
- Enables validation before network calls

#### How

```rust
let play_op = av_transport::play_operation("1".to_string())
    .with_validation(ValidationLevel::Basic)
    .build()?;
```

**Implementation** (`src/operation/builder.rs:16-66`):
- `OperationBuilder<Op>` (`:16`) stores the request and validation level
- `build()` (`:57`) validates the request and returns a `ComposableOperation<Op>` (`:75`),
  which holds only the request

`ValidationLevel` (`src/operation/mod.rs:71`) has exactly two variants: `None` and `Basic`
(the `#[default]`). `None` only skips the check in `build()`: the macro-generated
`build_payload()` validates at `Basic` regardless, so `execute_enhanced` still rejects the
request, as `ApiError::InvalidParameter`, before any network traffic.

Despite the "composable" naming there is no chaining, batching or sequencing API — no
`and_then`, no `Batch`, no `Sequence`. Operations run one at a time.

### 4.3 Feature: Managed Subscriptions

#### What

`ManagedSubscription` wraps UPnP subscription lifecycle with:
- Expiration tracking
- Manual renewal API
- Automatic cleanup on drop

#### Why

UPnP subscriptions have complex lifecycle requirements:
- Must be renewed before expiration (typically 30 minutes)
- Must be explicitly unsubscribed to free device resources
- State must be tracked to prevent operations on expired subscriptions

#### How

```rust
let subscription = client.subscribe(
    "192.168.1.100",
    Service::AVTransport,
    "http://callback.url"
)?;

// Check if renewal is needed
if subscription.needs_renewal() {
    subscription.renew()?;
}

// Automatic cleanup when dropped
```

**Implementation** (`src/subscription.rs:47`):
- `create()` (`:102`, `pub(crate)`) executes the subscribe operation and stores the SID
- `renew()` (`:229`) sends the renewal request and updates the expiration
- `unsubscribe()` (`:266`) ends it explicitly; `Drop` (`:283`) does the same on a best-effort
  basis

Both `renew()` and `unsubscribe()` take `&self`, not `&mut self` — the mutable state lives
behind an `Arc<Mutex<SubscriptionState>>` (`:55`), so a subscription can be renewed from a
shared handle. The read-only accessors are `subscription_id()` (`:152`), `is_active()` (`:157`),
`needs_renewal()` (`:167`), `time_until_renewal()` (`:178`), `renewal_due_in()` (`:205`) and
`expires_at()` (`:213`).

**Renewal is due at half the granted timeout.** The grant is the `TIMEOUT` the device returned
on the last SUBSCRIBE or RENEW (`SubscriptionState::timeout_seconds`), and the subscription is due
once at most half of it remains: 900 s into the default 1800 s grant. This is the GENA convention,
and it leaves the second half for a failed or slow renewal to be retried before the device drops
the SID. It replaced a fixed 300 s margin, which made any grant of 300 s or less due the moment it
was created. The timing is one pure function, `renewal_delay(granted, remaining)` (`:96`), with no
clock reads, so it is unit-tested directly:

- it returns zero once due, once expired, and for a grant of zero;
- `remaining` is capped at `granted`, so one computed delay never exceeds half the grant. More
  time left than was granted can only mean the wall clock went backwards. The cap does **not**
  repair that case: `expires_at` is a `SystemTime` that only a renewal moves, so every check sees
  the same inflated `remaining` and renewal waits until the wall clock catches up, by which time
  the device may have dropped the SID. Recovery is `sonos-events`' resubscribe on 412. Moving
  expiry to a monotonic clock was considered and not done, since `Instant` does not reliably
  advance across host sleep either;
- `TIMEOUT: Second-infinite`, or a missing or malformed header, never reaches it as "infinite":
  the `soap` module's `granted_timeout` records the *requested* timeout instead, so such a subscription
  is renewed at half of what was asked for. A RENEW the device did not need costs one request.

`needs_renewal()` and `time_until_renewal()` are built on it and keep their contracts:
`time_until_renewal()` still returns the time until *expiry*, and only once renewal is due.
`renewal_due_in()` is the forward-looking form, `Some(ZERO)` when due and `None` when inactive,
for a loop that wants to sleep until the next renewal rather than poll.

### 4.4 Feature: Service-Specific Event Parsing

#### What

Each service module provides a strongly-typed event structure whose `from_xml` converts raw UPnP NOTIFY XML into structured data, and whose `into_state()` converts that into the service's state snapshot.

#### Why

- Raw UPnP events are XML with nested, escaped content
- Type-safe events enable pattern matching and field access
- Centralized parsing ensures consistency across the SDK

#### How

```rust
// Parse AVTransport event
let event = AVTransportEvent::from_xml(event_xml)?;
println!("Transport state: {:?}", event.transport_state());

// When the service is only known at runtime (sonos-events' case)
let event = EventProcessor::new().process_upnp_event(Service::AVTransport, event_xml)?;
let event = event.downcast::<AVTransportEvent>().expect("dispatched on the service");
```

**Implementation** (`src/events/`, `src/services/*/events.rs`):
- `quick_xml::de::from_str` deserializes the raw NOTIFY body straight into the event struct
- `xml_utils` (crate-private) supplies the shared pieces: `parse()` (deserialize + wrap the
  error as `ApiError::ParseError`), `deserialize_nested` / `deserialize_zone_group_state` for
  the escaped-XML-inside-an-element pattern, and `ValueAttribute` for `<Foo val="..."/>`
- `EventProcessor::process_upnp_event(service, xml)` (`src/events/processor.rs`) matches on
  the service, calls that event type's `from_xml`, and returns it as
  `Box<dyn Any + Send + Sync>`. The match is exhaustive over `Service`, so a new service
  cannot be forgotten. Speaker, subscription and timestamp context belong to the caller
  (`sonos-events`' `EnrichedEvent`), not to this crate

#### Why there is no namespace preprocessing

UPnP event XML is heavily namespaced (`e:propertyset`, `e:property`, `dc:title`,
`upnp:albumArtURI`), and it is tempting to strip prefixes with a hand-written tokenizer
before deserializing. That step is **redundant**: quick-xml's serde deserializer matches on
the element's *local* name, so `<e:property>` deserializes as `property` with no
preprocessing at all.

It is also unsafe to attempt. A tokenizer that treats `<!...>` as "copy until the first `>`"
truncates any CDATA section, comment or DOCTYPE internal subset containing a `>` — a
`<dc:title><![CDATA[3 > 2]]></dc:title>` corrupts the whole body. Letting the real parser
handle namespaces avoids that class of bug entirely.

**Consequence for anyone adding an event type**: write `#[serde(rename = "...")]` values
*without* prefixes. `rename = "dc:title"` cannot match anything. There is a regression
test for the CDATA/comment case in `src/events/xml_utils.rs`.

### 4.5 Feature: Declarative Operation Macros

#### What

`define_upnp_operation!` and `define_operation_with_response!` macros generate operation structs, request/response types, and trait implementations from declarative syntax. They are crate-private (`pub(crate) use` from `src/operation/macros.rs`, imported as `crate::operation::define_*`).

#### Why

- Reduces boilerplate from ~50 lines to ~10 lines per operation
- Ensures consistent patterns across all operations
- Makes adding new operations straightforward

#### How

```rust
define_upnp_operation! {
    operation: PlayOperation,
    action: "Play",
    service: AVTransport,
    request: { speed: String },
    response: (),
    payload: |req| format!("<InstanceID>{}</InstanceID><Speed>{}</Speed>",
                           req.instance_id, req.speed),
    parse: |_xml| Ok(()),
}
```

**Implementation** (`src/operation/macros.rs`):
- Uses `::paste::paste!` for identifier manipulation, so call sites need no import
- Generates `{Op}Request`, `{Op}Response` structs with serde derives
- Generates `UPnPOperation` implementation
- Generates convenience function (`play_operation()`)

#### Request element names must be explicit

UPnP argument names come from each device's SCPD, not from a naming convention. Their
casing is **not recoverable from snake_case field names**:

| Request field | Correct UPnP element | Naive first-char capitalization |
|---------------|---------------------|---------------------------------|
| `object_id` | `ObjectID` | `Object_id` |
| `update_id` | `UpdateID` | `Update_id` |
| `starting_index` | `StartingIndex` | `Starting_index` |
| `number_of_tracks` | `NumberOfTracks` | `Number_of_tracks` |
| `enqueued_uri` | `EnqueuedURI` | `Enqueued_uri` |
| `enqueued_uri_meta_data` | `EnqueuedURIMetaData` | `Enqueued_uri_meta_data` |
| `channel` | `Channel` | `Channel` (correct — single word) |

`define_operation_with_response!` therefore accepts an optional `request_xml_mapping:`
block that mirrors the existing `xml_mapping:` idiom used for response fields:

```rust
define_operation_with_response! {
    operation: SaveQueueOperation,
    action: "SaveQueue",
    service: AVTransport,
    request: { title: String, object_id: String },
    response: SaveQueueResponse { assigned_object_id: String },
    request_xml_mapping: {
        title: "Title",
        object_id: "ObjectID",
    },
    xml_mapping: { assigned_object_id: "AssignedObjectID" },
}
```

**Why optional**: the macro has ~16 call sites, all of which predate this block. Making it
an additional macro arm kept the change additive.

**Why safe**: the block-less arm now asserts at compile time
(`operation::assert_derivable_arg_name`) that every request field is a single word.
A multi-word field without a `request_xml_mapping:` entry is a build failure rather
than a malformed request discovered against a device. When the block is present it
must list every request field — the generated `build_payload` destructures the request
struct exhaustively, so an omission also fails to compile. The block's order
determines argument order in the SOAP body.

**Escaping**: both macro arms route every argument value through `xml_escape`.
Hand-written `UPnPOperation` impls must call it explicitly; see §10.3.

### 4.6 Feature: SOAP transport (`soap` module)

#### What

`src/soap/` is the only code in the crate that touches the network. It is private:
`SoapClient`, `SoapError` and `device_url` are all `pub(crate)`, and callers see only
`ApiError`. Until 0.14.0 it was the separate `sonos-sdk-soap-client` crate on `ureq` 2;
folding it in removed that crate, `ureq` 2 and `base64` from the shipped graph.

- **`device_url(ip, path)`** builds `http://{ip}:1400/{path}`. Port 1400 is written down
  here and nowhere else; every method below takes a full URL.
- **`SoapClient::call(url, service_uri, action, payload)`** wraps the payload in a SOAP
  envelope, POSTs it with a `SOAPACTION` header and returns the response body as text.
- **`subscribe(url, callback, timeout)`, `renew(url, sid, timeout)`, `unsubscribe(url, sid)`**
  send the GENA `SUBSCRIBE`/`UNSUBSCRIBE` requests, which are plain HTTP with headers
  (`CALLBACK`, `NT`, `SID`, `TIMEOUT`) and no SOAP body.

#### Why

- **One connection pool.** `SoapClient::get()` returns a process-wide `LazyLock`
  singleton, and every `SonosClient` and `ManagedSubscription` holds a clone of it. The
  clone is a `ureq::Agent` clone, which shares the pool rather than copying it. A Sonos
  speaker answers every SOAP and GENA request with `Connection: close` (checked on
  firmware 92.0), so in practice no speaker connection is reused; the pool matters only
  for a device that keeps connections alive. Test servers in `soap::tests` send the same
  header, because one that closes without it races the agent's reuse of the connection.
- **A fault is not a network error.** UPnP reports a refused action as **HTTP 500 with a
  `<s:Fault>` body**. The agent is built with `http_status_as_error(false)`, so every
  status comes back as a response whose body can be read. Mapping an error status straight
  to `Network` without reading the body would make fault detection dead code in
  production: every device refusal would look like an unplugged speaker.
- **Typed GENA statuses.** A GENA request has no SOAP body to explain a failure, so the
  status is the whole answer. A non-2xx becomes `SoapError::Status(u16)` and then
  `ApiError::HttpStatus(u16)`. `sonos-events` resubscribes on `HttpStatus(412)`, the answer
  for a SID the speaker has forgotten; before 0.14.0 it matched "HTTP 412" in an error string.

#### How

The agent (`SHARED_SOAP_CLIENT` in `src/soap/mod.rs`) is configured once:

| Setting | Value | Why |
|---------|-------|-----|
| `timeout_connect` | 1.5 s (`CONNECT_TIMEOUT`) | Fail fast on an unreachable speaker. A live connect on a LAN takes a few ms; 1.5 s rather than 1 s leaves room for a portable speaker waking from sleep |
| `timeout_recv_response` | 10 s | Slow speakers and networks |
| `timeout_recv_body` | 10 s | Same, for the body |
| `http_status_as_error(false)` | | Read fault bodies on HTTP 500 (above) |
| `allow_non_standard_methods(true)` | | `SUBSCRIBE` and `UNSUBSCRIBE` are not standard HTTP methods |

None of these are configurable; changing one means editing `SoapClient::new`.

**Unreachable hosts are remembered** (`DeadHosts`, keyed by the URL's host). Without it each
request to a speaker that is off or on another network paid the full connect timeout again,
so a command touching several such speakers took tens of seconds. Each host keeps two
instants, `failed_at` and `alive_at`:

| What happened | Memo |
|---------------|------|
| Connect timed out (`ureq::Timeout::Connect`) or `HostUnreachable` | `failed_at` = now, unless `alive_at` is later than the moment the attempt began |
| Any response, whatever its status (including a SOAP fault) | `alive_at` = now |
| `SonosClient::mark_reachable(ip)` | `alive_at` = now |
| `NetworkUnreachable`, `NetworkDown` | Unchanged: they describe this machine's network (Wi-Fi off, a VPN switching), and recording them would mark every speaker dead at once |
| Refused connection, slow reply (receive timeout), other errors | Unchanged: the host answered, or the failure says nothing about reachability |

A host is skipped while `failed_at` is under `DEAD_HOST_TTL` (30 s) old and later than
`alive_at`. While it is, `call`, `subscribe`, `renew` and `unsubscribe` to it return
`SoapError::Network("{host} is unreachable (connect failed in the last 30 s)")` at once, with
no network I/O; that is `ApiError::NetworkError` to callers. The first request after 30 s goes
to the network again.

Two rules keep the memo from blocking a speaker that is back:

- **Proof from elsewhere ends the skip.** `SonosClient::mark_reachable(ip)` sets `alive_at`.
  sonos-sdk calls it for every speaker it has just read from the network (an SSDP reply and
  description fetch, or a `from_ips()` description fetch), and sonos-events for every NOTIFY on
  a known SID. Both arrive over other HTTP clients, so the memo would not see them otherwise.
  Before, a speaker whose connect timed out while it woke was skipped for 30 s even after it
  answered SSDP, and `from_ips()` built a system without its topology.
- **A late failure is ignored.** `exchange` notes when each attempt began, and a failure whose
  attempt began before `alive_at` is not recorded: a connect that was already timing out says
  nothing about the host as it is now (`test_late_failure_after_a_mark_is_ignored`).

**Clients that always attempt.** `SonosClient::always_attempting()` returns a client that skips
the check but still updates the memo (`SoapClient::skip_dead` off). The flag lives on the
handle, not in `exchange`'s callers, so a `ManagedSubscription` created through such a client
renews and unsubscribes the same way. sonos-events uses one for its SUBSCRIBEs and polls: its
own backoff already paces a missing speaker, and the first attempt after the speaker answers
must go out rather than wait out the 30 s. Every other caller keeps the fast failure.

Two requests racing to a host not yet recorded can each pay one connect timeout. The memo is
per process and in memory only. Tests cover the window by back-dating a recorded failure. With
the `test-support` feature, `SonosClient::mark_unreachable(ip)` records a failure and
`is_skipping(ip)` reads the memo, so other crates' tests can put a speaker in it without a
real timeout.

**Control responses** go through `control_result(status, body, action)`:

| Status | Body | Result |
|--------|------|--------|
| 2xx | Fault-free `<{action}Response>` envelope | `Ok(body)` |
| 2xx | Anything else | `Fault` or `Parse` from the envelope scan |
| non-2xx | `<s:Fault>` envelope | `SoapError::Fault { code, description }` |
| non-2xx | `<{action}Response>` envelope, no fault | `Network("HTTP {status}")` |
| non-2xx | Anything else | `Network("HTTP {status}: {body}")` |

Transport failures (refused connection, timeout, DNS, a host in the unreachable memo) are
`SoapError::Network`. An `Ok` from
`call` is therefore a contract: the body is an envelope carrying `<{action}Response>` and no
top-level `<Fault>`.

**The envelope scan** (`scan_envelope`) is one streaming `quick-xml` pass, with no DOM. It
keeps a stack of element *local* names (so `s:Body` matches `Body`) and answers three
questions at once: is there a `<Body>`, a `<Fault>` under it, and a `<{action}Response>`.
Three details are deliberate:

- **Path-exact matching.** `Fault` counts only as a direct child of `Body`. A `<Fault>`
  inside legitimate response content, such as a queue item titled "Fault", must not turn a
  successful call into an error (`test_extract_response_ignores_non_toplevel_fault`).
- **Truncated bodies are rejected.** `quick-xml` reports `Eof`, not an error, for a document
  whose tags are still open, so the scan requires an empty element stack at EOF and reports
  `<{tag}> was never closed` (`test_extract_response_rejects_truncated_envelope`).
- **Both fault spellings.** The UPnP spec spells the detail element `UPnPError`; the legacy
  `UpnPError` is accepted on read. Each spelling collects into its own buffer, so the spec
  spelling wins if both appear. Fault text is trimmed, a missing or non-numeric
  `<errorCode>` falls back to 500, and a blank `<errorDescription>` becomes `None`.

`From<SoapError>` drops the fault description at the `ApiError` boundary, since widening
`SoapFault(u16)` would break the public type. Callers see the description only in the
`debug` log line (§11.1).

**GENA responses** must be 2xx, or the call fails with `Status`. `subscribe` reads the `SID`
header (missing is a `Parse` error) and both `subscribe` and `renew` read the granted
`TIMEOUT: Second-N` through `granted_timeout`. A missing, `infinite` or malformed header
falls back to the requested timeout instead of failing, because a non-compliant header is
not a reason to abandon a working subscription.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Private module in `sonos-api` | Separate published crate | It had one consumer. A separate crate cost a release, a semver surface and its own `ureq` major |
| `call` returns `String` | Return a parsed tree | Response shape belongs to the operation; the transport only answers "did the device refuse?" |
| Global singleton | Per-client agents | Shares one pool across every client and thread |
| Fixed timeouts | Caller-configurable | No caller has needed different values |
| Memo unreachable hosts for 30 s | Retry every request | Each retry cost a full connect timeout. A speaker that wakes inside the window is skipped until it answers a request that skips the check, something marks it reachable, or the 30 s end |
| Keep `alive_at` beside `failed_at` | Clear the host on a response | A connect that began before the host was proven alive can fail after it, and clearing could not tell that failure from a new one |
| `always_attempting()` per handle | A flag per call, or bypass in the GENA path | A handle carries it into the `ManagedSubscription`s it creates, and only callers that pace their own retries ask for it |
| Fall back to the requested timeout | Fail on a bad `TIMEOUT` header | Tolerates non-compliant firmware |

### 4.7 Feature: Browsing ContentDirectory containers

#### What

`content_directory::browse_children(client, ip, object_id)` reads every object in one
container: the queue (`Q:0`), Sonos favorites (`FV:2`) or Sonos playlists (`SQ:`). It sends
`Browse` with `BrowseDirectChildren`, `Filter` `*` and no sort, 100 objects
(`PAGE_SIZE`) at a time, until it has `TotalMatches` or a page comes back empty. If the
container's `UpdateID` moves between pages, it starts over, up to three attempts in all. It
returns `BrowsedChildren { objects: Vec<DidlObject>, update_id }`.

`DidlObject::parse_list(xml)` (`src/services/content_directory/didl.rs`) reads the
DIDL-Lite in `Browse`'s `Result`. Each `<item>` or `<container>` becomes a `DidlObject`
with its id and parent, `is_container`, `title`, `creator`, `album_artist`
(`r:albumArtist`), `album`, the first
`album_art_uri`, `class`, the first `<res>` (`uri`, `protocol_info`, `duration`), and the
Sonos extensions `description` (`r:description`), `item_type` (`r:type`) and
`resource_metadata` (`r:resMD`, unescaped). Empty elements read as `None`.

#### Why

No list in ContentDirectory is evented: a NOTIFY says only that a version moved
(`FavoritesUpdateID`, `SavedQueuesUpdateID`, `ContainerUpdateIDs`). Every list therefore
comes from `Browse`, and every container answers in the same DIDL-Lite shape, so one pager
and one parser serve them all. A consumer maps `DidlObject` to its own type
(sonos-state's `Favorites::from_didl`, `Playlists::from_didl` and `Queue::from_didl`).

#### How

Both readers use quick-xml's serde with a `$value` list of enum variants, at the document
level (item, container, anything else skipped) and inside each object (one variant per
element read). That keeps document order, tolerates repeated elements such as several
`albumArtURI`s, and matches `dc:`, `upnp:` and `r:` elements by local name. The paging loop
is a pure function of a `page(starting_index)` closure, so its tests need no network.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Paging helper in sonos-api | Each consumer pages `Browse` itself | Three containers need the same loop |
| `DidlObject` keeps raw strings | Typed per-container items | The meaning of `r:type`, `class` or `res` differs between containers; the consumer interprets them |
| Restart on a moved `UpdateID` | Return a mix of two versions | A list read across an edit could repeat or miss an entry |

---

## 5. Data Model

### 5.1 Core Data Structures

#### `ServiceInfo`

```rust
pub struct ServiceInfo {
    /// Control endpoint path (e.g., "MediaRenderer/AVTransport/Control")
    pub endpoint: &'static str,
    /// UPnP service URI for SOAP headers
    pub service_uri: &'static str,
    /// Event endpoint path for subscriptions
    pub event_endpoint: &'static str,
}
```

**Lifecycle**: Static, created by `Service::info()`, no cleanup needed.

#### `AVTransportEvent`

```rust
pub struct AVTransportEvent {
    property: AVTransportProperty,
}

// Provides accessors for:
// - transport_state(), transport_status()
// - current_track_uri(), track_duration(), rel_time() (no NOTIFY carries RelTime; only `poll`
//   fills it)
// - play_mode(), crossfade_mode(), track_metadata(), next_track_uri(), queue_length()
// - sleep_timer_generation(): 0 when no timer is set, else a counter moved on set/change
// - current_transport_actions(): the raw comma list ("Set, Stop, Pause, Play, Next"),
//   sent only when it changes
// - current_valid_play_modes(): the raw comma list ("SHUFFLE,REPEAT,REPEATONE,CROSSFADE",
//   "" for none). Event-only: no action returns it, so `poll` leaves it None
// - av_transport_uri(), av_transport_uri_metadata(): the transport URI ("x-rincon-queue:...",
//   "" when nothing is loaded) and its DIDL-Lite, sent together only when the source changes;
//   `poll` reads them from GetMediaInfo (CurrentURI, CurrentURIMetaData)
// - next_track_uri(), next_track_metadata(): the next track's URI and DIDL-Lite ("" when
//   there is none), in every NOTIFY. Event-only: GetMediaInfo's NextURI is
//   NextAVTransportURI, so `poll` leaves them None
// - rel_count(), queue_length(): the current track's number (CurrentTrack, 0 for none) and the
//   track count (NumberOfTracks), in every NOTIFY. `poll` reads them from GetPositionInfo's
//   Track (not RelCount, which is 2147483647) and GetMediaInfo's NrTracks
// - `poll` reads GetPositionInfo the way a NOTIFY reports the same state
//   (`GetPositionInfoResponse::current_track_uri()`/`current_track_number()`): while Spotify
//   Connect plays, TrackURI names the x-sonos-vli: source and Track is 0, where the NOTIFY
//   names the track (the metadata's <res>) and says track 1. `state::from_responses` is that
//   mapping on its own, public so sonos-state can test that both paths decode alike.
//   TransportPlaySpeed, AbsoluteTimePosition and AbsCount are not modelled: NOTIFYs send
//   NOT_IMPLEMENTED or nothing, and the actions answer 1, NOT_IMPLEMENTED and 2147483647
// - alarm_running(), snooze_running(): r:AlarmRunning and r:SnoozeRunning as bools, in every
//   NOTIFY. Event-only: no action returns them, so `poll` leaves them None
```

**Memory considerations**: Events contain String fields for flexibility. For high-frequency event processing, consider reusing allocations.

#### `RenderingControlEvent`

```rust
pub struct RenderingControlEvent {
    property: RenderingControlProperty,
}

// Provides accessors for:
// - master_volume(), lf_volume(), rf_volume()
// - master_mute(), lf_mute(), rf_mute()
// - bass(), treble(), loudness(), output_fixed()
// - sonar_enabled(), sonar_calibration_available() (Trueplay)
// - other_channels()
```

**Per-channel state variables**: In UPnP RenderingControl every state variable in the
`LastChange` document is scoped to a channel (`Master`, `LF`, `RF`, ...). A device may
emit the same variable several times in one event — stereo pairs and home theater setups
routinely report `Loudness` and `Bass` per channel. Every such variable is therefore
modelled as a `Vec` of channel/value pairs rather than as a single value.

**Why this matters**: a single-value model makes serde reject the event with
`duplicate field`, and because `from_xml()` returns `Err` the *entire* event is discarded
by `sonos-events`' event processor. Any unrelated volume or mute change riding in the
same event is lost with it, so volume and mute silently stop updating on any device that
reports per-channel EQ. Collections keep the event parseable so unaffected fields survive.

**Master selection semantics**: accessors return the value for the `Master` channel via
exact match, mirroring `get_volume_for_channel()`. When no `Master` entry is present the
accessor returns `None` rather than falling back to whichever channel came first —
reporting an `LF` value as though it were the master value would misrepresent the
device's state. An element with **no** `channel` attribute (the scalar form
`<Bass val="2"/>`, which some devices emit) is treated as the master value for
backwards compatibility.

**Stability**: the accessors keep their `Option<String>` signatures, and
`RenderingControlInstance` is private, so this modelling is not a public API change.

### 5.2 Serialization

| Format | Use Case | Library | Notes |
|--------|----------|---------|-------|
| XML | SOAP request/response | `quick-xml` + `serde` | `parse_response(&str)` reads the raw body; matching is on element *local* names, so no namespace preprocessing |
| XML | UPnP event parsing | `quick-xml` + `serde` | Handles escaped nested XML via custom deserializers (`deserialize_nested`) |
| XML | Outbound payload escaping | `quick_xml::escape::escape` | `operation::xml_escape` delegates; see §10.3 |
| DIDL-Lite | Track metadata | `quick-xml` + `serde` | `track_metadata()` returns the raw string; `DidlObject::parse_list` reads it, as `sonos-state`'s `parse_track_metadata` does |

---

## 6. Integration Points

### 6.1 Dependencies (Upstream)

| Crate | Purpose | Why This Dependency |
|-------|---------|---------------------|
| `ureq` (3.x, workspace dependency) | Blocking HTTP for the `soap` module | No async runtime, and the agent pools connections. Built with `default-features = false`: speakers are plain HTTP, so no TLS stack. The same version `sonos-discovery` uses, so the workspace has one HTTP client |
| `sonos-discovery` | Device information types | Used for `Device` type in examples, not required for core functionality |
| `serde` | Serialization framework | Industry standard, enables derive macros for request/response types |
| `quick-xml` | XML parsing **and** escaping | Lightweight, serde-compatible, handles UPnP XML well. The single XML dependency: it deserializes responses and events, and `escape::escape` backs `operation::xml_escape` |
| `thiserror` | Error derive macro | Clean error type definitions with `#[error]` attributes |
| `paste` | Identifier manipulation | Required for macro-generated identifier concatenation |
| `tracing` | Diagnostics | Optional poll reads that fail, subscription drop failures, raw NOTIFY bodies (§11) |

### 6.2 Dependents (Downstream)

| Crate | How It Uses Us | API Stability Notes |
|-------|---------------|---------------------|
| `sonos-state` | Executes operations, reads state types | Uses public operation types and per-service state |
| `sonos-events` | Subscriptions, event parsing, polling fallback | `SonosClient::subscribe` and `ManagedSubscription` (renew, unsubscribe, renewal timing), `EventProcessor` and each event type's `into_state()`, each service's `state::poll`, the state types inside its `EventData`, `Service`, `SpeakerId` |

### 6.3 External Systems

```
┌─────────────────┐                    ┌─────────────────┐
│   sonos-api     │◀───── SOAP/HTTP ──▶│  Sonos Device   │
│                 │      Port 1400     │  (UPnP Server)  │
└─────────────────┘                    └─────────────────┘
```

**Protocol**: SOAP over HTTP

**Endpoints**:
- Control: `http://{device_ip}:1400/{service}/Control`
- Event: `http://{device_ip}:1400/{service}/Event`

**Authentication**: None (Sonos uses local network trust model)

**Error handling**: SOAP faults return HTTP 500 with fault code in body

---

## 7. Error Handling

### 7.1 Error Types

```rust
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ApiError {
    #[error("Network error: {0}")]
    NetworkError(String),

    #[error("Parse error: {0}")]
    ParseError(String),

    #[error("SOAP fault: error code {0}")]
    SoapFault(u16),

    #[error("Invalid parameter: {0}")]
    InvalidParameter(String),

    #[error("Subscription error: {0}")]
    SubscriptionError(String),

    /// GENA SUBSCRIBE, renewal or UNSUBSCRIBE answered with a non-2xx status
    #[error("HTTP status {0}")]
    HttpStatus(u16),
}
```

`HttpStatus` is returned only by the subscription calls. Before 0.14.0 the same failure was a
`NetworkError` with the status in its text; `412 Precondition Failed` on a renewal (the speaker
forgot the SID) is the case callers act on.

```rust
#[derive(Debug, thiserror::Error)]
pub enum ValidationError {
    #[error("Parameter '{parameter}' value '{value}' is out of range ({min}..={max})")]
    RangeError { parameter: String, value: String, min: String, max: String },

    #[error("Parameter '{parameter}' value '{value}' is invalid: {reason}")]
    InvalidValue { parameter: String, value: String, reason: String },

    #[error("Parameter '{parameter}' failed validation: {message}")]
    Custom { parameter: String, message: String },
}
```

### 7.2 Error Philosophy

| Principle | Implementation | Rationale |
|-----------|---------------|-----------|
| Domain-specific errors | `ApiError` variants for network, parse, SOAP fault, GENA status, validation | Enables appropriate handling at each layer |
| Actionable messages | Include parameter names, values, valid ranges | Users can fix issues without debugging |
| No panic | All fallible operations return `Result` | Library should not crash host application |
| Error conversion | `From<SoapError>`, `From<ValidationError>` | Seamless error propagation with `?` |

### 7.3 Error Recovery

| Error | Recoverable | Recovery Strategy |
|-------|-------------|-------------------|
| `NetworkError` | Yes | Retry with exponential backoff |
| `ParseError` | No | Bug in parsing logic or unexpected device response |
| `SoapFault` | Sometimes | Device-specific; retry after fixing request or device state |
| `InvalidParameter` | Yes | Fix parameter value and retry |
| `SubscriptionError` | Yes | Create new subscription |
| `HttpStatus(412)` | Yes | The speaker forgot the SID; subscribe again, as `sonos-events` does |
| `HttpStatus` (other) | Sometimes | Retry, or treat the subscription as failed |

---

## 8. Testing Strategy

### 8.1 Testing Philosophy

```
                    ┌───────────────────┐
                    │  Integration/E2E  │  Real devices (manual)
                    └─────────┬─────────┘
              ┌───────────────┴───────────────┐
              │       Component Tests         │  Module interactions
              └───────────────┬───────────────┘
    ┌─────────────────────────┴─────────────────────────┐
    │                   Unit Tests                       │  ~85% coverage
    └────────────────────────────────────────────────────┘
```

### 8.2 Unit Tests

**Location**: inline `#[cfg(test)]` modules in each source file — 206 tests in total
(`cargo test -p sonos-api --lib -- --list`), and no `tests/` directory. Heaviest:
`src/services/rendering_control/operations.rs` (39),
`src/services/av_transport/operations.rs` (31), `src/soap/mod.rs` (23),
`src/services/group_rendering_control/operations.rs` (21),
`src/services/group_management/operations.rs` (16), `src/operation/mod.rs` (13).

**What to test**:
- [x] Payload construction for each operation
- [x] Response parsing with valid XML
- [x] Validation logic (valid and invalid inputs)
- [x] Error type conversions
- [x] Service info retrieval
- [x] Event XML parsing
- [x] Subscription renewal timing (`src/subscription.rs`): `renewal_is_due_at_half_the_grant`
  and `renewal_delay_edge_cases` drive the pure `renewal_delay` (grants of 1800 s, 60 s, 1 s and
  0; nothing remaining; more remaining than granted); `needs_renewal_flips_at_half_the_grant`
  builds a `ManagedSubscription` in-crate, without a network call, and checks it either side of
  half a 60 s grant. Each fails with its mechanism reverted (the 300 s margin back, or the cap on
  `remaining` removed)
- [x] Transport (`src/soap/mod.rs`): envelope scanning and fault mapping on inline XML
  (`test_extract_response_*`, `test_soap_fault_*`, `test_status_*`), and the `ureq` wiring
  against a one-shot local TCP server (`serve`): GENA methods and headers, SID and TIMEOUT
  parsing (`test_gena_requests_over_http`), a typed 412 (`test_gena_error_status_is_typed`),
  and a fault read from an HTTP 500 (`test_call_reads_fault_body_from_error_status`)

**Example** (`src/services/av_transport/operations.rs`). `request()` and `action()` on
`ComposableOperation` are `#[cfg(test)]` accessors for exactly this:
```rust
#[test]
fn test_play_operation_builder() {
    let op = play_operation("1".to_string()).build().unwrap();
    assert_eq!(op.request().speed, "1");
    assert_eq!(op.action(), "Play");
}

#[test]
fn test_play_validation() {
    let request = PlayOperationRequest {
        instance_id: 0,
        speed: "".to_string(),
    };
    assert!(request.validate_basic().is_err());

    let request = PlayOperationRequest {
        instance_id: 0,
        speed: "1".to_string(),
    };
    assert!(request.validate_basic().is_ok());
}
```

### 8.3 Component Tests

**Location**: `src/events/processor.rs` tests module

**What to test**:
- [x] Event processor handles all service types
- [x] XML parsing with real UPnP event structures
- [x] Enriched event creation with all fields

### 8.4 Integration Tests

**Location**: `examples/cli_example.rs`

**Prerequisites**:
- Sonos device on network
- Network discovery allowed

**What to test**:
- Device discovery integration
- Operation execution against real devices
- Subscription creation and renewal

### 8.5 Test Fixtures & Mocks

| Dependency | Mock Strategy | Location |
|------------|--------------|----------|
| SOAP responses | Inline XML strings | Test modules |
| UPnP events | XML samples from real devices | `src/events/processor.rs` tests |

### 8.6 Property-Based Testing

**Available via**: `proptest` in dev-dependencies. It is used in exactly one service today —
`group_management` — across three `proptest!` blocks, each configured with
`ProptestConfig::with_cases(100)`:

| Property | Location |
|----------|----------|
| `prop_event_group_coordinator_is_local_parsing` | `src/services/group_management/events.rs:406` |
| `prop_add_member_bool_parsing` | `src/services/group_management/operations.rs:366` |
| `prop_remove_member_validation_passes` | `src/services/group_management/operations.rs:413` |

```rust
// src/services/group_management/operations.rs:413
proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    #[test]
    fn prop_remove_member_validation_passes(member_id in member_id_strategy()) {
        let request = RemoveMemberOperationRequest { instance_id: 0, member_id };
        prop_assert!(request.validate_basic().is_ok());
    }
}
```

---

## 9. Performance

### 9.1 Performance Goals

| Metric | Target | Rationale |
|--------|--------|-----------|
| Operation latency | <100ms (network-bound) | SOAP operations typically complete in 20-50ms |
| Memory per client | Shared (~0 additional) | Singleton pattern for SOAP client |
| XML parsing | <1ms | Small payloads, serde zero-copy where possible |

### 9.2 Critical Paths

1. **`SonosClient::execute_enhanced()`** (`src/client.rs:70`)
   - **Complexity**: O(n) where n = response size
   - **Bottleneck**: network I/O dominates
   - **Optimization**: connection reuse via the `SoapClient` singleton (§4.6)

2. **`operation::response_text()`** (`src/operation/mod.rs:252`)
   - **Complexity**: O(n) where n = XML length
   - **Bottleneck**: Nothing measurable; UPnP response bodies are small
   - **Design**: a single streaming pass with `quick_xml::Reader`, matching on the
     argument's local name at any depth. No intermediate DOM and no whole-document copy.
     This path is *not* where the time goes, so it is optimized for correctness: nested
     markup is depth-tracked so its end tag cannot terminate the search early, and only
     direct text children are collected.

### 9.3 Resource Management

| Resource | Acquisition | Release | Pooling |
|----------|-------------|---------|---------|
| HTTP connections | On each request (speakers answer `Connection: close`) | After the response, or `ureq`'s idle timeout for a keep-alive device | One pool in the `SoapClient` singleton, unused by Sonos speakers |
| Subscriptions | On `subscribe()` | On `drop()` or `unsubscribe()` | No - per-service lifecycle |
| XML buffers | Per operation | After parsing | No - short-lived |

---

## 10. Security Considerations

### 10.1 Threat Model

| Threat | Likelihood | Impact | Mitigation |
|--------|------------|--------|------------|
| Malicious device responses | Low | Medium | XML parsing with limits, no code execution |
| Subscription hijacking | Low | Low | SIDs are UUIDs, local network only |
| Callback URL injection | Medium | Medium | Validate callback URL format before use |

### 10.2 Sensitive Data

| Data Type | Sensitivity | Protection |
|-----------|-------------|------------|
| Device IPs | Low | Not logged at info level |
| Subscription IDs | Low | Ephemeral, UUIDs |
| Callback URLs | Medium | Should be validated by consumers |

### 10.3 Input Validation

| Input Source | Validation | Location |
|--------------|------------|----------|
| User parameters | `Validate` trait | `src/operation/mod.rs:128-142` |
| Channel arguments | `validate_channel`: `Master`, `LF` or `RF` only | `src/operation/mod.rs:396` |
| User parameters | `xml_escape` before SOAP interpolation | `src/operation/mod.rs:351` |
| Device responses | XML parsing with serde | Service event modules |
| Subscription IDs | String format check | `src/subscription.rs` |

#### SOAP payload escaping

Every string interpolated into a SOAP payload must pass through
`operation::xml_escape`. Unescaped values are both a correctness and an injection
problem:

- Streaming URIs routinely contain `&` (`x-sonosapi-stream:s2846?sid=254&flags=32`),
  which produces malformed XML that the device rejects.
- `*MetaData` arguments carry DIDL-Lite, which always contains `<`, `>`, and `&`.
- A crafted value can close its element early and inject sibling arguments.

`operation::xml_escape` is a thin wrapper over `quick_xml::escape::escape`, which escapes
all five XML predefined entities — `<`, `>`, `&`, `'` and `"`. Delegating rather than
hand-rolling the character loop means the escaping cannot drift out of step with the parser
that has to read the result back, and it is one less place to get the `&`-first ordering
right. The `test_xml_escape` unit test asserts all five characters, which is what keeps the
guarantee if quick-xml is ever upgraded.

Both `define_operation_with_response!` arms and the `request_xml_mapping:` path escape
automatically. **Only hand-written `UPnPOperation` impls can omit escaping**, so those
require review when added. Current hand-written impls and their status:

| Impl | String arguments | Escaped |
|------|-----------------|---------|
| `AddURIToQueueOperation` | `enqueued_uri`, `enqueued_uri_meta_data` | Yes |
| `AddMemberOperation` (GroupManagement) | `member_id` | Yes |
| `GetMuteOperation` (RenderingControl) | `channel` | No — constrained to `Master`/`LF`/`RF` by `validate_channel` |
| `GetLoudnessOperation` (RenderingControl) | `channel` | No — same constraint |
| `GetGroupMuteOperation` | none | N/A |
| `CreateAlarmOperation`, `UpdateAlarmOperation` (AlarmClock) | every `AlarmSettings` string | Yes (`AlarmSettings::arguments`) |

---

## 11. Observability

### 11.1 Logging

Logs through `tracing`, never above `debug`; every failure is also returned to the caller.

| Level | What's Logged | Where |
|-------|--------------|-------|
| `debug` | An optional `poll()` read that failed and was left unset | `src/services/mod.rs` (`poll_optional`) |
| `debug` | A best-effort unsubscribe that failed in `ManagedSubscription::drop` | `src/subscription.rs` |
| `trace` | Each raw NOTIFY body handed to an event type's `from_xml` | `src/services/*/events.rs` |

The `soap` module (§4.6) logs at `debug` each failed SOAP call (with URL and action) and each
failed or completed GENA subscribe, renew and unsubscribe, and each host it records as
unreachable, and at `trace` every SOAP request and
response body, including rejected and error-status bodies. `RUST_LOG=sonos_api::soap=trace`
selects it.

### 11.2 Tracing

There are no spans. The natural structure, if `execute_enhanced` is instrumented, would be:

```
[execute_operation]
  └── [build_payload]
  └── [soap_call]
  └── [parse_response]
```

---

## 12. Configuration

### 12.1 Configuration Options

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| Validation level | `ValidationLevel` | `Basic` | Controls request validation depth. Only `None` and `Basic` exist |
| Subscription timeout | `u32` (seconds) | 1800 | UPnP subscription duration. `subscribe()` hard-codes it; `subscribe_with_timeout()` takes it |

Cargo feature `test-support` (off by default) adds `SonosClient::mark_unreachable` and
`is_skipping`. sonos-sdk's `test-support` turns it on.

### 12.2 Environment Variables

*This crate does not read environment variables directly. Configuration is via code.*

---

## 13. Migration & Compatibility

### 13.1 API Stability

| API | Stability | Notes |
|-----|-----------|-------|
| `SonosClient::execute_enhanced` | Stable | The execution path every call site uses |
| `UPnPOperation` | Stable | The operation trait |
| `ApiError` | Stable | `#[non_exhaustive]` since 0.14.0 (which added `HttpStatus`), so adding a variant is no longer breaking; matches need a wildcard arm |
| Service modules | Stable | Adding operations is non-breaking |
| `Service` | Evolving | `#[non_exhaustive]` since 0.15, so adding a service is not breaking; a downstream `match` needs a wildcard arm. `ServiceScope` stays exhaustive: every planned service fits its three variants |
| Event types | Evolving | Fields may be added (non-breaking) |
| Service state structs (`AVTransportState`, `RenderingControlState`, `HomeTheaterState`, `GroupRenderingControlState`, `GroupManagementState`, `ZoneGroupTopologyState`, `DevicePropertiesState`, `AlarmClockState`, `HTControlState`, `ContentDirectoryState`, `AudioInState`, `QueueState`) | Evolving | `#[non_exhaustive]` since 0.15, so a field for a newly modelled event variable is not breaking. Each derives `Default`; outside the crate, build one with `State::default()` and assign fields |
| `DidlObject`, `BrowsedChildren` | Evolving | `#[non_exhaustive]`, so a newly read DIDL-Lite element is a new field, not a break. Build a `DidlObject` with `DidlObject::new(id, parent_id)` and assign fields |
| Topology info structs (`ZoneGroupInfo`, `ZoneGroupMemberInfo`, `SatelliteInfo`, `NetworkInfo`) | Evolving | `#[non_exhaustive]` since 0.15. Build with `ZoneGroupInfo::new(coordinator, id, members)`, `ZoneGroupMemberInfo::new(uuid, location, zone_name)`, `SatelliteInfo::new(uuid, location, zone_name)`, `ZoneGroupTopologyState::new(zone_groups)` or `NetworkInfo::default()`, then assign the remaining fields |

### 13.2 Breaking Changes

**Policy**: Semantic versioning. Breaking changes require major version bump.

**Current deprecations**: none.

**0.15**: `RenderingControlState::balance` and `RenderingControlEvent::balance()` are gone.
They read a `<Balance>` element that no Sonos device sends. Balance is the `LF`/`RF` channel
volumes, `lf_volume` and `rf_volume`, which `poll()` now fills as well.

### 13.3 Version

Published as `sonos-api`, versioned from the workspace (`version.workspace = true`), so it
moves in lockstep with `sonos-sdk`. A per-crate `CHANGELOG.md` sits beside this manifest.

---

## 14. Known Limitations

### 14.1 Current Limitations

| Limitation | Impact | Workaround | Planned Fix |
|------------|--------|------------|-------------|
| Blocking I/O only | Cannot be used from an async runtime directly | `spawn_blocking()` wrapper, as `sonos-events` does | Consider an async variant |
| No retry logic | Network failures require manual retry | Implement retry in the consumer | May add a retry policy |
| Limited operation set | Not every UPnP operation is implemented; DeviceProperties has only `GetZoneAttributes` and the status-light and button-lock getters and setters, AlarmClock only `ListAlarms`, `CreateAlarm`, `UpdateAlarm` and `DestroyAlarm`, HTControl only the IR repeater and LED feedback getters and setters, ContentDirectory only `Browse` and `GetSystemUpdateID`, AudioIn only `GetLineInLevel` and `SetLineInLevel` | Add operations via the macros | Expand as needed |
| No per-operation timeout | Every call uses the `soap` module's fixed 1.5 s connect / 10 s response / 10 s body timeouts | None | Thread a timeout into the transport if a caller needs one |
| `ValidationLevel::None` does not skip validation | `build()` skips the check, but `build_payload()` validates at `Basic` anyway, so an invalid request still fails at execute time | None needed: the request would be rejected | Remove the level, or let `build_payload` honour it |

### 14.2 Technical Debt

| Debt Item | Location | Severity | Remediation Plan |
|-----------|----------|----------|------------------|
| `EventProcessor` is a unit struct whose one method returns `Box<dyn Any>` for the caller to downcast | `src/events/processor.rs` | Low | Return an enum over the ten event types, or make it a free function |
| `ComposableOperation` is not re-exported from `lib.rs` despite appearing in `execute_enhanced`'s signature | `src/lib.rs:181-183` | Low | Add it to the re-export list |
| `group_management` puts `SERVICE` and the subscribe helpers in `mod.rs`, unlike the other six services | `src/services/group_management/mod.rs:41-60` | Low | Move them to `operations.rs` for consistency |

---

## 15. Future Considerations

### 15.1 Planned Enhancements

| Enhancement | Priority | Rationale | Dependencies |
|-------------|----------|-----------|--------------|
| Async operation support | P1 | Better integration with async runtimes | `async-trait`, an async `soap` transport |
| Retry policies | P2 | Automatic retry with backoff | None |
| Additional services | P2 | Queue, MusicServices | Service documentation |
| OpenAPI/JSON RPC | P2 | Alternative to SOAP for newer Sonos APIs | API research |

### 15.2 Open Questions

- [ ] **Should validation be async?**: Current validation is synchronous. Some validations might benefit from async (e.g., checking device state).
- [ ] **Should we support custom HTTP clients?**: Current design assumes the private `soap` module's `ureq` agent. Some users might want to use their own HTTP client.

---

## Appendix

### A. Glossary

| Term | Definition |
|------|------------|
| UPnP | Universal Plug and Play - protocol used by Sonos for device discovery and control |
| SOAP | Simple Object Access Protocol - XML-based messaging for UPnP actions |
| SID | Subscription ID - unique identifier for UPnP event subscriptions |
| DIDL-Lite | Digital Item Declaration Language (Lite) - XML format for media metadata |
| AVTransport | UPnP service for playback control (play, pause, seek, etc.) |
| RenderingControl | UPnP service for audio settings (volume, mute, EQ) |
| ZoneGroupTopology | Sonos-specific service for speaker grouping |
| DeviceProperties | Sonos-specific service for one speaker's own settings (room name, bonding, status light) |
| AlarmClock | Sonos-specific service for the household's alarms and clock settings |
| HTControl | Sonos-specific service for a home-theater speaker's optical input and IR remote; only soundbars and the Amp serve it |
| ContentDirectory | UPnP media-server service; on Sonos it serves the queue (`Q:0`), Sonos favorites (`FV:2`) and Sonos playlists (`SQ:`) as containers read with `Browse` |
| AudioIn | Sonos-specific service for a speaker's analog line-in; only speakers with a line-in jack serve it |
| Queue | Sonos-specific service whose events carry each queue's version (`UpdateID`); the group coordinator's `Q:0` is the queue the group plays |

### B. References

- [UPnP Device Architecture 1.1](http://upnp.org/specs/arch/UPnP-arch-DeviceArchitecture-v1.1.pdf)
- [UPnP AVTransport:2 Service](http://upnp.org/specs/av/UPnP-av-AVTransport-v2-Service.pdf)
- [UPnP RenderingControl:2 Service](http://upnp.org/specs/av/UPnP-av-RenderingControl-v2-Service.pdf)
- [Sonos UPnP Documentation](https://developer.sonos.com/) (requires account)
