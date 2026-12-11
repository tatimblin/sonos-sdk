# sonos-discovery Specification

---

## 1. Purpose & Motivation

### 1.1 Problem Statement

Sonos devices on a local network are not directly addressable without first discovering their IP addresses and capabilities. Before any speaker control operations can be performed, applications must:

1. Detect which Sonos devices exist on the network
2. Obtain their IP addresses for subsequent communication
3. Identify device metadata (room name, model, unique ID) for user presentation
4. Filter out non-Sonos UPnP devices that respond to discovery requests

Without this crate, every application would need to implement SSDP multicast communication, handle UDP socket timeouts, parse UPnP XML descriptions, and manage the complex filtering logic to identify genuine Sonos devices among potentially hundreds of UPnP-enabled devices on a network.

### 1.2 Design Goals

| Priority | Goal | Rationale |
|----------|------|-----------|
| P0 | Reliable device discovery | Core functionality - must find all Sonos devices on the local network |
| P0 | Zero-configuration operation | Users should not need to know IP addresses or configure network settings |
| P1 | Resource efficiency | UDP sockets live only as long as their probe thread; nothing is held after the search |
| P1 | Accurate device filtering | Must distinguish Sonos devices from other UPnP devices (routers, smart TVs, etc.) |
| P2 | Flexible consumption patterns | Support both collect-all and streaming iterator patterns for different use cases |
| P2 | Configurable timeouts | Allow tuning discovery duration based on network conditions |

### 1.3 Non-Goals

- **Continuous monitoring**: This crate performs one-shot discovery. Persistent device tracking is handled by `sonos-state`.
- **Device communication**: Discovery only identifies devices. Control operations are handled by `sonos-api`.
- **Async runtime integration**: Uses blocking I/O intentionally for simplicity and to avoid forcing async on consumers.
- **IPv6 support**: Sonos devices currently use IPv4 for SSDP discovery.
- **Device caching**: No persistence of discovered devices between calls. Each discovery is fresh.

### 1.4 Success Criteria

- [x] Discovers all Sonos devices on a local network within the timeout period
- [x] Returns zero results (not errors) when no devices are found
- [x] Closes every UDP socket when its probe thread ends, so an iterator holds no socket
- [x] Filters out non-Sonos UPnP devices (routers, smart TVs, media servers)
- [x] Deduplicates devices that respond multiple times to SSDP requests
- [x] Provides accurate device metadata (name, room, model, ID)

---

## 2. Architecture

### 2.1 High-Level Design

```
┌─────────────────────────────────────────────────────────────────────────┐
│                          Public API (lib.rs)                             │
│  get() / get_with_timeout() / get_iter() / get_iter_with_timeout()      │
├─────────────────────────────────────────────────────────────────────────┤
│                       DiscoveryIterator (discovery.rs)                   │
│  - Coordinates discovery flow                                            │
│  - Deduplicates by location URL                                          │
│  - Filters non-Sonos devices                                             │
│  - Converts to public Device type                                        │
├──────────────────────────┬──────────────────────────────────────────────┤
│    SsdpClient (ssdp.rs)  │         DeviceDescription (device.rs)        │
│  - UDP multicast M-SEARCH│  - XML parsing with quick-xml                │
│  - Response iteration    │  - Sonos validation logic                    │
│  - Timeout handling      │  - Device type conversion                    │
├──────────────────────────┴──────────────────────────────────────────────┤
│                        HTTP Client (ureq)                                │
│  - Fetches device description XML                                        │
│  - Blocking, one global timeout per request                              │
│  - HTTP status checked before the body is read                           │
└─────────────────────────────────────────────────────────────────────────┘
          │                               │
          ▼                               ▼
   ┌──────────────┐              ┌──────────────────┐
   │ UDP Socket   │              │ Sonos Device     │
   │ 239.255.255. │              │ HTTP/1400        │
   │     250:1900 │              │ /xml/device_     │
   │  (Multicast) │              │ description.xml  │
   └──────────────┘              └──────────────────┘
```

**Design Rationale**: The architecture separates concerns into three layers:
1. **Public API**: Simple function calls that hide complexity
2. **Iterator logic**: Manages the multi-step discovery workflow
3. **Protocol handlers**: SSDP for discovery, HTTP for metadata retrieval

This separation allows the SSDP and XML parsing logic to be tested independently while providing a clean, ergonomic API to consumers.

### 2.2 Module Structure

```
src/
├── lib.rs              # Public API surface and Device/DeviceEvent types
├── discovery.rs        # DiscoveryIterator implementation
├── ssdp.rs            # SSDP protocol implementation (internal)
├── device.rs          # UPnP XML parsing and Sonos validation (internal)
└── error.rs           # Internal error type
```

| Module | Responsibility | Visibility |
|--------|---------------|------------|
| `lib` | Public API functions, `Device`, `DeviceEvent` types | `pub` |
| `discovery` | `DiscoveryIterator` coordinating the discovery workflow | `pub` (type only) |
| `ssdp` | SSDP client and response parsing | `pub(crate)` |
| `device` | UPnP XML parsing and Sonos device validation | private |
| `error` | `DiscoveryError` enum and `Result` alias | private |

The public surface is `Device`, `DeviceEvent`, `DiscoveryIterator` (a nameable return type
with no public constructor) and the five functions `get`, `get_with_timeout`, `get_iter`,
`get_iter_with_timeout` and `get_from_ips` (§4.5). No error type is public: discovery reports nothing it can fail on
(see §7).

### 2.3 Key Types

#### `Device`

```rust
/// Information about a discovered Sonos device
pub struct Device {
    pub id: String,           // UDN: "uuid:RINCON_7828CA0E1E1801400"
    pub name: String,         // Friendly name from UPnP
    pub room_name: String,    // Sonos room assignment
    pub ip_address: String,   // Device IP for communication
    pub port: u16,            // Always 1400 for Sonos
    pub model_name: String,   // e.g., "Sonos One", "Sonos Play:1"
}
```

**Purpose**: Represents all information needed to identify and connect to a Sonos speaker.

**Invariants**:
- `id` always starts with "uuid:" prefix
- `id` contains "RINCON" (Sonos device identifier)
- `port` is always 1400
- All string fields are non-empty

**Ownership**: Created by `DeviceDescription::to_device()`, owned by caller after discovery.

#### `DeviceEvent`

```rust
pub enum DeviceEvent {
    Found(Device),
}
```

**Purpose**: Event-based API that allows for future extension (e.g., `Lost`, `Updated` events).

**Design Rationale**: Using an enum rather than returning `Device` directly future-proofs the API. New event types can be added without breaking existing code that matches on `Found`.

#### `DiscoveryIterator`

```rust
pub struct DiscoveryIterator {
    ssdp_client: Option<SsdpClient>,    // Consumed on first iteration
    ssdp_buffer: Vec<SsdpResponse>,     // Cached SSDP responses
    buffer_index: usize,                 // Current position in buffer
    seen_locations: HashSet<String>,     // For deduplication
    http_client: ureq::Agent,
}
```

**Purpose**: Implements `Iterator<Item = DeviceEvent>` for streaming device discovery.

**Invariants**:
- `ssdp_client` is `Some` only before first `next()` call
- `seen_locations` prevents duplicate devices

**Ownership**: Created by `get_iter*` functions, owned by caller. It holds no socket: the SSDP
search runs to completion inside the first `next()`, so dropping it needs no `Drop` impl.

---

## 3. Code Flow

### 3.1 Primary Flow: Device Discovery

```
┌──────────────┐     ┌──────────────┐     ┌──────────────┐     ┌──────────────┐
│   get_iter() │────▶│  SSDP Search │────▶│  HTTP Fetch  │────▶│ Parse & Emit │
│    lib.rs    │     │   ssdp.rs    │     │ discovery.rs │     │  device.rs   │
└──────────────┘     └──────────────┘     └──────────────┘     └──────────────┘
       │                    │                    │                    │
       │                    ▼                    ▼                    ▼
       │             ┌────────────┐       ┌────────────┐       ┌────────────┐
       │             │ UDP Socket │       │ HTTP GET   │       │ XML Parse  │
       │             │ Multicast  │       │ /xml/...   │       │ quick-xml  │
       │             └────────────┘       └────────────┘       └────────────┘
       │
       ▼
  DiscoveryIterator::new()
```

**Step-by-step**:

1. **Entry** (`src/lib.rs`): `get_iter()` calls `get_iter_with_timeout()` with a
   3-second default timeout, falling back to `DiscoveryIterator::empty()` if construction
   fails rather than panicking.

2. **Iterator Creation** (`DiscoveryIterator::new`, `pub(crate)`): creates:
   - `SsdpClient` holding the list of usable IPv4 interfaces and the configured timeout
   - a `ureq::Agent` (`http_agent`) configured with `timeout_global(Some(timeout))` —
     one deadline covering connect, send and body read — and `http_status_as_error(false)`, so
     `fetch_device_description` owns the status check and can name the offending
     location instead of surfacing a bare `StatusCode` error that would interleave with
     genuine transport failures
   - Empty `HashSet` for deduplication

3. **SSDP M-SEARCH** (`SsdpClient::search`): on the first `next()` call, via `fill_buffer`:
   - Sends M-SEARCH multicast to `239.255.255.250:1900` from every usable interface, one socket per interface, concurrently
   - Target: `urn:schemas-upnp-org:device:ZonePlayer:1`
   - Collects responses until `timeout` has elapsed since the M-SEARCH went out
     (`collect_responses`): an absolute deadline, so replies from other UPnP devices cannot
     stretch it
   - One `std::thread` per interface, joined before returning, so wall-clock stays ~`timeout`
     regardless of interface count
   - Interfaces that fail to send are skipped; an error is returned only if every interface
     fails *and* no responses arrived

4. **Response Processing** (`Iterator::next`): for each SSDP response:
   - Skip if the location was already seen (deduplication)
   - Skip if not likely Sonos (early filtering by URN/USN/SERVER, `is_likely_sonos`)
   - Fetch the device description via HTTP, **checking the status before touching the body**.
     Without that check a 404 or 500 HTML error page reaches the XML parser and surfaces as a
     confusing parse error rather than the HTTP failure it is
   - Parse XML with `DeviceDescription::from_xml()`
   - Validate with `is_sonos_device()`
   - Extract the host from the location URL with `extract_ip_from_url` (see 5.2a)
   - Yield `DeviceEvent::Found(device)`

   A device that fails any of these steps is *skipped*, not fatal: one unreachable or
   non-conforming responder must not hide the rest of the household.

5. **Termination**: Iterator returns `None` when all buffered responses processed.

### 3.2 Secondary Flow: Early Termination

A consumer that breaks out of the loop simply drops the iterator. The search has already
finished by then (it runs inside the first `next()`), and each probe socket was owned by its
probe thread and closed when that thread returned. What early termination saves is the HTTP
fetches for the remaining buffered responses, one per `next()` not called.

### 3.3 Error Flow

```
┌──────────────┐     ┌──────────────┐     ┌──────────────┐
│Network Error │────▶│DiscoveryError│────▶│ Continue/    │
│(UDP/HTTP)    │     │  Wrapping    │     │ Skip Device  │
└──────────────┘     └──────────────┘     └──────────────┘

┌──────────────┐     ┌──────────────┐     ┌──────────────┐
│ Parse Error  │────▶│DiscoveryError│────▶│ Skip Device  │
│  (XML)       │     │::ParseError  │     │              │
└──────────────┘     └──────────────┘     └──────────────┘
```

**Error handling philosophy**: Discovery is best-effort. Individual device failures should not abort the entire discovery process. Errors are logged internally but silently skipped, allowing the iterator to continue discovering other devices.

---

## 4. Features

### 4.1 Feature: SSDP Discovery

#### What

Discovers UPnP devices on the local network by sending M-SEARCH multicast requests and collecting responses.

#### Why

SSDP (Simple Service Discovery Protocol) is the standard mechanism for UPnP device discovery. Sonos devices advertise themselves as ZonePlayer devices and respond to M-SEARCH requests with their location URLs.

#### How

```rust
// M-SEARCH request format (SsdpClient::search)
let request = format!(
    "M-SEARCH * HTTP/1.1\r\n\
     HOST: 239.255.255.250:1900\r\n\
     MAN: \"ssdp:discover\"\r\n\
     MX: 2\r\n\
     ST: urn:schemas-upnp-org:device:ZonePlayer:1\r\n\
     USER-AGENT: sonos-rs/1.0 UPnP/1.0\r\n\r\n"
);
```

The client enumerates usable IPv4 interfaces via `if-addrs`, opens one ephemeral-port socket per interface (`probe_socket`), sends to the SSDP multicast address from each, and reads responses until timeout. Each socket is bound to its interface's address **and** has `IP_MULTICAST_IF` set to it.

Interfaces are probed **per interface rather than from `0.0.0.0`** because a wildcard bind delegates the multicast egress interface to the OS routing table. On hosts with virtual adapters — Hyper-V/WSL `vEthernet`, Docker bridges, VPN tunnels — the winning route is frequently an interface with no path to the speakers, so the M-SEARCH leaves via the wrong NIC and discovery silently finds nothing on an otherwise healthy network. Single-NIC hosts worked only by chance. See [issue #76](https://github.com/tatimblin/sonos-sdk/issues/76).

Binding to an interface's address is not enough on its own. It sets the datagram's source address, but on Windows and macOS the *outgoing interface* of a multicast datagram still comes from the multicast routing table, typically one default adapter. Without `IP_MULTICAST_IF` every per-interface M-SEARCH could leave through that same adapter, and speakers reachable only through another one never heard it. The oto project showed this with an A/B probe on a multi-NIC Windows host.

Loopback and link-local (`169.254.0.0/16`) addresses are excluded: neither can reach a speaker, and link-local indicates a failed DHCP lease. Virtual adapters *are* probed, since their address alone does not reveal whether speakers sit behind them.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Blocking UDP socket | Async with tokio | Simpler API, no runtime dependency for consumers |
| Buffer all responses first | Stream as received | Prevents partial iteration issues with early termination |
| Fixed MX=2 delay | Configurable MX | 2 seconds is standard; timeout controls overall duration |
| One socket per interface, bound and with `IP_MULTICAST_IF` set | Bind only, to avoid the `socket2` dependency | Binding picks the source address but not the multicast egress interface on Windows and macOS, so the bind-only version still sent every M-SEARCH out one adapter. `std::net::UdpSocket` has no `set_multicast_if_v4` |
| Probe interfaces concurrently | Probe serially | Serial probing multiplies the read timeout by interface count; threads keep wall-clock at ~timeout |
| Absolute response deadline | Idle read timeout set once | Every reply restarted an idle timeout, so chatty non-Sonos UPnP devices made the sweep's length unbounded |
| Skip failing interfaces | Fail discovery on first send error | Virtual adapters routinely reject multicast sends; one bad interface must not mask a working one |

### 4.2 Feature: Multi-Stage Device Filtering

#### What

Three-stage filtering to identify genuine Sonos devices:
1. SSDP response filtering (URN, USN, SERVER header)
2. HTTP fetch success (reachable devices only)
3. XML validation (manufacturer, device type)

#### Why

SSDP discovery can return many non-Sonos devices (routers, smart TVs, NAS devices). Multi-stage filtering minimizes HTTP requests to non-Sonos devices while ensuring accurate identification.

#### How

```rust
// Stage 1: Early filtering (DiscoveryIterator::is_likely_sonos)
fn is_likely_sonos(response: &SsdpResponse) -> bool {
    response.urn.contains("ZonePlayer") ||
    response.usn.contains("RINCON") ||
    response.server.as_ref().map_or(false, |s| s.contains("sonos"))
}

// Stage 2: HTTP fetch success (implicit)
// Failed fetches are silently skipped

// Stage 3: XML validation (DeviceDescription::is_sonos_device)
fn is_sonos_device(&self) -> bool {
    self.manufacturer.to_lowercase().contains("sonos") ||
    self.device_type.contains("ZonePlayer") ||
    self.device_type.contains("MediaRenderer")
}
```

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Three-stage filtering | Single XML validation | Reduces HTTP requests to non-Sonos devices |
| Case-insensitive matching | Exact string matching | Handles variations in device responses |
| Skip on failure | Propagate errors | Discovery should be resilient to individual failures |

### 4.3 Feature: Automatic Deduplication

#### What

Ensures each physical device is reported exactly once, even when devices respond multiple times to SSDP requests.

#### Why

Sonos devices often send multiple SSDP responses (for different services, or due to network conditions). Consumers expect one event per device, not multiple.

#### How

```rust
// Deduplication by location URL (Iterator::next)
if self.seen_locations.contains(&ssdp_response.location) {
    continue;
}
self.seen_locations.insert(ssdp_response.location.clone());
```

Location URL is used as the deduplication key because:
- It's unique per device
- It's available before HTTP fetch (saves network requests)
- It's more reliable than USN which can vary

### 4.4 Feature: No Resources Held Between Calls

#### What

A `DiscoveryIterator` owns no socket. Each M-SEARCH socket is created, used and closed inside
its probe thread during the first `next()`, and the HTTP agent's pooled connections close when
the iterator drops.

#### Why

A consumer that stops early (it found the speaker it wanted) must not leave sockets open.
Scoping the sockets to the probe threads makes that true by construction, so the iterator
needs no `Drop` impl. An earlier no-op `Drop` and a `finished` flag that nothing read were
removed for that reason.

### 4.5 Feature: Lookup by IP

#### What

`get_from_ips(ips)` returns the Sonos speakers at known addresses without sending an M-SEARCH.
`sonos-sdk`'s `SonosSystem::from_ips()` is its only caller.

#### Why

An application may find speakers its own way: its own SSDP, a user-entered address, or a
network where multicast does not reach the speakers at all. It still needs `Device` records
that match what discovery returns, so it can hand them to the SDK.

#### How

Each address becomes the location `http://{ip}:1400/xml/device_description.xml` and goes
through the same steps as an SSDP answer: description fetch, Sonos validation, IP extraction
(`DiscoveryIterator::from_addr`). The addresses are deduplicated, then read by up to 16
worker threads pulling from one queue, so a dead address holds up only its own worker. Each
device is sent on a channel as it is found, so a lookup that panics loses only its own address;
the panic is logged at `warn`. IPv4 only, like SSDP: the signature takes
`Ipv4Addr`, since an IPv6 location's bracketed host would not parse as a `Device` address.

#### Trade-offs

| Decision | Alternative Considered | Why We Chose This |
|----------|----------------------|-------------------|
| Reuse the SSDP answer pipeline | A separate fetch-and-parse path | One definition of what counts as a Sonos speaker |
| Up to 16 workers on one queue | One at a time; all at once; fixed batches of 16 | Measured on a real household: 6.1 s for 8 addresses, 2 of them dead, one at a time. A thread per address would let a long list (a whole subnet) exhaust threads, and fixed batches made one dead address cost the whole batch 3 s |
| Fixed port 1400 | Take `SocketAddr`s | Every Sonos speaker serves on 1400; the internal `from_addrs` takes addresses so tests can use an ephemeral port |

---

## 5. Data Model

### 5.1 Core Data Structures

#### `SsdpResponse`

```rust
pub(crate) struct SsdpResponse {
    pub location: String,      // URL to device description XML
    pub urn: String,           // ST header: device type URN
    pub usn: String,           // USN header: unique service name
    pub server: Option<String>, // SERVER header: device software info
}
```

**Lifecycle**:
1. **Creation**: Parsed from raw UDP response text by `parse_ssdp_response()`
2. **Mutation**: Immutable after creation
3. **Destruction**: Dropped after processing in iterator

**Memory considerations**: ~200 bytes per response. Buffered responses are held until iteration completes.

#### `DeviceDescription`

```rust
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceDescription {
    device_type: String,
    friendly_name: String,
    manufacturer: String,
    model_name: String,
    #[serde(rename = "UDN")]
    udn: String,
    room_name: Option<String>,
}
```

Only the fields `is_sonos_device()` and `to_device()` read are declared. The description
carries many more (serial number, model URL, the embedded `deviceList` and `serviceList`);
serde skips undeclared elements, so they cost nothing to ignore.

**Lifecycle**:
1. **Creation**: Deserialized from XML by `quick_xml::de::from_str()`
2. **Validation**: `is_sonos_device()` checks manufacturer and device type
3. **Conversion**: `to_device()` creates public `Device` type
4. **Destruction**: Temporary, dropped after conversion

**Memory considerations**: Variable size due to strings, typically 500-1000 bytes. Not retained after conversion.

### 5.2 Serialization

| Format | Use Case | Library | Notes |
|--------|----------|---------|-------|
| XML (UPnP) | Device description parsing | `quick-xml` + `serde` | Read-only, Sonos generates |
| HTTP/1.1 text | SSDP response parsing | Manual parsing | Simple header extraction. Kept manual: SSDP is a small fixed set of `KEY: value` lines over UDP, not something an HTTP client parses |
| URL | Host extraction from `LOCATION` | `url` | `extract_ip_from_url`; see 5.2a |

#### 5.2a `extract_ip_from_url`: `host_str()`, and why the brackets matter

```rust
pub(crate) fn extract_ip_from_url(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    parsed.host_str().map(|host| host.to_string())
}
```

SSDP `LOCATION` values look like
`http://192.168.1.100:1400/xml/device_description.xml`. Parsing with `url::Url` rather than
splitting on `"http://"`, `'/'` and `':'` fixes the IPv6 case, where a literal host is
bracketed (`http://[fe80::1]:1400/...`) and splitting on `':'` truncated it to `"[fe80"`.

**`host_str()`, not `host()`, is deliberate.** `host_str()` returns the host *as written* —
so an IPv6 literal keeps its surrounding brackets. `Host::Ipv6` would hand back a bare
`Ipv6Addr`, and downstream code reassembles request URLs as `http://{ip}:1400/...`; a
bracketless `::1` produces `http://::1:1400/...`, which is unparseable. Returning `String`
rather than `IpAddr` is part of the same decision: this value is a URL *component*, and its
job is to be pasted back into a URL.

(Contrast `sonos-state`'s `extract_ip_from_location`, which returns `IpAddr` from `host()`
because there the value is a `HashMap` key, not a URL component. Same crate, opposite
choice, for the right reason each time.)

#### 5.2b A deliberate non-change

Recorded so a future cleanup pass does not "fix" it:

**`port: 1400` stays hardcoded in `to_device()`.** It looks like a magic number worth
extracting, but the port that matters is owned elsewhere: `sonos-api`'s private
`soap::device_url` builds every request URL as `http://{ip}:1400/{path}`. A `Device.port` that
could differ from 1400 would therefore be a *silent inconsistency*: callers would read the
field, believe it, and still have every request go to 1400. Making the port genuinely
configurable means threading it through `device_url` first. Until then, one honest constant beats two values
that can disagree.

---

## 6. Integration Points

### 6.1 Dependencies (Upstream)

| Crate | Purpose | Why This Dependency |
|-------|---------|---------------------|
| `ureq` (blocking) | HTTP client for device descriptions | Replaced `reqwest`, whose blocking client spins up a private tokio runtime and drags in an async stack this crate never uses. Device descriptions are plain HTTP on the LAN — no TLS, no async — so `ureq`'s blocking model is the honest fit, and it is the same workspace `ureq` 3 that `sonos-api`'s SOAP transport uses |
| `quick-xml` | XML deserialization | Fast, serde-compatible, handles UPnP namespaces |
| `url` | `LOCATION` host extraction | Correct for IPv6 literals and userinfo, which hand-splitting on `':'` was not. See 5.2a |
| `serde` | Struct serialization derive | Standard Rust serialization framework |
| `thiserror` | `DiscoveryError` derivation | `Display` for the internal error that is logged when a step fails |
| `if-addrs` | IPv4 interface enumeration | Needed to pick multicast egress interfaces; std has no equivalent. Pulls only `libc` |
| `socket2` | `IP_MULTICAST_IF` on each probe socket | std's `UdpSocket` cannot set the multicast egress interface (§4.1). Already in the graph through `tokio` |
| `tracing` | Diagnostic logging | Surfaces which interfaces were probed and why a send failed; matches the rest of the workspace |

### 6.2 Dependents (Downstream)

| Crate | How It Uses Us | API Stability Notes |
|-------|---------------|---------------------|
| `sonos-sdk` | `get_with_timeout()` in `SonosSystem::new()` and its cache refresh; `get_from_ips()` in `SonosSystem::from_ips()`; `Device` as the input to every constructor | Re-exports only `Device`, and only under the `test-support` feature (`sonos_sdk::sonos_discovery::Device`) |
| `sonos-state` | `Device` as the input to `StateManager::add_devices` | `Device.id` format is stable (UDN) |
| `sonos-api` | Dev-dependency only: examples call `get_with_timeout()` | None |

### 6.3 External Systems

```
┌─────────────────┐         ┌─────────────────┐
│ sonos-discovery │◀───────▶│  Sonos Device   │
│                 │  SSDP   │  (UDP 1900)     │
│                 │  HTTP   │  (TCP 1400)     │
└─────────────────┘         └─────────────────┘
```

**Protocol**:
- SSDP: UDP multicast to 239.255.255.250:1900
- HTTP: GET request to device port 1400

**Authentication**: None required for discovery

**Error handling**: Network timeouts and unreachable devices are silently skipped

**Retry strategy**: No automatic retries. Consumers should call `get()` again if needed.

---

## 7. Error Handling

### 7.1 Error Types

```rust
#[derive(Debug, thiserror::Error)]
pub(crate) enum DiscoveryError {
    /// Socket creation, M-SEARCH send, or the description HTTP request failed
    #[error("Network error: {0}")]
    NetworkError(String),
    /// A device description could not be parsed
    #[error("Parse error: {0}")]
    ParseError(String),
}
```

The type is crate-private. No public function returns it: every failure is either a skipped
device or an empty result, logged through `tracing`. A run that finds nothing is normal
completion, not an error, so there is no `Timeout` variant; a non-Sonos responder is filtered,
not failed, so there is no `InvalidDevice` variant.

### 7.2 Error Philosophy

| Principle | Implementation | Rationale |
|-----------|---------------|-----------|
| Best-effort discovery | Errors skip individual devices | One bad device shouldn't abort discovery |
| Graceful degradation | `get_iter_with_timeout` returns empty iterator on init failure | No panics in public API |
| Actionable messages | Error strings include context | Helps debugging network issues |

### 7.3 Error Recovery

| Error | Recoverable | Recovery Strategy |
|-------|-------------|-------------------|
| `NetworkError` (socket bind) | No | Return empty iterator, log error |
| `NetworkError` (single-interface send) | Yes | Skip that interface, keep results from the others |
| `NetworkError` (all interfaces failed) | No | Return empty iterator, log the per-interface reasons at `warn` |
| `NetworkError` (interface enumeration) | No | Return empty iterator, log error |
| `NetworkError` (HTTP) | Yes | Skip device, continue discovery |
| `ParseError` (SSDP) | Yes | Skip response, continue iteration |
| `ParseError` (XML) | Yes | Skip device, continue discovery |
| `NetworkError` (non-success HTTP status) | Yes | Skip device. Checked before the body is read, so a 404 HTML page can't reach the XML parser and be reported as a parse error |

---

## 8. Testing Strategy

### 8.1 Testing Philosophy

Parsing and filtering are tested offline as unit tests, against description XML captured from
real speakers. The network path is tested against whatever devices the LAN has; with none
(CI) those tests find nothing and pass.

### 8.2 Unit Tests

**Location**: inline `#[cfg(test)]` in `src/ssdp.rs`, `src/device.rs` and `src/lib.rs`.
`src/discovery.rs` and `src/error.rs` carry none; their behaviour is covered by
the live tests in `tests/` (§8.3) and the lookup-by-IP test in `src/lib.rs`.

**What is tested**:
- [x] SSDP response parsing (valid, invalid, case-insensitive headers)
- [x] Header value extraction
- [x] Interface selection (loopback and link-local excluded)
- [x] A probe socket's multicast egress interface is its own interface
- [x] Lookup by IP keeps the speaker and skips a non-Sonos device and an address that hangs up
      (served from local listeners)
- [x] Every captured fixture parses to the expected model, room and UDN, with the top-level
      device winning over the nested `deviceList` sub-devices
- [x] The router fixture is rejected; a non-Sonos manufacturer with a ZonePlayer type is accepted
- [x] IP extraction from URLs, including IPv6 literals
- [x] Missing `roomName` becomes `"Unknown"`

### 8.3 Live-Network Tests

**Location**: `tests/discovery_integration.rs`. Each device the iterator and
`get_with_timeout()` return must be a well-formed Sonos device (RINCON UDN, port 1400,
non-empty fields), and the iterator must report each ID and IP once.

`tests/capture_fixtures.rs` holds one `#[ignore]`d test that prints every device's
description XML for saving as a new fixture. It asserts nothing.

### 8.4 Test Fixtures

`src/fixtures/*.xml`, loaded with `include_str!` by the unit tests in `src/device.rs`. They
live under `src/` rather than the excluded `tests/` so they ship in the package (about 30 KB)
and the unit tests compile from the published crate too.

**Available fixtures**:
- `sonos_one_device.xml` - Sonos One (S18)
- `sonos_play1_device.xml` - Sonos Play:1 (S1)
- `sonos_playbar_device.xml` - Sonos Playbar (S9)
- `sonos_amp_device.xml` - Sonos Amp (S16)
- `sonos_roam_device.xml` - Sonos Roam 2 (S54)
- `minimal_sonos_device.xml` - Minimal valid device
- `non_sonos_router_device.xml` - Non-Sonos UPnP device

---

## 9. Performance

### 9.1 Performance Goals

| Metric | Target | Rationale |
|--------|--------|-----------|
| Discovery latency | < 5 seconds typical | Network dependent, configurable via timeout |
| Memory per device | < 2KB | Minimal metadata storage |
| Socket usage | I UDP + N HTTP connections | I = usable IPv4 interfaces (one short-lived socket and thread each); N = number of potential Sonos devices |

### 9.2 Critical Paths

1. **SSDP Response Collection** (`SsdpClient::search`)
   - **Complexity**: O(n) where n = number of responses
   - **Bottleneck**: Network timeout (blocks entire collection)
   - **Optimization**: Responses buffered to minimize timeout impact

2. **HTTP Fetch Loop** (`Iterator::next`)
   - **Complexity**: O(m) where m = unique locations
   - **Bottleneck**: Sequential HTTP requests
   - **Optimization**: Early filtering reduces HTTP requests to likely Sonos devices

### 9.3 Resource Management

| Resource | Acquisition | Release | Pooling |
|----------|-------------|---------|---------|
| UDP sockets | First `next()` call (one per interface) | End of each probe thread | No - one per interface per discovery |
| HTTP connections | On-demand per request | After response | Yes - `ureq::Agent` internal pool |
| SSDP response buffer | First `next()` call | When iterator dropped | No - transient |
| Probe threads | First `next()` call (one per interface) | Joined before the first `next()` returns | No |

---

## 10. Security Considerations

### 10.1 Threat Model

| Threat | Likelihood | Impact | Mitigation |
|--------|------------|--------|------------|
| Malicious SSDP responses | Low | Low | XML parsing validates structure, filtering validates content |
| Spoofed device descriptions | Low | Medium | Consumers should verify device IDs match expectations |
| DoS via many responses | Low | Low | Timeout limits discovery duration |
| Man-in-the-middle (HTTP) | Medium | Low | Discovery is informational only, no secrets transmitted |

### 10.2 Sensitive Data

| Data Type | Sensitivity | Protection |
|-----------|-------------|------------|
| Device IPs | Low | Local network only |
| Device names/rooms | Low | User-configured, not secrets |
| MAC addresses | Low | In XML but not exposed in public API |

### 10.3 Input Validation

| Input Source | Validation | Location |
|--------------|------------|----------|
| SSDP responses | Required headers present | `src/ssdp.rs` (`parse_ssdp_response`) |
| Device XML | Schema validation via serde | `src/device.rs` (`from_xml`) |
| Location URLs | Parsed with `url::Url`; must have a host | `src/device.rs` (`extract_ip_from_url`) |
| Device description response | HTTP status must be a success, checked **before** the body is read | `src/discovery.rs` (`fetch_device_description`) |

---

## 11. Observability

### 11.1 Logging

The crate emits `tracing` events. There are no spans yet.

| Level | What's Logged | Where |
|-------|--------------|-------|
| `warn` | The search could not start (no usable interface), or every interface failed to send the M-SEARCH. Without these, a total failure is indistinguishable from "no speakers on this network" | `get_iter_with_timeout`, `fill_buffer` |
| `debug` | Which interfaces were probed; a probe that failed on one interface; the response count; each discovered device; each device skipped because its description fetch failed or its location had no host | `src/ssdp.rs`, `src/discovery.rs` |
| `trace` | Responses skipped as unparseable, non-Sonos, or not a Sonos description | `src/ssdp.rs`, `src/discovery.rs` |

---

## 12. Configuration

### 12.1 Configuration Options

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `timeout` | `Duration` | 3 seconds | Maximum time to wait for SSDP responses and HTTP requests |

Configuration is provided via function parameters rather than environment variables or config files.

```rust
// Default timeout
let devices = get();

// Custom timeout
let devices = get_with_timeout(Duration::from_secs(10));
```

---

## 13. Migration & Compatibility

### 13.1 API Stability

| API | Stability | Notes |
|-----|-----------|-------|
| `get()` | Stable | Used by examples |
| `get_with_timeout()` | Stable | What `sonos-sdk` calls |
| `get_iter()` | Stable | Kept public for a planned `sonos-cli` startup screen that lists speakers as they are found |
| `get_iter_with_timeout()` | Stable | As `get_iter()` |
| `DiscoveryIterator` | Stable | Nameable return type only; no public constructor |
| `Device` struct | Stable | Adding a field is breaking: the struct is not `#[non_exhaustive]` and callers build it with a literal |
| `DeviceEvent` enum | Stable | Single variant `Found`; **not** `#[non_exhaustive]`, so adding one is breaking |

0.12 made `device` (and `DeviceDescription`, `Root`, `extract_ip_from_url`), `DiscoveryError`
and the `Result` alias private, and removed `DiscoveryIterator::new`. They had no caller
outside this crate's own tests.

### 13.2 Breaking Changes

**Policy**: Semantic versioning. Breaking changes only in major versions.

**Current deprecations**: none.

### 13.3 Version

Published as `sonos-sdk-discovery` (lib name `sonos_discovery`), versioned from the workspace
(`version.workspace = true`), so it moves in lockstep with `sonos-sdk`. The manifest sets
`exclude = ["tests/"]`, so the integration tests live in-repo but are not shipped in the
published crate.

---

## 14. Known Limitations

### 14.1 Current Limitations

| Limitation | Impact | Workaround | Planned Fix |
|------------|--------|------------|-------------|
| Blocking I/O only | Can't integrate with async runtimes | Use `spawn_blocking` | No change planned (design decision) |
| No IPv6 support | Won't find devices on IPv6-only networks | Use IPv4 | Low priority (Sonos uses IPv4) |
| No device change notification | Won't detect devices added/removed | Re-run discovery | Use `sonos-state` for monitoring |
| Sequential HTTP fetches | Slower with many devices | N/A | Could parallelize (low priority) |

### 14.2 Technical Debt

| Debt Item | Location | Severity | Remediation Plan |
|-----------|----------|----------|------------------|
| No tracing spans (events are emitted; spans are not) | All files | Low | Add tracing spans for debugging |
| Hardcoded port 1400 | `src/device.rs` (`to_device`) | Low | **Deliberately left as-is** — extracting a constant would not fix it. `sonos-api`'s `soap::device_url` puts `:1400` in every request URL, so a `Device.port` that could differ would be a silent lie. Real fix: thread the port through `device_url` first. See 5.2b |

---

## 15. Future Considerations

### 15.1 Planned Enhancements

| Enhancement | Priority | Rationale | Dependencies |
|-------------|----------|-----------|--------------|
| Add tracing spans | P2 | Better debugging for network issues | `tracing` crate |
| Parallel HTTP fetches | P2 | Faster discovery with many devices | None |

### 15.2 Open Questions

- [ ] **Should we support IPv6?**: Sonos devices currently use IPv4, but this may change in the future.
- [ ] **Should we cache discovered devices?**: Could speed up repeated discoveries, but adds complexity and staleness concerns.

---

## Appendix

### A. Glossary

| Term | Definition |
|------|------------|
| SSDP | Simple Service Discovery Protocol - UDP-based multicast for UPnP device discovery |
| UPnP | Universal Plug and Play - Protocol suite for device discovery and control |
| M-SEARCH | SSDP message type for discovering devices |
| UDN | Unique Device Name - UUID identifying a specific device |
| RINCON | Sonos device identifier prefix (e.g., RINCON_7828CA0E1E1801400) |
| ZonePlayer | Sonos UPnP device type for speakers |

### B. References

- [UPnP Device Architecture 1.0](http://upnp.org/specs/arch/UPnP-arch-DeviceArchitecture-v1.0.pdf)
- [SSDP Draft Specification](https://tools.ietf.org/html/draft-cai-ssdp-v1-03)
- [Sonos UPnP Documentation](https://developer.sonos.com/) (requires account)
