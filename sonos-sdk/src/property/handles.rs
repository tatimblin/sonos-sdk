//! Generic PropertyHandle for DOM-like property access
//!
//! Provides a consistent pattern for accessing any property on a speaker:
//! - `get()` - Get cached value (instant, no network)
//! - `fetch()` - Fetch fresh value from device (blocking API call)
//! - `watch()` - Returns a `WatchHandle` that keeps the subscription alive; it
//!   holds no value until the first update lands (`watch_or_fetch()` seeds one)

use std::fmt;
use std::marker::PhantomData;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use sonos_api::operation::{ComposableOperation, UPnPOperation};
use sonos_api::{Service, ServiceScope, SonosClient};
use sonos_state::{
    property::SonosProperty, ChangeSource, Property, SpeakerId, StateManager, WriteStamp,
};
use sonos_state::{CoordinatorWatch, WatchGuard};

use crate::SdkError;

/// Shared context for all property handles on a speaker
///
/// This struct holds the common data needed by all PropertyHandles,
/// allowing them to share a single Arc instead of duplicating data.
#[derive(Clone)]
pub struct SpeakerContext {
    pub(crate) speaker_id: SpeakerId,
    pub(crate) speaker_ip: IpAddr,
    pub(crate) state_manager: Arc<StateManager>,
    pub(crate) api_client: SonosClient,
}

impl SpeakerContext {
    /// Create a new SpeakerContext
    pub fn new(
        speaker_id: SpeakerId,
        speaker_ip: IpAddr,
        state_manager: Arc<StateManager>,
        api_client: SonosClient,
    ) -> Arc<Self> {
        Arc::new(Self {
            speaker_id,
            speaker_ip,
            state_manager,
            api_client,
        })
    }

    /// The speaker's IP as the latest topology reports it, else the one it
    /// was created with.
    fn current_ip(&self) -> IpAddr {
        self.state_manager
            .get_speaker_ip(&self.speaker_id)
            .unwrap_or(self.speaker_ip)
    }

    /// Refuse a Master volume write while the line-out is known to be fixed:
    /// the speaker ignores volume changes then.
    ///
    /// The [`OutputFixed`] value is trusted only while it is watched and this
    /// speaker's RenderingControl subscription is live with its latest update
    /// by NOTIFY: every NOTIFY carries it. A poll does not always (its
    /// `GetOutputFixed` call is optional, and some satellites refuse it), so
    /// while polling the stored value may be left from an earlier
    /// subscription. Then, as when it is unwatched or not yet known, the
    /// write is sent as is.
    pub(crate) fn check_volume_writable(&self) -> Result<(), SdkError> {
        let state = &self.state_manager;
        if !state.is_watched(&self.speaker_id, OutputFixed::KEY)
            || !state.is_notified(self.current_ip(), Service::RenderingControl)
        {
            return Ok(());
        }
        if state.get_property::<OutputFixed>(&self.speaker_id) == Some(OutputFixed(true)) {
            return Err(SdkError::InvalidOperation(
                "volume cannot be changed while the line-out is fixed (output_fixed): \
                 the speaker ignores volume changes; set the volume on the amplifier it feeds"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

/// Whether this is the first failed event subscription in the process.
///
/// `acquire_watch` only fails once the event worker has stopped, after which
/// every watch fails the same way — and an immediate-mode UI re-acquires every
/// handle each frame. The first failure is reported at warn; the rest at debug,
/// so a single fault does not flood the log.
fn first_subscribe_failure() -> bool {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    !REPORTED.swap(true, Ordering::Relaxed)
}

// ============================================================================
// Watch status types
// ============================================================================

/// How a watched property's updates are being delivered
///
/// Reported by [`WatchHandle::mode`], which reads it live: a handle that starts
/// as [`WatchMode::Events`] reports [`WatchMode::Polling`] while the SDK has
/// fallen back to polling the speaker, and `Events` again once UPnP events
/// resume. The SDK selects and switches the mechanism automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchMode {
    /// UPnP event subscription is active - real-time updates will be received
    ///
    /// This is the preferred mode, providing immediate notifications when
    /// properties change on the device.
    Events,

    /// Updates are arriving by polling the speaker, not by UPnP events
    ///
    /// The SDK falls back to polling when a subscription cannot be made or its
    /// events stop arriving (a firewall blocking the callback port, typically):
    /// after about 30 s without an event, or sooner when the firewall check
    /// fails. A handle reports this from the first polled update on. Updates
    /// still come, but only as often as the poll interval (5 s, backing off).
    ///
    /// A handle also starts in this mode, and stays in it, when the event
    /// worker has stopped and the subscription could not even be requested.
    Polling,

    /// No event manager configured - cache-only mode
    ///
    /// Properties will only update when explicitly fetched via `fetch()`.
    /// A `SonosSystem` starts its event manager on the first `watch()`, so this
    /// only occurs for a state manager built without one, such as in tests.
    ///
    /// A group handle's watch also reports this while its group is gone: a
    /// regroup dissolved the group's id, so no subscription is held and
    /// nothing updates its values. It reports `Events` again if a topology
    /// event names the group once more.
    CacheOnly,
}

impl fmt::Display for WatchMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WatchMode::Events => write!(f, "Events (real-time)"),
            WatchMode::Polling => write!(f, "Polling (fallback)"),
            WatchMode::CacheOnly => write!(f, "CacheOnly (no events)"),
        }
    }
}

/// RAII handle returned by `watch()`. Holds a subscription lease and reads the
/// property live from the state store. Dropping the handle starts the grace
/// period — the UPnP subscription persists for 50ms so it can be reacquired
/// cheaply on the next frame.
///
/// Not `Clone` — each handle is one subscription hold.
///
/// # The value is live, not a snapshot
///
/// [`Self::value`] reads the store on every call, so a handle acquired once and
/// held across many events keeps returning the *current* value. There is no need
/// to re-`watch()` to refresh it; a handle is a lease on the subscription, and
/// reading through it is the same read `get()` performs.
///
/// The value is therefore returned by clone rather than by reference: the store
/// sits behind an `RwLock` shared with the event worker, and handing out a
/// borrow into it would either hold that lock for the handle's whole lifetime or
/// alias a value the worker is free to replace. `P` is a small `Clone` property
/// (a `u8`, a `bool`, a few `String`s at worst), so the copy is cheaper than the
/// lock it would otherwise pin.
///
/// # Example
///
/// ```rust,ignore
/// // Watch returns a handle — hold it to keep the subscription alive
/// let volume = speaker.volume.watch()?;
///
/// if let Some(v) = volume.value() {
///     println!("Volume: {}%", v.value());
/// }
///
/// // Hold the same handle across events — value() re-reads each time
/// for _event in system.iter() {
///     println!("Volume now: {:?}", volume.value());
/// }
///
/// // Dropping the handle starts the 50ms grace period
/// drop(volume);
/// ```
#[must_use = "dropping the handle starts the grace period — hold it to keep the subscription alive"]
pub struct WatchHandle<P> {
    /// Reads the property from the store on demand.
    ///
    /// A closure rather than a `SpeakerContext`/`GroupContext` pair because the
    /// two `watch()` implementations read from different stores (`get_property`
    /// vs `get_group_property`) and resolve different keys. Capturing the read
    /// itself keeps `WatchHandle` unaware of which one it came from, so the two
    /// construction sites cannot drift into two different notions of "current".
    read: Box<dyn Fn() -> Option<P> + Send + Sync>,
    /// Reports the delivery mode on demand — see [`mode_reader`].
    mode: Box<dyn Fn() -> WatchMode + Send + Sync>,
    _cleanup: WatchCleanup,
}

impl<P> WatchHandle<P> {
    /// Returns how updates are being delivered right now (Events, Polling, or
    /// CacheOnly).
    ///
    /// A live read, like [`Self::value`]: an `Events` handle reports `Polling`
    /// once the SDK's fallback has delivered an update by polling, and
    /// `Events` again after the next UPnP event. A group handle's `Events`
    /// watch reports `CacheOnly` while a regroup has dissolved its group.
    /// `Polling` and `CacheOnly` handles that started that way never change.
    pub fn mode(&self) -> WatchMode {
        (self.mode)()
    }

    /// Returns the property's current value, read live from the state store.
    ///
    /// Costs one read-lock acquisition plus a clone of `P` — not free, unlike
    /// the frozen field this replaced, but it is the same cost as `get()` and it
    /// is what makes the handle a live view instead of a stale snapshot.
    ///
    /// Returns `None` if no value has been observed yet, or if the value has
    /// since become unreachable (a speaker that left the topology, or a
    /// `PerCoordinator` property whose group was dissolved).
    pub fn value(&self) -> Option<P> {
        (self.read)()
    }

    /// Returns true if a value is currently available from the store.
    ///
    /// Also a live read: this can go from `false` to `true` as the first event
    /// arrives, without the handle being re-acquired.
    pub fn has_value(&self) -> bool {
        self.value().is_some()
    }

    /// Returns true if real-time UPnP events are active — `mode()` is
    /// [`WatchMode::Events`].
    pub fn has_realtime_events(&self) -> bool {
        self.mode() == WatchMode::Events
    }
}

impl<P: fmt::Debug> fmt::Debug for WatchHandle<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatchHandle")
            .field("value", &self.value())
            .field("mode", &self.mode())
            .finish()
    }
}

/// Builds a handle's `mode` reader from the mode its `watch()` resolved to.
///
/// Only an `Events` handle can change: the stream falls back to polling a
/// subscription whose events stop, and goes back when they resume, without
/// telling the SDK. The state layer records which one delivered each
/// subscription's latest update, so the reader asks it about the `(ip,
/// service)` subscription this handle holds now — the coordinator's, for a
/// `PerCoordinator` property, which `ip` reads as the watch follows it.
/// `ip` reads `None` while a group watch's group is gone and it holds no
/// subscription: nothing delivers its updates then, so it reports
/// `CacheOnly`. `Polling` and `CacheOnly` hold no subscription, so they are
/// fixed.
fn mode_reader(
    resolved: WatchMode,
    state_manager: &Arc<StateManager>,
    ip: impl Fn() -> Option<IpAddr> + Send + Sync + 'static,
    service: Service,
) -> Box<dyn Fn() -> WatchMode + Send + Sync> {
    match resolved {
        WatchMode::Events => {
            let state_manager = Arc::clone(state_manager);
            Box::new(move || match ip() {
                None => WatchMode::CacheOnly,
                Some(ip) if state_manager.is_polling(ip, service) => WatchMode::Polling,
                Some(_) => WatchMode::Events,
            })
        }
        fixed => Box::new(move || fixed),
    }
}

/// Internal cleanup strategy for WatchHandle.
///
/// - `Guard`: Event manager is active — WatchGuard handles the subscription
///   lifecycle (ref counting, grace period, unsubscribe).
/// - `CacheOnly`: No event manager — just unregisters from the watched set.
/// - `Coordinator`: PerCoordinator service — the state layer's
///   `CoordinatorWatch` leases the subscription of the speaker's coordinator,
///   follows it when the topology changes, and holds the speaker's own
///   watched-set entry. A group handle's watch follows the group's
///   coordinator instead, and holds that coordinator's entry. Shared with the
///   handle's mode reader, which asks it where the subscription is now.
///
/// Fields are never read — they exist solely for their Drop behavior.
#[allow(dead_code)]
enum WatchCleanup {
    Guard(WatchGuard),
    CacheOnly(CacheOnlyGuard),
    Coordinator(Arc<CoordinatorWatch>),
}

/// Cleanup guard for CacheOnly mode (no event manager).
///
/// Holds one reference on `(speaker_id, property_key)` in the state manager's
/// watched set and releases it on drop. Because the set is reference-counted,
/// dropping this guard only stops emission if no other watcher still holds the
/// same pair — several `WatchHandle`s for one property can coexist, and one
/// going away must not silence the others.
struct CacheOnlyGuard {
    state_manager: Arc<StateManager>,
    speaker_id: SpeakerId,
    property_key: &'static str,
}

impl Drop for CacheOnlyGuard {
    fn drop(&mut self) {
        // Releases exactly the one reference taken by the matching
        // `register_watch()` above.
        self.state_manager
            .unregister_watch(&self.speaker_id, self.property_key);
    }
}

/// RAII handle returned by [`Speaker::watch_diagnostics`](crate::Speaker::watch_diagnostics).
///
/// While any handle for a speaker is alive, every variable its NOTIFYs carry
/// arrives in `system.iter()` as a [`PropertyChange::Diagnostic`], each time
/// its value changes. Dropping the last one turns that off at once.
///
/// [`PropertyChange::Diagnostic`]: sonos_state::PropertyChange::Diagnostic
#[must_use = "diagnostics stop when the handle is dropped"]
pub struct DiagnosticsHandle {
    _cleanup: CacheOnlyGuard,
}

impl DiagnosticsHandle {
    pub(crate) fn new(context: &SpeakerContext) -> Self {
        let key = sonos_state::RawVariable::KEY;
        context
            .state_manager
            .register_watch(&context.speaker_id, key);
        Self {
            _cleanup: CacheOnlyGuard {
                state_manager: Arc::clone(&context.state_manager),
                speaker_id: context.speaker_id.clone(),
                property_key: key,
            },
        }
    }
}

impl fmt::Debug for DiagnosticsHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiagnosticsHandle")
            .field("speaker_id", &self._cleanup.speaker_id)
            .finish()
    }
}

/// Trait for properties that can be fetched from the device
///
/// This trait defines how to fetch a property value from a Sonos device.
/// Each property type that supports fetching must implement this trait.
///
/// # Type Parameters
///
/// - `Op`: The UPnP operation type used to fetch this property
///
/// # Example
///
/// ```rust,ignore
/// impl Fetchable for Volume {
///     type Operation = GetVolumeOperation;
///
///     fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
///         rendering_control::get_volume_operation("Master".to_string())
///             .build()
///             .map_err(|e| SdkError::FetchFailed(e.to_string()))
///     }
///
///     fn from_response(response: GetVolumeResponse) -> Self {
///         Volume::new(response.current_volume)
///     }
/// }
/// ```
pub trait Fetchable: SonosProperty {
    /// The UPnP operation type used to fetch this property
    type Operation: UPnPOperation;

    /// Build the operation to fetch this property
    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError>;

    /// Convert the operation response to the property value
    fn from_response(response: <Self::Operation as UPnPOperation>::Response) -> Self;
}

/// Trait for properties that require context (e.g., speaker_id) to interpret the response
///
/// Unlike `Fetchable`, the response contains data for multiple entities and
/// the correct one must be extracted using context.
pub(crate) trait FetchableWithContext: SonosProperty {
    /// The UPnP operation type used to fetch this property
    type Operation: UPnPOperation;

    /// Build the operation to fetch this property
    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError>;

    /// Convert the operation response to the property value using speaker context
    fn from_response_with_context(
        response: <Self::Operation as UPnPOperation>::Response,
        speaker_id: &SpeakerId,
    ) -> Option<Self>;
}

/// Trait for speaker properties that can be written to the device
///
/// The write-side counterpart of [`Fetchable`]: it names the UPnP operation
/// that sets the property and builds it from the value to write. Implementing
/// it gives [`PropertyHandle::set`], so every writable property is written the
/// same way — `speaker.bass.set(Bass::new(3))?` — instead of through a
/// bespoke method per property.
///
/// # Example
///
/// ```rust,ignore
/// impl Settable for Bass {
///     type Operation = SetBassOperation;
///
///     fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
///         Ok(rendering_control::set_bass(self.0).build()?)
///     }
/// }
/// ```
pub trait Settable: SonosProperty {
    /// The UPnP operation type used to write this property
    type Operation: UPnPOperation;

    /// Build the operation that writes `self` to the device
    ///
    /// Fails with [`SdkError::ValidationFailed`] when the value is outside
    /// what the operation accepts (e.g. `Volume(150)`).
    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError>;
}

/// Generic property handle providing the get/fetch/watch pattern
///
/// This is the core abstraction for the DOM-like API. Each property on a Speaker
/// is accessed through a PropertyHandle that provides consistent methods for
/// reading cached values, fetching fresh values, and watching for changes.
///
/// # Type Parameter
///
/// - `P`: The property type, must implement `SonosProperty`
///
/// # Example
///
/// ```rust,ignore
/// // Get cached value (instant, no network call)
/// let volume = speaker.volume.get();
///
/// // Fetch fresh value from device (blocking API call)
/// let fresh_volume = speaker.volume.fetch()?;
///
/// // Watch for changes — hold the handle to keep the subscription alive
/// let handle = speaker.volume.watch()?;
/// println!("Volume: {:?}", handle.value());
/// // Dropping handle starts 50ms grace period
/// ```
#[derive(Clone)]
pub struct PropertyHandle<P: SonosProperty> {
    context: Arc<SpeakerContext>,
    _phantom: PhantomData<P>,
}

impl<P: SonosProperty> PropertyHandle<P> {
    /// Create a new PropertyHandle from a shared SpeakerContext
    pub fn new(context: Arc<SpeakerContext>) -> Self {
        Self {
            context,
            _phantom: PhantomData,
        }
    }

    /// Get cached property value (sync, instant, no network call)
    ///
    /// Returns the currently cached value for this property, or `None` if
    /// no value has been cached yet. This method never makes network calls.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if let Some(volume) = speaker.volume.get() {
    ///     println!("Current volume: {}%", volume.value());
    /// }
    /// ```
    #[must_use = "returns the cached property value"]
    pub fn get(&self) -> Option<P> {
        self.context
            .state_manager
            .get_property::<P>(&self.context.speaker_id)
    }

    /// Start watching this property for changes (sync)
    ///
    /// Returns a [`WatchHandle`] that keeps the subscription alive. Hold
    /// the handle for as long as you need updates — dropping it starts a
    /// 50ms grace period before the UPnP subscription is torn down.
    ///
    /// Acquire the handle **once** and keep it: [`WatchHandle::value`] reads the
    /// store on every call, so one handle held across a whole render loop reports
    /// every change. Re-watching per frame is not needed to refresh the value.
    ///
    /// # No value yet when this returns
    ///
    /// `watch()` does no network I/O: it hands the subscription request to the
    /// background event worker and returns. Unless something already put a value
    /// in the store, [`WatchHandle::value`] and [`Self::get`] return `None` until
    /// the speaker's first update lands — the initial NOTIFY a new subscription
    /// receives, typically ~100 ms later on a LAN, or the first poll under the
    /// polling fallback. Use [`Self::watch_or_fetch`] (for `Fetchable`
    /// properties) when you need a value as soon as the call returns; it adds one
    /// blocking SOAP round trip when the store is empty.
    ///
    /// The first `watch()` in a system also starts the event infrastructure
    /// (a worker thread and the callback listener) — still no speaker I/O.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // Acquire once, outside the loop — the handle is a live view
    /// let volume = speaker.volume.watch()?;
    ///
    /// if let Some(v) = volume.value() {
    ///     println!("Volume: {}%", v.value());
    /// }
    ///
    /// // Changes appear in system.iter() while the handle is alive, and the
    /// // same handle reports the new value.
    /// for _event in system.iter() {
    ///     println!("Volume: {:?}", volume.value());
    /// }
    /// ```
    pub fn watch(&self) -> Result<WatchHandle<P>, SdkError> {
        tracing::trace!(
            "watch() called for {:?} on {}",
            P::SERVICE,
            self.context.speaker_id.as_str()
        );

        // Trigger lazy event manager init if needed
        if self.context.state_manager.event_manager().is_none() {
            if let Some(init) = self.context.state_manager.event_init() {
                tracing::debug!(
                    "Event manager not initialized, triggering lazy init for {:?} on {}",
                    P::SERVICE,
                    self.context.speaker_id.as_str()
                );
                init();
            } else {
                tracing::debug!(
                    "No event_init closure available (test mode?) for {}",
                    self.context.speaker_id.as_str()
                );
            }
        }

        let (mode, cleanup) = if let Some(em) = self.context.state_manager.event_manager() {
            // A coordinator-owned property is subscribed on the speaker's
            // coordinator, and the state layer moves the lease whenever the
            // topology gives the speaker another one.
            let acquired = if P::SERVICE.scope() == ServiceScope::PerCoordinator {
                self.context
                    .state_manager
                    .acquire_coordinator_watch(
                        &self.context.speaker_id,
                        self.context.speaker_ip,
                        P::KEY,
                        P::SERVICE,
                    )
                    .map(|watch| WatchCleanup::Coordinator(Arc::new(watch)))
            } else {
                em.acquire_watch(
                    &self.context.speaker_id,
                    P::KEY,
                    self.context.speaker_ip,
                    P::SERVICE,
                )
                .map(WatchCleanup::Guard)
            };
            match acquired {
                Ok(cleanup) => (WatchMode::Events, cleanup),
                Err(e) => {
                    if first_subscribe_failure() {
                        tracing::warn!(
                            speaker = %self.context.speaker_id,
                            service = ?P::SERVICE,
                            property = P::KEY,
                            error = %e,
                            "could not subscribe to speaker events; watched values will not update live"
                        );
                    } else {
                        tracing::debug!(
                            speaker = %self.context.speaker_id,
                            service = ?P::SERVICE,
                            property = P::KEY,
                            error = %e,
                            "could not subscribe to speaker events, falling back to polling"
                        );
                    }
                    // Register directly for polling fallback
                    self.context
                        .state_manager
                        .register_watch(&self.context.speaker_id, P::KEY);
                    (
                        WatchMode::Polling,
                        WatchCleanup::CacheOnly(CacheOnlyGuard {
                            state_manager: Arc::clone(&self.context.state_manager),
                            speaker_id: self.context.speaker_id.clone(),
                            property_key: P::KEY,
                        }),
                    )
                }
            }
        } else {
            // No event manager — cache-only mode. Production systems always
            // have one by now (a failed init returned `Err` above), so this is
            // the test constructors' path.
            tracing::debug!(
                speaker = %self.context.speaker_id,
                property = P::KEY,
                "no event manager, watching in cache-only mode"
            );
            self.context
                .state_manager
                .register_watch(&self.context.speaker_id, P::KEY);
            (
                WatchMode::CacheOnly,
                WatchCleanup::CacheOnly(CacheOnlyGuard {
                    state_manager: Arc::clone(&self.context.state_manager),
                    speaker_id: self.context.speaker_id.clone(),
                    property_key: P::KEY,
                }),
            )
        };

        tracing::debug!(
            "watch() resolved to {:?} for {} on {}",
            mode,
            P::KEY,
            self.context.speaker_id.as_str()
        );

        // Events never carry the value of a refreshed property (the position,
        // the sleep timer's remaining time), so a cached one is as old as its
        // last fetch. Start a new watcher from a fresh one; after that, the
        // state layer asks again whenever an event makes it stale.
        if crate::refresh::refreshes(P::KEY) {
            self.context
                .state_manager
                .request_refresh(&self.context.speaker_id, P::KEY);
        }

        // The handle reads through a clone of the context rather than capturing a
        // value, so `value()` returns what the store holds *now*. It reads by the
        // same `get_property` path `get()` uses, which means it inherits
        // coordinator resolution and the write-ordering guard (§4.1a of the
        // sonos-state spec) for free: the store only ever holds the
        // newest-observed value, so a live read cannot resurrect a stale one.
        let context = Arc::clone(&self.context);
        let mode = match &cleanup {
            WatchCleanup::Coordinator(watch) => {
                let watch = Arc::clone(watch);
                mode_reader(
                    mode,
                    &self.context.state_manager,
                    move || watch.target().map(|(_, ip)| ip),
                    P::SERVICE,
                )
            }
            _ => {
                let ip = self.context.speaker_ip;
                mode_reader(
                    mode,
                    &self.context.state_manager,
                    move || Some(ip),
                    P::SERVICE,
                )
            }
        };
        Ok(WatchHandle {
            read: Box::new(move || context.state_manager.get_property::<P>(&context.speaker_id)),
            mode,
            _cleanup: cleanup,
        })
    }

    /// Check if this property is currently being watched
    ///
    /// Returns `true` while *any* `WatchHandle` for this property is alive.
    /// Watches are reference-counted, so dropping one of several handles leaves
    /// this `true`. Dropping the last one turns it `false` at once, even though
    /// the UPnP subscription itself lingers for a 50ms grace period.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let handle = speaker.volume.watch()?;
    /// assert!(speaker.volume.is_watched());
    ///
    /// drop(handle); // the subscription's 50ms grace period starts
    /// assert!(!speaker.volume.is_watched()); // but the property stops at once
    /// ```
    #[must_use = "returns whether the property is being watched"]
    pub fn is_watched(&self) -> bool {
        self.context
            .state_manager
            .is_watched(&self.context.speaker_id, P::KEY)
    }

    /// Get the speaker ID this handle is associated with
    pub fn speaker_id(&self) -> &SpeakerId {
        &self.context.speaker_id
    }

    /// Get the speaker IP address
    pub fn speaker_ip(&self) -> IpAddr {
        self.context.speaker_ip
    }
}

// ============================================================================
// Fetch implementation for Fetchable properties
// ============================================================================

impl<P: Fetchable> PropertyHandle<P> {
    /// Watch with lazy fetch: subscribes to events, and if the cache is empty,
    /// performs a one-time fetch to seed the value.
    ///
    /// Use this instead of `watch()` when you need a value on the first frame
    /// without waiting for a UPnP event to arrive. When the store is empty it
    /// blocks for one SOAP round trip (up to the SOAP timeout against an
    /// unreachable speaker, in which case the handle is still returned and
    /// simply has no value yet). The fetch is stamped at request time, so an
    /// event that lands while it is in flight is never overwritten by it.
    pub fn watch_or_fetch(&self) -> Result<WatchHandle<P>, SdkError> {
        let wh = self.watch()?;
        if !wh.has_value() {
            // `fetch()` writes the value into the store, and the handle reads the
            // store live, so there is nothing to patch onto the handle — unlike
            // when the handle carried a frozen snapshot. A stale-rejected write
            // is fine here too: it means an event already delivered something
            // newer, which is exactly what `value()` will then return.
            // An unreachable speaker is routine (the TUI watches every room),
            // and the handle simply reports no value, so this stays at debug.
            if let Err(e) = self.fetch() {
                tracing::debug!(
                    speaker = %self.context.speaker_id,
                    ip = %self.context.speaker_ip,
                    property = P::KEY,
                    error = %e,
                    "watch_or_fetch: initial fetch failed"
                );
            }
        }
        Ok(wh)
    }

    /// Fetch fresh value from device + update cache (sync)
    ///
    /// This makes a synchronous UPnP call to the device and updates
    /// the local state cache with the result.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // Fetch fresh volume from device
    /// let volume = speaker.volume.fetch()?;
    /// println!("Current volume: {}%", volume.value());
    ///
    /// // The cache is now updated, so get() returns the same value
    /// assert_eq!(speaker.volume.get(), Some(volume));
    /// ```
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<P, SdkError> {
        let operation = P::build_operation()?;

        // Resolve target: coordinator for PerCoordinator services, fresh IP for PerSpeaker
        let (target_id, target_ip) = if P::SERVICE.scope() == ServiceScope::PerCoordinator {
            self.context.state_manager.resolve_subscription_target(
                &self.context.speaker_id,
                self.context.speaker_ip,
                P::SERVICE,
            )
        } else {
            (self.context.speaker_id.clone(), self.context.current_ip())
        };

        // Stamped *before* the request, not after. The device's answer describes
        // it as of this instant; by the time the response lands, an event may
        // have already delivered a newer value, and the store must keep that one.
        // Stamping after the round trip would make this stale read look like the
        // freshest write and clobber it.
        let observed_at = Instant::now();

        let response = self
            .context
            .api_client
            .execute_enhanced(&target_ip.to_string(), operation)
            .map_err(SdkError::ApiError)?;

        let property_value = P::from_response(response);

        // Store under target_id (coordinator for PerCoordinator, self for PerSpeaker).
        // May be rejected as stale, which is correct — the caller still gets the
        // value it fetched, it just does not overwrite a newer one in the cache.
        self.context.state_manager.set_property_stamped(
            &target_id,
            property_value.clone(),
            WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
        );

        Ok(property_value)
    }
}

// ============================================================================
// Set implementation for Settable properties
// ============================================================================

impl<P: Settable> PropertyHandle<P> {
    /// Write a new value to the device + update cache (sync)
    ///
    /// Makes a synchronous UPnP call to the speaker. On success the cache is
    /// updated optimistically, so `get()` and any held `WatchHandle` report
    /// `value` immediately and watchers see a `ChangeEvent` with
    /// [`ChangeSource::LocalAction`]. If the device later reports something
    /// else, its event wins.
    ///
    /// The cache is left untouched when validation or the call fails.
    ///
    /// Writing [`Volume`] fails with [`SdkError::InvalidOperation`], and sends
    /// nothing, while the speaker's `output_fixed` is watched and its live
    /// RenderingControl subscription reports the line-out fixed. Unwatched or
    /// not yet known, the volume is sent as is.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// speaker.bass.set(Bass::new(3))?;
    /// assert_eq!(speaker.bass.get(), Some(Bass::new(3)));
    /// ```
    pub fn set(&self, value: P) -> Result<(), SdkError> {
        if P::KEY == Volume::KEY {
            self.context.check_volume_writable()?;
        }
        let operation = value.build_set_operation()?;
        self.context
            .api_client
            .execute_enhanced(&self.context.speaker_ip.to_string(), operation)
            .map_err(SdkError::ApiError)?;
        self.context
            .state_manager
            .set_property(&self.context.speaker_id, value);
        Ok(())
    }
}

// ============================================================================
// Concrete fetch for FetchableWithContext properties
// ============================================================================
//
// Rust does not allow two generic impl blocks (Fetchable + FetchableWithContext)
// defining the same `fetch()` method, so context-dependent properties get a
// concrete impl instead.

/// Fetch, pick this speaker's value out of the response, and cache it.
/// `None` when the response has no value for this speaker.
fn fetch_with_context<P: FetchableWithContext>(
    context: &SpeakerContext,
) -> Result<Option<P>, SdkError> {
    let operation = P::build_operation()?;

    // Stamped before the request — see `Fetchable::fetch`.
    let observed_at = Instant::now();

    let response = context
        .api_client
        .execute_enhanced(&context.speaker_ip.to_string(), operation)
        .map_err(SdkError::ApiError)?;

    let property_value = P::from_response_with_context(response, &context.speaker_id);

    if let Some(value) = &property_value {
        context.state_manager.set_property_stamped(
            &context.speaker_id,
            value.clone(),
            WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
        );
    }

    Ok(property_value)
}

impl PropertyHandle<GroupMembership> {
    /// Fetch fresh value from device using speaker context + update cache (sync)
    ///
    /// The response is interpreted using the speaker_id to extract the relevant
    /// property value from the full topology response.
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<GroupMembership, SdkError> {
        fetch_with_context(&self.context)?.ok_or_else(|| {
            SdkError::FetchFailed(format!(
                "Speaker {} not found in topology response",
                self.context.speaker_id.as_str()
            ))
        })
    }
}

impl PropertyHandle<Battery> {
    /// Fetch the battery state from the zone group topology + update cache (sync)
    ///
    /// Returns `Ok(None)` for a speaker without a battery (anything but a Roam
    /// or Move), and for one missing from the topology.
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<Option<Battery>, SdkError> {
        fetch_with_context(&self.context)
    }
}

impl PropertyHandle<RoomName> {
    /// Fetch the room name from the zone group topology + update cache (sync)
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<RoomName, SdkError> {
        fetch_with_context(&self.context)?.ok_or_else(|| {
            SdkError::FetchFailed(format!(
                "Speaker {} not found in topology response",
                self.context.speaker_id.as_str()
            ))
        })
    }
}

impl PropertyHandle<SoftwareVersion> {
    /// Fetch the firmware version from the zone group topology + update cache (sync)
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<SoftwareVersion, SdkError> {
        fetch_with_context(&self.context)?.ok_or_else(|| {
            SdkError::FetchFailed(format!(
                "Speaker {} has no software version in topology response",
                self.context.speaker_id.as_str()
            ))
        })
    }
}

impl PropertyHandle<BondedSet> {
    /// Fetch the bonded set from the zone group topology + update cache (sync)
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<BondedSet, SdkError> {
        fetch_with_context(&self.context)?.ok_or_else(|| {
            SdkError::FetchFailed(format!(
                "Speaker {} is not a member in the topology response",
                self.context.speaker_id.as_str()
            ))
        })
    }
}

impl PropertyHandle<Balance> {
    /// Fetch the left and right channel volumes + update cache (sync)
    ///
    /// Two `GetVolume` calls, one for `LF` and one for `RF`.
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<Balance, SdkError> {
        let ip = self.context.current_ip().to_string();
        // Stamped before the requests — see `Fetchable::fetch`.
        let observed_at = Instant::now();
        let channel_volume = |channel: &str| -> Result<u8, SdkError> {
            let operation = rendering_control::get_volume_operation(channel.to_string())
                .build()
                .map_err(|e| build_error("GetVolume", e))?;
            let response = self.context.api_client.execute_enhanced(&ip, operation)?;
            Ok(response.current_volume)
        };
        let balance = Balance::new(channel_volume("LF")?, channel_volume("RF")?);

        self.context.state_manager.set_property_stamped(
            &self.context.speaker_id,
            balance,
            WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
        );
        Ok(balance)
    }

    /// Write the left and right channel volumes + update cache (sync)
    ///
    /// Two `SetVolume` calls, one per channel; Master volume is untouched.
    /// The channel with the higher target is written first (see
    /// `balance_write_order`), so crossing from one side to the other never
    /// passes through both channels at 0. If the second call fails the first
    /// has already been applied, and the cache is left alone: the device's next
    /// event reports what it holds. Use [`Balance::from_position`] to set the
    /// app's slider position.
    pub fn set(&self, value: Balance) -> Result<(), SdkError> {
        let ip = self.context.current_ip().to_string();
        for (channel, volume) in balance_write_order(value) {
            let operation = rendering_control::set_volume(channel.to_string(), volume).build()?;
            self.context.api_client.execute_enhanced(&ip, operation)?;
        }
        self.context
            .state_manager
            .set_property(&self.context.speaker_id, value);
        Ok(())
    }
}

impl PropertyHandle<QueuePosition> {
    /// Fetch the group's track number and track count + update cache (sync)
    ///
    /// Two calls to the group coordinator: `GetPositionInfo` for the track
    /// number (`Track`) and `GetMediaInfo` for the count (`NrTracks`); no
    /// single action returns both. The number is read as a NOTIFY gives it
    /// (`GetPositionInfoResponse::current_track_number`): Spotify Connect
    /// answers `Track` `0` for its one track.
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<QueuePosition, SdkError> {
        let (target_id, target_ip) = self.context.state_manager.resolve_subscription_target(
            &self.context.speaker_id,
            self.context.speaker_ip,
            QueuePosition::SERVICE,
        );
        let ip = target_ip.to_string();
        // Stamped before the requests — see `Fetchable::fetch`.
        let observed_at = Instant::now();
        let position = av_transport::get_position_info_operation()
            .build()
            .map_err(|e| build_error("GetPositionInfo", e))?;
        let position = self.context.api_client.execute_enhanced(&ip, position)?;
        let media = av_transport::get_media_info_operation()
            .build()
            .map_err(|e| build_error("GetMediaInfo", e))?;
        let total = self
            .context
            .api_client
            .execute_enhanced(&ip, media)?
            .nr_tracks;
        let value = QueuePosition::new(position.current_track_number(total), total);

        self.context.state_manager.set_property_stamped(
            &target_id,
            value,
            WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
        );
        Ok(value)
    }
}

impl PropertyHandle<Favorites> {
    /// Fetch the household's favorites + update cache (sync)
    ///
    /// `Browse` of `FV:2`, 100 favorites per request until it has them all,
    /// so not [`Fetchable`].
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<Favorites, SdkError> {
        self.browse_into_store(Favorites::CONTAINER, Favorites::from_didl)
    }
}

impl PropertyHandle<Playlists> {
    /// Fetch the household's Sonos playlists + update cache (sync)
    ///
    /// `Browse` of `SQ:`, 100 playlists per request until it has them all,
    /// so not [`Fetchable`].
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<Playlists, SdkError> {
        self.browse_into_store(Playlists::CONTAINER, Playlists::from_didl)
    }
}

impl<P: SonosProperty> PropertyHandle<P> {
    /// Read every child of `container` with paged `Browse`, build `P` from
    /// them, and store it.
    fn browse_into_store(
        &self,
        container: &str,
        from_didl: fn(&[DidlObject]) -> P,
    ) -> Result<P, SdkError> {
        let ip = self.context.current_ip().to_string();
        // Stamped before the requests — see `Fetchable::fetch`.
        let observed_at = Instant::now();
        let children =
            content_directory::browse_children(&self.context.api_client, &ip, container)?;
        let value = from_didl(&children.objects);

        self.context.state_manager.set_property_stamped(
            &self.context.speaker_id,
            value.clone(),
            WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
        );
        Ok(value)
    }
}

impl PropertyHandle<Queue> {
    /// Fetch the group's queue + update cache (sync)
    ///
    /// `Browse` of `Q:0` on the group coordinator, 100 tracks per request
    /// until it has them all, so not [`Fetchable`]. A 229-track queue takes
    /// three requests.
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<Queue, SdkError> {
        let (target_id, target_ip) = self.context.state_manager.resolve_subscription_target(
            &self.context.speaker_id,
            self.context.speaker_ip,
            Queue::SERVICE,
        );
        // Stamped before the requests — see `Fetchable::fetch`.
        let observed_at = Instant::now();
        let children = content_directory::browse_children(
            &self.context.api_client,
            &target_ip.to_string(),
            Queue::CONTAINER,
        )?;
        let value = Queue::from_didl(&children.objects, children.update_id);

        self.context.state_manager.set_property_stamped(
            &target_id,
            value.clone(),
            WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
        );
        Ok(value)
    }
}

/// The `(channel, volume)` writes for `value`, higher target first.
///
/// Every [`Balance::from_position`] value has one side at 100. Writing that
/// side first means the intermediate state, and the state a failed second
/// call leaves behind, always has a channel at least as loud as the target's
/// louder one. Writing `LF` first instead would take `(100, 0)` to `(0, 100)`
/// through `(0, 0)`: a silent speaker.
fn balance_write_order(value: Balance) -> [(&'static str, u8); 2] {
    let left = ("LF", value.left);
    let right = ("RF", value.right);
    if value.right > value.left {
        [right, left]
    } else {
        [left, right]
    }
}

// ============================================================================
// Type aliases for common property handles
// ============================================================================

use sonos_api::services::{
    alarm_clock::{self, ListAlarmsOperation, ListAlarmsResponse},
    audio_in::{self, GetLineInLevelOperation, GetLineInLevelResponse, SetLineInLevelOperation},
    av_transport::{
        self, GetCrossfadeModeOperation, GetCrossfadeModeResponse,
        GetCurrentTransportActionsOperation, GetCurrentTransportActionsResponse,
        GetMediaInfoOperation, GetMediaInfoResponse, GetPositionInfoOperation,
        GetPositionInfoResponse, GetRemainingSleepTimerDurationOperation,
        GetRemainingSleepTimerDurationResponse, GetTransportInfoOperation,
        GetTransportInfoResponse, GetTransportSettingsOperation, GetTransportSettingsResponse,
    },
    content_directory::{self, DidlObject},
    device_properties::{
        self, GetButtonLockStateOperation, GetButtonLockStateResponse, GetLEDStateOperation,
        GetLEDStateResponse, SetButtonLockStateOperation, SetLEDStateOperation,
    },
    group_rendering_control::{
        self, GetGroupMuteOperation, GetGroupMuteResponse, GetGroupVolumeOperation,
        GetGroupVolumeResponse, SetGroupMuteOperation, SetGroupVolumeOperation,
    },
    ht_control::{
        self, GetIRRepeaterStateOperation, GetIRRepeaterStateResponse,
        GetLEDFeedbackStateOperation, GetLEDFeedbackStateResponse, SetIRRepeaterStateOperation,
        SetLEDFeedbackStateOperation,
    },
    rendering_control::{
        self, EqType, GetBassOperation, GetBassResponse, GetEQOperation, GetEQResponse,
        GetLoudnessOperation, GetLoudnessResponse, GetMuteOperation, GetMuteResponse,
        GetOutputFixedOperation, GetOutputFixedResponse, GetRoomCalibrationStatusOperation,
        GetRoomCalibrationStatusResponse, GetTrebleOperation, GetTrebleResponse,
        GetVolumeOperation, GetVolumeResponse, SetBassOperation, SetEQOperation,
        SetLoudnessOperation, SetMuteOperation, SetRoomCalibrationStatusOperation,
        SetTrebleOperation, SetVolumeOperation,
    },
    zone_group_topology::{
        self, GetZoneGroupStateOperation, GetZoneGroupStateResponse, ZoneGroupInfo,
    },
};
use sonos_state::{
    AlarmRunning, Alarms, AudioDelay, Balance, Bass, Battery, BondedSet, ButtonLock, CrossfadeMode,
    CurrentTrack, Favorites, GroupId, GroupMembership, GroupMute, GroupName, GroupVolume,
    GroupVolumeChangeable, HeightChannelLevel, IrRepeater, LedFeedback, LineInConnected,
    LineInLevel, Loudness, MediaSource, MicEnabled, MusicSurroundLevel, Mute, NextTrack, NightMode,
    OpticalConnected, OutputFixed, PlayMode, PlaybackState, Playlists, Position, Queue,
    QueuePosition, RoomName, SleepTimer, SnoozeRunning, SoftwareUpdate, SoftwareVersion,
    SpeechEnhanceEnabled, SpeechEnhancement, StatusLight, SubEnabled, SubLevel, SurroundEnabled,
    SurroundLevel, SurroundMode, TransportActions, TransportStatus, Treble, Trueplay,
    TrueplayAvailable, ValidPlayModes, Volume,
};

// ============================================================================
// Helper functions
// ============================================================================

/// Helper to create consistent error messages for operation build failures
fn build_error<E: std::fmt::Display>(operation_name: &str, e: E) -> SdkError {
    SdkError::FetchFailed(format!("Failed to build {operation_name} operation: {e}"))
}

// ============================================================================
// Fetchable implementations
// ============================================================================

impl Fetchable for Volume {
    type Operation = GetVolumeOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        rendering_control::get_volume_operation("Master".to_string())
            .build()
            .map_err(|e| build_error("GetVolume", e))
    }

    fn from_response(response: GetVolumeResponse) -> Self {
        Volume::new(response.current_volume)
    }
}

impl Fetchable for PlaybackState {
    type Operation = GetTransportInfoOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_transport_info_operation()
            .build()
            .map_err(|e| build_error("GetTransportInfo", e))
    }

    fn from_response(response: GetTransportInfoResponse) -> Self {
        PlaybackState::from_transport_state(&response.current_transport_state)
    }
}

impl Fetchable for TransportStatus {
    type Operation = GetTransportInfoOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_transport_info_operation()
            .build()
            .map_err(|e| build_error("GetTransportInfo", e))
    }

    fn from_response(response: GetTransportInfoResponse) -> Self {
        TransportStatus::from_upnp(&response.current_transport_status)
    }
}

impl Fetchable for Position {
    type Operation = GetPositionInfoOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_position_info_operation()
            .build()
            .map_err(|e| build_error("GetPositionInfo", e))
    }

    fn from_response(response: GetPositionInfoResponse) -> Self {
        let position_ms = Position::parse_time_to_ms(&response.rel_time).unwrap_or(0);
        let duration_ms = Position::parse_time_to_ms(&response.track_duration).unwrap_or(0);
        Position::new(position_ms, duration_ms)
    }
}

impl Fetchable for Mute {
    type Operation = GetMuteOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        rendering_control::get_mute_operation("Master".to_string())
            .build()
            .map_err(|e| build_error("GetMute", e))
    }

    fn from_response(response: GetMuteResponse) -> Self {
        Mute::new(response.current_mute)
    }
}

impl Fetchable for Bass {
    type Operation = GetBassOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        rendering_control::get_bass_operation()
            .build()
            .map_err(|e| build_error("GetBass", e))
    }

    fn from_response(response: GetBassResponse) -> Self {
        Bass::new(response.current_bass)
    }
}

impl Fetchable for Treble {
    type Operation = GetTrebleOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        rendering_control::get_treble_operation()
            .build()
            .map_err(|e| build_error("GetTreble", e))
    }

    fn from_response(response: GetTrebleResponse) -> Self {
        Treble::new(response.current_treble)
    }
}

impl Fetchable for Loudness {
    type Operation = GetLoudnessOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        rendering_control::get_loudness_operation("Master".to_string())
            .build()
            .map_err(|e| build_error("GetLoudness", e))
    }

    fn from_response(response: GetLoudnessResponse) -> Self {
        Loudness::new(response.current_loudness)
    }
}

impl Fetchable for OutputFixed {
    type Operation = GetOutputFixedOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        rendering_control::get_output_fixed_operation()
            .build()
            .map_err(|e| build_error("GetOutputFixed", e))
    }

    fn from_response(response: GetOutputFixedResponse) -> Self {
        OutputFixed::new(response.current_fixed)
    }
}

impl Fetchable for Trueplay {
    type Operation = GetRoomCalibrationStatusOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        rendering_control::get_room_calibration_status_operation()
            .build()
            .map_err(|e| build_error("GetRoomCalibrationStatus", e))
    }

    fn from_response(response: GetRoomCalibrationStatusResponse) -> Self {
        Trueplay::new(response.room_calibration_enabled)
    }
}

impl Fetchable for TrueplayAvailable {
    type Operation = GetRoomCalibrationStatusOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Trueplay::build_operation()
    }

    fn from_response(response: GetRoomCalibrationStatusResponse) -> Self {
        TrueplayAvailable::new(response.room_calibration_available)
    }
}

impl Fetchable for CurrentTrack {
    type Operation = GetPositionInfoOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_position_info_operation()
            .build()
            .map_err(|e| build_error("GetPositionInfo", e))
    }

    fn from_response(response: GetPositionInfoResponse) -> Self {
        let metadata = if response.track_meta_data.is_empty()
            || response.track_meta_data == "NOT_IMPLEMENTED"
        {
            None
        } else {
            Some(response.track_meta_data.as_str())
        };
        let (title, artist, album, album_art_uri) = sonos_state::parse_track_metadata(metadata);
        let mut track = CurrentTrack::new();
        track.title = title;
        track.artist = artist;
        track.album = album;
        track.album_art_uri = album_art_uri;
        track.uri = Some(response.current_track_uri()).filter(|s| !s.is_empty());
        // `NOT_IMPLEMENTED` (streams, Spotify Connect) does not parse, and
        // `0:00:00` means nothing is loaded: both read as no duration.
        track.duration_ms =
            Position::parse_time_to_ms(&response.track_duration).filter(|&ms| ms > 0);
        track
    }
}

impl Fetchable for PlayMode {
    type Operation = GetTransportSettingsOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_transport_settings_operation()
            .build()
            .map_err(|e| build_error("GetTransportSettings", e))
    }

    fn from_response(response: GetTransportSettingsResponse) -> Self {
        // `from_response` is infallible, so an undocumented mode has to land
        // somewhere. `Normal` is what the device does with a queue it is not
        // shuffling or repeating; the event decoder, which can skip, does skip.
        PlayMode::from_upnp(&response.play_mode).unwrap_or_else(|| {
            tracing::debug!(
                play_mode = %response.play_mode,
                "unrecognised play mode, reporting Normal"
            );
            PlayMode::Normal
        })
    }
}

impl Fetchable for CrossfadeMode {
    type Operation = GetCrossfadeModeOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_crossfade_mode_operation()
            .build()
            .map_err(|e| build_error("GetCrossfadeMode", e))
    }

    fn from_response(response: GetCrossfadeModeResponse) -> Self {
        // Infallible by trait; off is the device default.
        CrossfadeMode::from_upnp(&response.crossfade_mode).unwrap_or(CrossfadeMode(false))
    }
}

impl Fetchable for SleepTimer {
    type Operation = GetRemainingSleepTimerDurationOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_remaining_sleep_timer_duration_operation()
            .build()
            .map_err(|e| build_error("GetRemainingSleepTimerDuration", e))
    }

    fn from_response(response: GetRemainingSleepTimerDurationResponse) -> Self {
        SleepTimer::from_duration_str(&response.remaining_sleep_timer_duration)
    }
}

impl Fetchable for TransportActions {
    type Operation = GetCurrentTransportActionsOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_current_transport_actions_operation()
            .build()
            .map_err(|e| build_error("GetCurrentTransportActions", e))
    }

    fn from_response(response: GetCurrentTransportActionsResponse) -> Self {
        TransportActions::from_upnp(&response.actions)
    }
}

impl Fetchable for MediaSource {
    type Operation = GetMediaInfoOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        av_transport::get_media_info_operation()
            .build()
            .map_err(|e| build_error("GetMediaInfo", e))
    }

    fn from_response(response: GetMediaInfoResponse) -> Self {
        MediaSource::from_upnp(&response.current_uri, &response.current_uri_meta_data)
    }
}

impl Fetchable for StatusLight {
    type Operation = GetLEDStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        device_properties::get_led_state()
            .build()
            .map_err(|e| build_error("GetLEDState", e))
    }

    fn from_response(response: GetLEDStateResponse) -> Self {
        StatusLight::new(response.current_led_state)
    }
}

impl Fetchable for ButtonLock {
    type Operation = GetButtonLockStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        device_properties::get_button_lock_state()
            .build()
            .map_err(|e| build_error("GetButtonLockState", e))
    }

    fn from_response(response: GetButtonLockStateResponse) -> Self {
        ButtonLock::new(response.current_button_lock_state)
    }
}

impl Fetchable for Alarms {
    type Operation = ListAlarmsOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        alarm_clock::list_alarms_operation()
            .build()
            .map_err(|e| build_error("ListAlarms", e))
    }

    fn from_response(response: ListAlarmsResponse) -> Self {
        Alarms::from_list_xml(&response.current_alarm_list)
    }
}

impl Fetchable for IrRepeater {
    type Operation = GetIRRepeaterStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        ht_control::get_ir_repeater_state()
            .build()
            .map_err(|e| build_error("GetIRRepeaterState", e))
    }

    fn from_response(response: GetIRRepeaterStateResponse) -> Self {
        IrRepeater::from_value(&response.current_ir_repeater_state)
    }
}

impl Fetchable for LedFeedback {
    type Operation = GetLEDFeedbackStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        ht_control::get_led_feedback_state()
            .build()
            .map_err(|e| build_error("GetLEDFeedbackState", e))
    }

    fn from_response(response: GetLEDFeedbackStateResponse) -> Self {
        LedFeedback::new(response.led_feedback_state)
    }
}

impl Fetchable for LineInLevel {
    type Operation = GetLineInLevelOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        audio_in::get_line_in_level()
            .build()
            .map_err(|e| build_error("GetLineInLevel", e))
    }

    fn from_response(response: GetLineInLevelResponse) -> Self {
        LineInLevel::new(
            response.current_left_line_in_level,
            response.current_right_line_in_level,
        )
    }
}

// ============================================================================
// Settable implementations
// ============================================================================
//
// Each builds from the raw inner value rather than re-clamping, so an
// out-of-range value constructed directly (`Volume(150)`) is rejected by the
// operation's validation exactly as `set_volume(150)` is.

impl Settable for Volume {
    type Operation = SetVolumeOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(rendering_control::set_volume("Master".to_string(), self.0).build()?)
    }
}

impl Settable for Mute {
    type Operation = SetMuteOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(rendering_control::set_mute("Master".to_string(), self.0).build()?)
    }
}

impl Settable for Bass {
    type Operation = SetBassOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(rendering_control::set_bass(self.0).build()?)
    }
}

impl Settable for Treble {
    type Operation = SetTrebleOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(rendering_control::set_treble(self.0).build()?)
    }
}

impl Settable for Loudness {
    type Operation = SetLoudnessOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(rendering_control::set_loudness("Master".to_string(), self.0).build()?)
    }
}

impl Settable for Trueplay {
    type Operation = SetRoomCalibrationStatusOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(rendering_control::set_room_calibration_status(self.0).build()?)
    }
}

impl Settable for StatusLight {
    type Operation = SetLEDStateOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(device_properties::set_led_state(self.0).build()?)
    }
}

impl Settable for LineInLevel {
    type Operation = SetLineInLevelOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(audio_in::set_line_in_level(self.left, self.right).build()?)
    }
}

impl Settable for ButtonLock {
    type Operation = SetButtonLockStateOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(device_properties::set_button_lock_state(self.0).build()?)
    }
}

impl Settable for IrRepeater {
    type Operation = SetIRRepeaterStateOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(ht_control::set_ir_repeater_state(self.as_str().to_string()).build()?)
    }
}

impl Settable for LedFeedback {
    type Operation = SetLEDFeedbackStateOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(ht_control::set_led_feedback_state(self.0).build()?)
    }
}

// ============================================================================
// Home theater settings (GetEQ / SetEQ)
// ============================================================================

/// `Fetchable` for a home theater setting stored as one `EQType`. `$from`
/// maps the device value (`$v: i32`) to the property.
macro_rules! eq_fetchable {
    ($ty:ty, $eq:expr, |$v:ident| $from:expr) => {
        impl Fetchable for $ty {
            type Operation = GetEQOperation;

            fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
                rendering_control::get_eq($eq)
                    .build()
                    .map_err(|e| build_error("GetEQ", e))
            }

            fn from_response(response: GetEQResponse) -> Self {
                let $v = response.current_value;
                $from
            }
        }
    };
}

/// `Fetchable` and `Settable` for a home theater setting stored as one
/// `EQType`. `$to` maps the property (`$p: &Self`) back to the device value.
macro_rules! eq_property {
    ($ty:ty, $eq:expr, |$v:ident| $from:expr, |$p:ident| $to:expr) => {
        eq_fetchable!($ty, $eq, |$v| $from);

        impl Settable for $ty {
            type Operation = SetEQOperation;

            fn build_set_operation(
                &self,
            ) -> Result<ComposableOperation<Self::Operation>, SdkError> {
                let $p = self;
                Ok(rendering_control::set_eq($eq, $to).build()?)
            }
        }
    };
}

eq_property!(SubEnabled, EqType::SubEnable, |v| SubEnabled(v != 0), |p| {
    i32::from(p.0)
});
eq_property!(
    SubLevel,
    EqType::SubGain,
    |v| SubLevel::new(clamp_i8(v)),
    |p| i32::from(p.0)
);
eq_property!(
    SurroundEnabled,
    EqType::SurroundEnable,
    |v| SurroundEnabled(v != 0),
    |p| i32::from(p.0)
);
eq_property!(
    SurroundLevel,
    EqType::SurroundLevel,
    |v| SurroundLevel::new(clamp_i8(v)),
    |p| i32::from(p.0)
);
eq_property!(
    MusicSurroundLevel,
    EqType::MusicSurroundLevel,
    |v| MusicSurroundLevel::new(clamp_i8(v)),
    |p| i32::from(p.0)
);
// Only 0 and 1 are defined; treat any other non-zero value as full.
eq_property!(
    SurroundMode,
    EqType::SurroundMode,
    |v| SurroundMode::from_value(v).unwrap_or(SurroundMode::Full),
    |p| p.value()
);
eq_property!(NightMode, EqType::NightMode, |v| NightMode(v != 0), |p| {
    i32::from(p.0)
});
eq_property!(
    SpeechEnhancement,
    EqType::DialogLevel,
    |v| SpeechEnhancement::new(v.clamp(0, i32::from(u8::MAX)) as u8),
    |p| i32::from(p.0)
);
// Read-only: the Playbar and Amp refuse `SetEQ SpeechEnhanceEnabled` with 501.
eq_fetchable!(SpeechEnhanceEnabled, EqType::SpeechEnhanceEnabled, |v| {
    SpeechEnhanceEnabled(v != 0)
});
eq_property!(
    AudioDelay,
    EqType::AudioDelay,
    |v| AudioDelay::new(v.clamp(0, i32::from(u8::MAX)) as u8),
    |p| i32::from(p.0)
);
eq_property!(
    HeightChannelLevel,
    EqType::HeightChannelLevel,
    |v| HeightChannelLevel::new(clamp_i8(v)),
    |p| i32::from(p.0)
);

/// Narrow a device level to `i8`, saturating instead of wrapping.
fn clamp_i8(v: i32) -> i8 {
    v.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8
}

// ============================================================================
// FetchableWithContext implementations
// ============================================================================

fn get_zone_group_state() -> Result<ComposableOperation<GetZoneGroupStateOperation>, SdkError> {
    zone_group_topology::get_zone_group_state_operation()
        .build()
        .map_err(|e| build_error("GetZoneGroupState", e))
}

/// Parse a `GetZoneGroupState` response, logging (not failing) a bad one.
fn parse_zone_groups(
    response: &GetZoneGroupStateResponse,
    speaker_id: &SpeakerId,
) -> Option<Vec<ZoneGroupInfo>> {
    match zone_group_topology::parse_zone_group_state_xml(&response.zone_group_state) {
        Ok(groups) => Some(groups),
        Err(e) => {
            tracing::debug!(
                speaker = %speaker_id,
                error = %e,
                "could not parse zone group state"
            );
            tracing::trace!(xml = %response.zone_group_state, "unparsed zone group state");
            None
        }
    }
}

impl FetchableWithContext for GroupMembership {
    type Operation = GetZoneGroupStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        get_zone_group_state()
    }

    fn from_response_with_context(
        response: GetZoneGroupStateResponse,
        speaker_id: &SpeakerId,
    ) -> Option<Self> {
        let zone_groups = parse_zone_groups(&response, speaker_id)?;

        for group in &zone_groups {
            let is_member = group.members.iter().any(|m| m.uuid == speaker_id.as_str());
            if is_member {
                let is_coordinator = group.coordinator == speaker_id.as_str();
                return Some(GroupMembership::new(
                    GroupId::new(&group.id),
                    is_coordinator,
                ));
            }
        }

        None
    }
}

impl FetchableWithContext for Battery {
    type Operation = GetZoneGroupStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        get_zone_group_state()
    }

    fn from_response_with_context(
        response: GetZoneGroupStateResponse,
        speaker_id: &SpeakerId,
    ) -> Option<Self> {
        parse_zone_groups(&response, speaker_id)?
            .iter()
            .flat_map(|group| &group.members)
            .find(|member| member.uuid == speaker_id.as_str())
            .and_then(|member| Battery::from_more_info(&member.more_info))
    }
}

impl FetchableWithContext for RoomName {
    type Operation = GetZoneGroupStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        get_zone_group_state()
    }

    fn from_response_with_context(
        response: GetZoneGroupStateResponse,
        speaker_id: &SpeakerId,
    ) -> Option<Self> {
        parse_zone_groups(&response, speaker_id)?
            .iter()
            .flat_map(|group| &group.members)
            .find(|member| member.uuid == speaker_id.as_str())
            .map(|member| RoomName::new(&member.zone_name))
    }
}

impl FetchableWithContext for SoftwareVersion {
    type Operation = GetZoneGroupStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        get_zone_group_state()
    }

    fn from_response_with_context(
        response: GetZoneGroupStateResponse,
        speaker_id: &SpeakerId,
    ) -> Option<Self> {
        parse_zone_groups(&response, speaker_id)?
            .iter()
            .flat_map(|group| &group.members)
            .find(|member| member.uuid == speaker_id.as_str())
            .filter(|member| !member.software_version.is_empty())
            .map(|member| SoftwareVersion::new(&member.software_version))
    }
}

impl FetchableWithContext for BondedSet {
    type Operation = GetZoneGroupStateOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        get_zone_group_state()
    }

    fn from_response_with_context(
        response: GetZoneGroupStateResponse,
        speaker_id: &SpeakerId,
    ) -> Option<Self> {
        parse_zone_groups(&response, speaker_id)?
            .iter()
            .flat_map(|group| &group.members)
            .find(|member| member.uuid == speaker_id.as_str())
            .map(|member| {
                BondedSet::from_channel_maps(&member.ht_sat_chan_map_set, &member.channel_map_set)
            })
    }
}

// ============================================================================
// Event-only properties (no dedicated UPnP Get operation)
// ============================================================================
//
// GroupVolumeChangeable, ValidPlayModes, NextTrack, AlarmRunning,
// SnoozeRunning, MicEnabled, OpticalConnected and LineInConnected have no
// fetch(): no Sonos UPnP action returns GroupVolumeChangeable,
// CurrentValidPlayModes, NextTrackURI (GetMediaInfo's NextURI is
// NextAVTransportURI), AlarmRunning, SnoozeRunning, MicEnabled,
// TOSLinkConnected or LineInConnected, so their values come only from
// GroupRenderingControl, AVTransport, DeviceProperties, HTControl and AudioIn
// events. (GetRunningAlarmProperties fails with UPnP error 800 when no alarm
// runs rather than saying so.)
//
// SoftwareUpdate has no fetch() either: the only action that returns
// AvailableSoftwareUpdate, CheckForUpdate, asks Sonos to check for updates,
// and the SDK makes no such request. It comes only from ZoneGroupTopology
// events.
//
// All other properties have fetch() via Fetchable, FetchableWithContext,
// GroupFetchable or a concrete impl.

// ============================================================================
// Type aliases
// ============================================================================

/// Handle for speaker volume (0-100)
pub type VolumeHandle = PropertyHandle<Volume>;

/// Handle for playback state (Playing/Paused/Stopped)
pub type PlaybackStateHandle = PropertyHandle<PlaybackState>;

/// Handle for whether the transport is OK or the last playback attempt failed
pub type TransportStatusHandle = PropertyHandle<TransportStatus>;

/// Handle for whether an alarm is playing on the group (event-only)
pub type AlarmRunningHandle = PropertyHandle<AlarmRunning>;

/// Handle for whether the running alarm is snoozed (event-only)
pub type SnoozeRunningHandle = PropertyHandle<SnoozeRunning>;

/// Handle for mute state
pub type MuteHandle = PropertyHandle<Mute>;

/// Handle for bass EQ setting (-10 to +10)
pub type BassHandle = PropertyHandle<Bass>;

/// Handle for treble EQ setting (-10 to +10)
pub type TrebleHandle = PropertyHandle<Treble>;

/// Handle for loudness compensation setting
pub type LoudnessHandle = PropertyHandle<Loudness>;

/// Handle for whether the line-out is fixed (volume changes ignored). Read-only
pub type OutputFixedHandle = PropertyHandle<OutputFixed>;

/// Handle for whether the speaker applies its Trueplay tuning
pub type TrueplayHandle = PropertyHandle<Trueplay>;

/// Handle for whether the speaker holds a Trueplay calibration. Read-only
pub type TrueplayAvailableHandle = PropertyHandle<TrueplayAvailable>;

/// Handle for left/right balance (the LF and RF channel volumes)
pub type BalanceHandle = PropertyHandle<Balance>;

/// Handle for current playback position
pub type PositionHandle = PropertyHandle<Position>;

/// Handle for current track information
pub type CurrentTrackHandle = PropertyHandle<CurrentTrack>;

/// Handle for group membership information
pub type GroupMembershipHandle = PropertyHandle<GroupMembership>;

/// Handle for battery state (Roam, Move; never set on other speakers)
pub type BatteryHandle = PropertyHandle<Battery>;

/// Handle for the room name, which follows a rename in the Sonos app
pub type RoomNameHandle = PropertyHandle<RoomName>;

/// Handle for the firmware version, which changes after a firmware update
pub type SoftwareVersionHandle = PropertyHandle<SoftwareVersion>;

/// Handle for the bonded set (stereo pair, home theater) a speaker belongs to
pub type BondedSetHandle = PropertyHandle<BondedSet>;

/// Handle for the status light (fetched after every DeviceProperties event)
pub type StatusLightHandle = PropertyHandle<StatusLight>;

/// Handle for the physical button lock (fetched after every DeviceProperties event)
pub type ButtonLockHandle = PropertyHandle<ButtonLock>;

/// Handle for whether the microphone is on (read-only, event-only, no fetch)
pub type MicEnabledHandle = PropertyHandle<MicEnabled>;

/// Handle for whether an optical cable is plugged in (home-theater speakers;
/// read-only, event-only, no fetch)
pub type OpticalConnectedHandle = PropertyHandle<OpticalConnected>;

/// Handle for the IR repeater mode (home-theater speakers)
pub type IrRepeaterHandle = PropertyHandle<IrRepeater>;

/// Handle for whether the status light acknowledges remote commands
/// (home-theater speakers; not evented, so `watch()` does not see a change
/// made by another app)
pub type LedFeedbackHandle = PropertyHandle<LedFeedback>;

/// Handle for whether a cable is plugged into the line-in jack (line-in
/// speakers; read-only, event-only, no fetch)
pub type LineInConnectedHandle = PropertyHandle<LineInConnected>;

/// Handle for the line-in input level (line-in speakers; read-only)
pub type LineInLevelHandle = PropertyHandle<LineInLevel>;

/// Handle for play mode (repeat / shuffle)
pub type PlayModeHandle = PropertyHandle<PlayMode>;

/// Handle for crossfade mode
pub type CrossfadeModeHandle = PropertyHandle<CrossfadeMode>;

/// Handle for sleep timer state (fetched whenever an event says it changed)
pub type SleepTimerHandle = PropertyHandle<SleepTimer>;

/// Handle for the transport actions the current source allows
pub type TransportActionsHandle = PropertyHandle<TransportActions>;

/// Handle for what the group plays from: the transport URI and the source's name
pub type MediaSourceHandle = PropertyHandle<MediaSource>;

/// Handle for the play modes the current source allows (event-only, no fetch)
pub type ValidPlayModesHandle = PropertyHandle<ValidPlayModes>;

/// Handle for the track that plays after the current one (event-only, no fetch)
pub type NextTrackHandle = PropertyHandle<NextTrack>;

/// Handle for the group's track number and track count
pub type QueuePositionHandle = PropertyHandle<QueuePosition>;

/// Handle for the group's queue
pub type QueueHandle = PropertyHandle<Queue>;

/// Handle for the household's alarms, from [`crate::SonosSystem::alarms`]
pub type AlarmsHandle = PropertyHandle<Alarms>;

/// Handle for the household's Sonos favorites, from
/// [`crate::SonosSystem::favorites`]
pub type FavoritesHandle = PropertyHandle<Favorites>;

/// Handle for the household's Sonos playlists, from
/// [`crate::SonosSystem::playlists`]
pub type PlaylistsHandle = PropertyHandle<Playlists>;

/// Handle for the firmware update the household is offered, from
/// [`crate::SonosSystem::software_update`] (event-only, no fetch)
pub type SoftwareUpdateHandle = PropertyHandle<SoftwareUpdate>;

/// Handle for whether the bonded sub plays
pub type SubEnabledHandle = PropertyHandle<SubEnabled>;

/// Handle for the sub level (-15 to +15)
pub type SubLevelHandle = PropertyHandle<SubLevel>;

/// Handle for whether the bonded surrounds play
pub type SurroundEnabledHandle = PropertyHandle<SurroundEnabled>;

/// Handle for the TV surround level (-15 to +15)
pub type SurroundLevelHandle = PropertyHandle<SurroundLevel>;

/// Handle for the music surround level (-15 to +15)
pub type MusicSurroundLevelHandle = PropertyHandle<MusicSurroundLevel>;

/// Handle for how the surrounds play music (ambient or full)
pub type SurroundModeHandle = PropertyHandle<SurroundMode>;

/// Handle for night mode
pub type NightModeHandle = PropertyHandle<NightMode>;

/// Handle for the speech enhancement level (0 off to 4)
pub type SpeechEnhancementHandle = PropertyHandle<SpeechEnhancement>;

/// Handle for the separate speech enhancement switch of newer soundbars
pub type SpeechEnhanceEnabledHandle = PropertyHandle<SpeechEnhanceEnabled>;

/// Handle for audio delay (lip sync, 0 to 5)
pub type AudioDelayHandle = PropertyHandle<AudioDelay>;

/// Handle for the height (Atmos) channel level (-10 to +10)
pub type HeightChannelLevelHandle = PropertyHandle<HeightChannelLevel>;

// ============================================================================
// Group Property Handles
// ============================================================================

/// Shared context for all property handles on a group
///
/// Analogous to `SpeakerContext` but scoped to a group. Operations are
/// executed against the group's coordinator speaker.
#[derive(Clone)]
pub struct GroupContext {
    pub(crate) group_id: GroupId,
    pub(crate) coordinator_id: SpeakerId,
    pub(crate) coordinator_ip: IpAddr,
    pub(crate) state_manager: Arc<StateManager>,
    pub(crate) api_client: SonosClient,
}

impl GroupContext {
    /// Create a new GroupContext
    pub fn new(
        group_id: GroupId,
        coordinator_id: SpeakerId,
        coordinator_ip: IpAddr,
        state_manager: Arc<StateManager>,
        api_client: SonosClient,
    ) -> Arc<Self> {
        Arc::new(Self {
            group_id,
            coordinator_id,
            coordinator_ip,
            state_manager,
            api_client,
        })
    }

    /// The group's coordinator now and its IP, or the one this context was
    /// made with when the store does not know the group.
    pub(crate) fn current_coordinator(&self) -> (SpeakerId, IpAddr) {
        self.state_manager
            .get_group(&self.group_id)
            .and_then(|group| {
                let ip = self.state_manager.get_speaker_ip(&group.coordinator_id)?;
                Some((group.coordinator_id, ip))
            })
            .unwrap_or_else(|| (self.coordinator_id.clone(), self.coordinator_ip))
    }

    /// Whether the store knows the topology but no longer has this group:
    /// its id was dissolved by a regroup, so nothing will write its values.
    fn is_gone(&self) -> bool {
        self.state_manager.group_count() > 0
            && self.state_manager.get_group(&self.group_id).is_none()
    }
}

/// Generic property handle for group-scoped properties
///
/// Provides the same get/fetch/watch pattern as `PropertyHandle`,
/// but reads from the group property store and executes API calls against
/// the group's coordinator.
#[derive(Clone)]
pub struct GroupPropertyHandle<P: SonosProperty> {
    context: Arc<GroupContext>,
    _phantom: PhantomData<P>,
}

impl<P: SonosProperty> GroupPropertyHandle<P> {
    /// Create a new GroupPropertyHandle from a shared GroupContext
    pub fn new(context: Arc<GroupContext>) -> Self {
        Self {
            context,
            _phantom: PhantomData,
        }
    }

    /// Get cached group property value (sync, instant, no network call)
    #[must_use = "returns the cached property value"]
    pub fn get(&self) -> Option<P> {
        self.context
            .state_manager
            .get_group_property::<P>(&self.context.group_id)
    }

    /// Start watching this group property for changes (sync)
    ///
    /// Returns a [`WatchHandle`] scoped to the group coordinator.
    /// Hold the handle to keep the subscription alive.
    ///
    /// Like [`PropertyHandle::watch`], this does no network I/O and does not
    /// wait for a value: the handle reads `None` until the first update lands.
    /// Use [`Self::watch_or_fetch`] to seed it.
    ///
    /// The watch follows the group, not the speaker that coordinated it when
    /// this handle was made: when coordination moves to another member (a
    /// delegation, or the coordinator leaving a group that carries on under
    /// the same id), the subscription and the `ChangeEvent`s move to the new
    /// coordinator.
    ///
    /// # Errors
    ///
    /// [`SdkError::InvalidOperation`] when the group no longer exists: a
    /// regroup dissolved its id, so nothing would ever update it. Take a new
    /// [`Group`](crate::Group) from [`SonosSystem`](crate::SonosSystem).
    pub fn watch(&self) -> Result<WatchHandle<P>, SdkError> {
        if self.context.is_gone() {
            return Err(SdkError::InvalidOperation(format!(
                "group {} no longer exists; get a new Group from the system",
                self.context.group_id
            )));
        }

        // Trigger lazy event manager init if needed
        if self.context.state_manager.event_manager().is_none() {
            if let Some(init) = self.context.state_manager.event_init() {
                tracing::debug!(
                    "Event manager not initialized, triggering lazy init for group {:?} on {}",
                    P::SERVICE,
                    self.context.group_id.as_str()
                );
                init();
            } else {
                tracing::debug!(
                    "No event_init closure available (test mode?) for group {}",
                    self.context.group_id.as_str()
                );
            }
        }

        let (coordinator_id, coordinator_ip) = self.context.current_coordinator();
        let (mode, cleanup) = if self.context.state_manager.event_manager().is_some() {
            // The state layer moves the lease, and the coordinator's watched
            // pair, whenever the topology names another coordinator.
            match self.context.state_manager.acquire_group_watch(
                &self.context.group_id,
                (&coordinator_id, coordinator_ip),
                P::KEY,
                P::SERVICE,
            ) {
                Ok(watch) => (
                    WatchMode::Events,
                    WatchCleanup::Coordinator(Arc::new(watch)),
                ),
                Err(e) => {
                    if first_subscribe_failure() {
                        tracing::warn!(
                            group = %self.context.group_id,
                            coordinator = %coordinator_id,
                            service = ?P::SERVICE,
                            property = P::KEY,
                            error = %e,
                            "could not subscribe to speaker events; watched values will not update live"
                        );
                    } else {
                        tracing::debug!(
                            group = %self.context.group_id,
                            coordinator = %coordinator_id,
                            service = ?P::SERVICE,
                            property = P::KEY,
                            error = %e,
                            "could not subscribe to group events, falling back to polling"
                        );
                    }
                    self.context
                        .state_manager
                        .register_watch(&coordinator_id, P::KEY);
                    (
                        WatchMode::Polling,
                        WatchCleanup::CacheOnly(CacheOnlyGuard {
                            state_manager: Arc::clone(&self.context.state_manager),
                            speaker_id: coordinator_id.clone(),
                            property_key: P::KEY,
                        }),
                    )
                }
            }
        } else {
            self.context
                .state_manager
                .register_watch(&coordinator_id, P::KEY);
            (
                WatchMode::CacheOnly,
                WatchCleanup::CacheOnly(CacheOnlyGuard {
                    state_manager: Arc::clone(&self.context.state_manager),
                    speaker_id: coordinator_id.clone(),
                    property_key: P::KEY,
                }),
            )
        };

        // Live read against the group store — see the speaker `watch()` above.
        let context = Arc::clone(&self.context);
        Ok(WatchHandle {
            read: Box::new(move || {
                context
                    .state_manager
                    .get_group_property::<P>(&context.group_id)
            }),
            mode: match &cleanup {
                WatchCleanup::Coordinator(watch) => {
                    let watch = Arc::clone(watch);
                    mode_reader(
                        mode,
                        &self.context.state_manager,
                        move || watch.target().map(|(_, ip)| ip),
                        P::SERVICE,
                    )
                }
                _ => mode_reader(
                    mode,
                    &self.context.state_manager,
                    move || Some(coordinator_ip),
                    P::SERVICE,
                ),
            },
            _cleanup: cleanup,
        })
    }

    /// Check if this group property is currently being watched
    ///
    /// Asks about the group's coordinator now, where its events are emitted.
    #[must_use = "returns whether the property is being watched"]
    pub fn is_watched(&self) -> bool {
        let (coordinator_id, _) = self.context.current_coordinator();
        self.context
            .state_manager
            .is_watched(&coordinator_id, P::KEY)
    }

    /// Get the group ID this handle is associated with
    pub fn group_id(&self) -> &GroupId {
        &self.context.group_id
    }
}

/// Trait for group properties that can be fetched from the coordinator
pub trait GroupFetchable: SonosProperty {
    /// The UPnP operation type used to fetch this property
    type Operation: UPnPOperation;

    /// Build the operation to fetch this property
    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError>;

    /// Convert the operation response to the property value
    fn from_response(response: <Self::Operation as UPnPOperation>::Response) -> Self;
}

/// Trait for group properties that can be written through the coordinator
///
/// The group counterpart of [`Settable`], as [`GroupFetchable`] is of
/// [`Fetchable`]. Implementing it gives [`GroupPropertyHandle::set`].
pub trait GroupSettable: SonosProperty {
    /// The UPnP operation type used to write this property
    type Operation: UPnPOperation;

    /// Build the operation that writes `self` to the group coordinator
    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError>;
}

impl<P: GroupSettable> GroupPropertyHandle<P> {
    /// Write a new value through the group's coordinator now + update group cache (sync)
    ///
    /// Same contract as [`PropertyHandle::set`]: the cache is updated only on
    /// success, and watchers see a [`ChangeSource::LocalAction`] event.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// group.volume.set(GroupVolume::new(40))?;
    /// group.mute.set(GroupMute::new(false))?;
    /// ```
    pub fn set(&self, value: P) -> Result<(), SdkError> {
        let operation = value.build_set_operation()?;
        self.context
            .api_client
            .execute_enhanced(&self.context.current_coordinator().1.to_string(), operation)
            .map_err(SdkError::ApiError)?;
        self.context
            .state_manager
            .set_group_property(&self.context.group_id, value);
        Ok(())
    }
}

impl<P: GroupFetchable> GroupPropertyHandle<P> {
    /// Watch with lazy fetch: subscribes to events, and if the cache is empty,
    /// performs a one-time fetch from the coordinator to seed the value.
    pub fn watch_or_fetch(&self) -> Result<WatchHandle<P>, SdkError> {
        let wh = self.watch()?;
        if !wh.has_value() {
            // See `PropertyHandle::watch_or_fetch` — the fetch lands in the store
            // the handle reads from, so no patching is needed.
            if let Err(e) = self.fetch() {
                tracing::debug!(
                    group = %self.context.group_id,
                    coordinator = %self.context.current_coordinator().0,
                    property = P::KEY,
                    error = %e,
                    "watch_or_fetch: initial group fetch failed"
                );
            }
        }
        Ok(wh)
    }

    /// Fetch fresh value from the group's coordinator now + update group cache (sync)
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<P, SdkError> {
        let operation = P::build_operation()?;

        // Stamped before the request — see `Fetchable::fetch`.
        let observed_at = Instant::now();

        let response = self
            .context
            .api_client
            .execute_enhanced(&self.context.current_coordinator().1.to_string(), operation)
            .map_err(SdkError::ApiError)?;

        let property_value = P::from_response(response);

        self.context.state_manager.set_group_property_stamped(
            &self.context.group_id,
            property_value.clone(),
            WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
        );

        Ok(property_value)
    }
}

// ============================================================================
// GroupFetchable implementations
// ============================================================================

impl GroupFetchable for GroupVolume {
    type Operation = GetGroupVolumeOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        group_rendering_control::get_group_volume()
            .build()
            .map_err(|e| build_error("GetGroupVolume", e))
    }

    fn from_response(response: GetGroupVolumeResponse) -> Self {
        GroupVolume::new(response.current_volume)
    }
}

impl GroupFetchable for GroupMute {
    type Operation = GetGroupMuteOperation;

    fn build_operation() -> Result<ComposableOperation<Self::Operation>, SdkError> {
        group_rendering_control::get_group_mute()
            .build()
            .map_err(|e| build_error("GetGroupMute", e))
    }

    fn from_response(response: GetGroupMuteResponse) -> Self {
        GroupMute::new(response.current_mute)
    }
}

impl GroupPropertyHandle<GroupName> {
    /// Fetch the group's name from the zone group topology + update group cache (sync)
    ///
    /// # Errors
    ///
    /// [`SdkError::FetchFailed`] when the topology no longer lists this group:
    /// a regroup dissolved its id.
    #[must_use = "returns the fetched value from the device"]
    pub fn fetch(&self) -> Result<GroupName, SdkError> {
        let operation = get_zone_group_state()?;
        let (coordinator_id, coordinator_ip) = self.context.current_coordinator();

        // Stamped before the request — see `Fetchable::fetch`.
        let observed_at = Instant::now();

        let response = self
            .context
            .api_client
            .execute_enhanced(&coordinator_ip.to_string(), operation)
            .map_err(SdkError::ApiError)?;
        let name = parse_zone_groups(&response, &coordinator_id)
            .and_then(|groups| {
                let group = groups
                    .iter()
                    .find(|group| group.id == self.context.group_id.as_str())?;
                GroupName::from_zone_group(group)
            })
            .ok_or_else(|| {
                SdkError::FetchFailed(format!(
                    "Group {} not found in topology response",
                    self.context.group_id
                ))
            })?;

        self.context.state_manager.set_group_property_stamped(
            &self.context.group_id,
            name.clone(),
            WriteStamp::observed_at(ChangeSource::Fetch, observed_at),
        );
        Ok(name)
    }
}

// ============================================================================
// GroupSettable implementations
// ============================================================================

impl GroupSettable for GroupVolume {
    type Operation = SetGroupVolumeOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(group_rendering_control::set_group_volume(self.0).build()?)
    }
}

impl GroupSettable for GroupMute {
    type Operation = SetGroupMuteOperation;

    fn build_set_operation(&self) -> Result<ComposableOperation<Self::Operation>, SdkError> {
        Ok(group_rendering_control::set_group_mute(self.0).build()?)
    }
}

// ============================================================================
// Group type aliases
// ============================================================================

/// Handle for group volume (0-100)
pub type GroupVolumeHandle = GroupPropertyHandle<GroupVolume>;

/// Handle for group mute state
pub type GroupMuteHandle = GroupPropertyHandle<GroupMute>;

/// Handle for group volume changeable flag (event-only, no fetch)
pub type GroupVolumeChangeableHandle = GroupPropertyHandle<GroupVolumeChangeable>;

/// Handle for the group's name (`"Bedroom + 3"`)
pub type GroupNameHandle = GroupPropertyHandle<GroupName>;

#[cfg(test)]
mod tests {
    use super::*;
    use sonos_discovery::Device;
    use sonos_state::{ChargingState, Property};

    fn create_test_state_manager() -> Arc<StateManager> {
        let manager = StateManager::new();
        let devices = vec![Device {
            id: "RINCON_TEST123".to_string(),
            name: "Test Speaker".to_string(),
            room_name: "Test Room".to_string(),
            ip_address: "192.168.1.100".to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        }];
        manager.add_devices(devices).unwrap();
        Arc::new(manager)
    }

    fn create_test_context(state_manager: Arc<StateManager>) -> Arc<SpeakerContext> {
        SpeakerContext::new(
            SpeakerId::new("RINCON_TEST123"),
            "192.168.1.100".parse().unwrap(),
            state_manager,
            SonosClient::new(),
        )
    }

    #[test]
    fn test_property_handle_creation() {
        let state_manager = create_test_state_manager();
        let context = create_test_context(state_manager);
        let speaker_ip: IpAddr = "192.168.1.100".parse().unwrap();

        let handle: VolumeHandle = PropertyHandle::new(context);

        assert_eq!(handle.speaker_id().as_str(), "RINCON_TEST123");
        assert_eq!(handle.speaker_ip(), speaker_ip);
    }

    /// Events never carry a sleep timer's remaining time, and a watch can start
    /// long after the event that last moved it, so it starts from a fetch.
    #[test]
    fn test_watch_fetches_a_value_events_do_not_carry() {
        let state_manager = create_test_state_manager();
        let (tx, rx) = std::sync::mpsc::channel();
        state_manager.set_refresh(Arc::new(move |_: &SpeakerId, key: &'static str| {
            let _ = tx.send(key);
        }));
        let context = create_test_context(state_manager);

        let _volume = PropertyHandle::<Volume>::new(Arc::clone(&context)).watch();
        let _timer = PropertyHandle::<SleepTimer>::new(context).watch();

        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![SleepTimer::KEY]);
    }

    #[test]
    fn test_get_returns_none_initially() {
        let state_manager = create_test_state_manager();
        let context = create_test_context(state_manager);

        let handle: VolumeHandle = PropertyHandle::new(context);

        assert!(handle.get().is_none());
    }

    #[test]
    fn test_get_returns_cached_value() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");

        state_manager.set_property(&speaker_id, Volume::new(75));

        let context = create_test_context(Arc::clone(&state_manager));
        let handle: VolumeHandle = PropertyHandle::new(context);

        assert_eq!(handle.get(), Some(Volume::new(75)));
    }

    #[test]
    fn test_watch_registers_property() {
        let state_manager = create_test_state_manager();
        let context = create_test_context(Arc::clone(&state_manager));

        let handle: VolumeHandle = PropertyHandle::new(context);

        assert!(!handle.is_watched());
        let _wh = handle.watch().unwrap();
        assert!(handle.is_watched());
    }

    #[test]
    fn test_drop_watch_handle_unregisters_property() {
        let state_manager = create_test_state_manager();
        let context = create_test_context(Arc::clone(&state_manager));

        let handle: VolumeHandle = PropertyHandle::new(context);

        let wh = handle.watch().unwrap();
        assert!(handle.is_watched());

        drop(wh);
        assert!(!handle.is_watched());
    }

    /// Dropping one `WatchHandle` must not silence a sibling property.
    ///
    /// Volume and Mute both belong to RenderingControl, so they shared a
    /// subscription and shared one `(ip, service)` ref count. With a set-valued
    /// watched map the *first* drop removed the only entry, so the surviving
    /// handle went silent while the caller still held it — `is_watched()` said
    /// `false` and `system.iter()` stopped reporting the property.
    ///
    /// Overlapping holds no longer come from re-watching per frame (handles read
    /// live now, so nothing needs to), but they still arise wherever two
    /// independent watchers want the same property — which is the case this
    /// guards.
    ///
    /// Asserts delivery, not just the flag: a watch that is "registered" but no
    /// longer emits is the failure users would actually see.
    #[test]
    fn test_dropping_one_of_two_handles_keeps_property_emitting() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");
        let context = create_test_context(Arc::clone(&state_manager));

        let volume: VolumeHandle = PropertyHandle::new(Arc::clone(&context));
        let mute: MuteHandle = PropertyHandle::new(context);

        let first = volume.watch().unwrap();
        let second = volume.watch().unwrap();
        // A sibling property of the same service, held once.
        let _mute_watch = mute.watch().unwrap();
        assert!(volume.is_watched());
        assert!(mute.is_watched());

        drop(first);

        assert!(
            volume.is_watched(),
            "one of two Volume handles dropped — the property must stay watched"
        );
        assert!(
            mute.is_watched(),
            "releasing a Volume handle must not disturb its RenderingControl sibling"
        );

        // The surviving handle must still receive events, not merely be flagged.
        // Subscribe first: an iterator receives events emitted after it exists,
        // not a replay of everything since the manager was built.
        let iter = state_manager.iter();
        state_manager.set_property(&speaker_id, Volume::new(11));
        state_manager.set_property(&speaker_id, Mute::new(true));

        let first_event = iter
            .recv_timeout(std::time::Duration::from_millis(100))
            .expect("Volume is still held by `second` and must still emit");
        assert_eq!(first_event.property_key(), Volume::KEY);
        let second_event = iter
            .recv_timeout(std::time::Duration::from_millis(100))
            .expect("Mute is still held and must still emit");
        assert_eq!(second_event.property_key(), Mute::KEY);

        // Last holder goes away: now it really stops.
        drop(second);
        assert!(!volume.is_watched());
        state_manager.set_property(&speaker_id, Volume::new(22));
        assert!(
            iter.recv_timeout(std::time::Duration::from_millis(50))
                .is_none(),
            "with every Volume handle dropped the property must stop emitting"
        );
    }

    /// A watcher reading through the SDK sees the value on the event, and sees
    /// it attributed to the write that caused it.
    ///
    /// Covers the SDK re-export boundary: `ChangeEvent.change` / `.source` must
    /// be reachable and correct from `sonos_sdk`, not just inside `sonos-state`.
    #[test]
    fn test_sdk_change_event_carries_value_and_source() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");

        let context = create_test_context(Arc::clone(&state_manager));
        let handle: VolumeHandle = PropertyHandle::new(context);
        let _wh = handle.watch().unwrap();

        let iter = state_manager.iter();
        state_manager.set_property(&speaker_id, Volume::new(37));

        let event = iter
            .recv_timeout(std::time::Duration::from_millis(100))
            .expect("a watched property write must emit");

        assert!(
            matches!(
                event.change,
                sonos_state::PropertyChange::Volume(Volume(37))
            ),
            "the event must carry the written value, got {:?}",
            event.change
        );
        assert_eq!(
            event.source,
            ChangeSource::LocalAction,
            "`set_property` is a local write, not a device report"
        );
    }

    /// A handle acquired *before* a change reports the new value afterwards,
    /// with no re-`watch()`.
    ///
    /// This is the defect PR-11b exists to fix: `WatchHandle` used to capture
    /// `self.get()` into a field at construction, so a handle held across a whole
    /// render loop kept reporting whatever the store happened to hold at the
    /// instant `watch()` ran. The only workaround was to re-acquire a handle
    /// every frame — which the docs recommended, and which is what made the
    /// refcount bug in PR #93 reachable in the first place.
    ///
    /// Asserts the *sequence*, not just the endpoint: two successive writes must
    /// both be visible through the one handle, so a fix that merely refreshed
    /// once cannot pass.
    #[test]
    fn test_handle_held_across_change_reports_new_value() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");

        state_manager.set_property(&speaker_id, Volume::new(10));

        let context = create_test_context(Arc::clone(&state_manager));
        let handle: VolumeHandle = PropertyHandle::new(context);

        // Acquired once, before either change, and never re-acquired.
        let wh = handle.watch().unwrap();
        assert_eq!(wh.value(), Some(Volume::new(10)));

        state_manager.set_property(&speaker_id, Volume::new(42));
        assert_eq!(
            wh.value(),
            Some(Volume::new(42)),
            "the handle froze its value at creation — a held handle must read live"
        );

        state_manager.set_property(&speaker_id, Volume::new(43));
        assert_eq!(
            wh.value(),
            Some(Volume::new(43)),
            "the handle must keep tracking, not refresh once"
        );
    }

    /// `has_value()` is a live read too: a handle acquired on an empty store must
    /// start reporting a value once one arrives, without being re-acquired.
    ///
    /// Separate from the test above because the `None → Some` transition is the
    /// case a snapshot gets *most* wrong — a handle acquired before the first
    /// event stayed permanently empty, so a dashboard that watched at startup
    /// rendered "—" forever.
    #[test]
    fn test_handle_acquired_before_first_value_becomes_populated() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");

        let context = create_test_context(Arc::clone(&state_manager));
        let handle: VolumeHandle = PropertyHandle::new(context);

        let wh = handle.watch().unwrap();
        assert!(!wh.has_value(), "nothing has been observed yet");
        assert_eq!(wh.value(), None);

        state_manager.set_property(&speaker_id, Volume::new(7));

        assert!(
            wh.has_value(),
            "has_value() froze at creation — it must reflect the store"
        );
        assert_eq!(wh.value(), Some(Volume::new(7)));
    }

    /// Every handle on the same property sees the update, and dropping one
    /// leaves the survivors both *live* and *receiving*.
    ///
    /// Combines the multi-handle and drop-a-sibling cases deliberately: the
    /// interesting failure is the interaction — a live read that works only while
    /// no handle has been dropped would pass them separately. Guards PR #93's
    /// refcount fix (delivery through `iter()`) alongside the new live read.
    #[test]
    fn test_all_handles_see_update_and_survive_a_sibling_drop() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");
        let context = create_test_context(Arc::clone(&state_manager));

        let handle: VolumeHandle = PropertyHandle::new(Arc::clone(&context));

        let first = handle.watch().unwrap();
        let second = handle.watch().unwrap();
        let third = handle.watch().unwrap();

        let iter = state_manager.iter();
        state_manager.set_property(&speaker_id, Volume::new(31));

        // All three read the same new value.
        assert_eq!(first.value(), Some(Volume::new(31)));
        assert_eq!(second.value(), Some(Volume::new(31)));
        assert_eq!(third.value(), Some(Volume::new(31)));
        assert!(iter
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_some());

        drop(first);
        assert!(handle.is_watched(), "two handles still hold the property");

        // Survivors keep reading live *and* keep receiving.
        state_manager.set_property(&speaker_id, Volume::new(32));
        assert_eq!(
            second.value(),
            Some(Volume::new(32)),
            "a sibling handle dropping must not freeze the survivors"
        );
        assert_eq!(third.value(), Some(Volume::new(32)));
        assert!(
            iter.recv_timeout(std::time::Duration::from_millis(100))
                .is_some(),
            "the property is still held and must still emit"
        );

        drop(second);
        state_manager.set_property(&speaker_id, Volume::new(33));
        assert_eq!(
            third.value(),
            Some(Volume::new(33)),
            "the last handle must still read live"
        );
    }

    /// Reading through a handle whose value has become unreachable yields `None`,
    /// not a stale value resurrected from the handle's own memory.
    ///
    /// The edge case the live-read design introduces. `PlaybackState` comes from
    /// `AVTransport`, a `PerCoordinator` service, so `get_property` resolves it
    /// through the speaker's *coordinator*. Regroup the speaker under a
    /// coordinator that holds no `PlaybackState` and the correct answer becomes
    /// "unknown" — a snapshot handle would confidently report the old
    /// coordinator's value instead.
    ///
    /// The two speaker IDs are written explicitly rather than taken from
    /// `with_speakers`' fixed `RINCON_{i:03}` pattern, so the assertion depends on
    /// the regrouping rather than on either ID's spelling.
    #[test]
    fn test_handle_reads_none_when_value_becomes_unreachable() {
        let manager = StateManager::new();
        manager
            .add_devices(vec![
                Device {
                    id: "RINCON_MEMBER".to_string(),
                    name: "Member".to_string(),
                    room_name: "Member".to_string(),
                    ip_address: "203.0.113.1".to_string(),
                    port: 1400,
                    model_name: "Sonos One".to_string(),
                },
                Device {
                    id: "RINCON_NEWCOORD".to_string(),
                    name: "New Coordinator".to_string(),
                    room_name: "New Coordinator".to_string(),
                    ip_address: "203.0.113.2".to_string(),
                    port: 1400,
                    model_name: "Sonos One".to_string(),
                },
            ])
            .unwrap();
        let state_manager = Arc::new(manager);

        let member = SpeakerId::new("RINCON_MEMBER");
        let new_coord = SpeakerId::new("RINCON_NEWCOORD");

        // The member is its own coordinator and knows it is playing.
        state_manager.set_property(&member, PlaybackState::Playing);

        let context = SpeakerContext::new(
            member.clone(),
            "203.0.113.1".parse().unwrap(),
            Arc::clone(&state_manager),
            SonosClient::new(),
        );
        let handle: PlaybackStateHandle = PropertyHandle::new(context);
        let wh = handle.watch().unwrap();
        assert_eq!(wh.value(), Some(PlaybackState::Playing));

        // Regroup: the member now follows a coordinator with no PlaybackState.
        state_manager.initialize(sonos_state::Topology {
            speakers: vec![],
            groups: vec![sonos_state::GroupInfo::new(
                GroupId::new("RINCON_NEWCOORD:1"),
                new_coord.clone(),
                vec![new_coord.clone(), member.clone()],
            )],
        });

        assert_eq!(
            wh.value(),
            None,
            "the coordinator holds no PlaybackState, so the answer is unknown — \
             a handle must not report the value it captured at creation"
        );

        // And it picks the new coordinator's value up when there is one.
        state_manager.set_property(&new_coord, PlaybackState::Paused);
        assert_eq!(wh.value(), Some(PlaybackState::Paused));
    }

    #[test]
    fn test_watch_returns_current_value() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");

        state_manager.set_property(&speaker_id, Volume::new(50));

        let context = create_test_context(Arc::clone(&state_manager));
        let handle: VolumeHandle = PropertyHandle::new(context);

        let wh = handle.watch().unwrap();
        assert_eq!(wh.value(), Some(Volume::new(50)));
        // No event manager configured, so should be CacheOnly mode
        assert_eq!(wh.mode(), WatchMode::CacheOnly);
    }

    /// A coordinator-owned watch subscribes on the speaker's coordinator and
    /// moves when the speaker joins or leaves a group, so `mode()` reports on
    /// the subscription it holds now, not the one `watch()` opened.
    #[cfg(feature = "test-support")]
    #[test]
    fn test_coordinator_owned_watch_follows_regrouping() {
        // TEST-NET-1, as in `test_mode_follows_delivery_source`.
        let (member_ip, coordinator_ip) = ("192.0.2.1", "192.0.2.2");
        let state_manager = StateManager::new();
        let device = |id: &str, ip: &str| Device {
            id: id.to_string(),
            name: id.to_string(),
            room_name: id.to_string(),
            ip_address: ip.to_string(),
            port: 1400,
            model_name: "Sonos One".to_string(),
        };
        state_manager
            .add_devices(vec![
                device("RINCON_MEMBER", member_ip),
                device("RINCON_COORD", coordinator_ip),
            ])
            .unwrap();
        let state_manager = Arc::new(state_manager);
        state_manager.start_events();
        let (member, coordinator) = (
            SpeakerId::new("RINCON_MEMBER"),
            SpeakerId::new("RINCON_COORD"),
        );
        let group =
            |coordinator_id: &SpeakerId, member_ids: Vec<SpeakerId>| sonos_state::Topology {
                speakers: vec![],
                groups: vec![sonos_state::GroupInfo::new(
                    GroupId::new(format!("{coordinator_id}:1")),
                    coordinator_id.clone(),
                    member_ids,
                )],
            };
        let polled_on = |ip: &str| {
            state_manager.record_test_delivery(ip.parse().unwrap(), PlaybackState::SERVICE, true);
        };

        let context = SpeakerContext::new(
            member.clone(),
            member_ip.parse().unwrap(),
            Arc::clone(&state_manager),
            SonosClient::new(),
        );
        let wh = PlaybackStateHandle::new(context).watch().unwrap();

        state_manager.initialize(group(
            &coordinator,
            vec![coordinator.clone(), member.clone()],
        ));
        polled_on(coordinator_ip);
        assert_eq!(wh.mode(), WatchMode::Polling, "joined: the coordinator's");

        state_manager.initialize(group(&member, vec![member.clone()]));
        assert_eq!(wh.mode(), WatchMode::Events);
        polled_on(member_ip);
        assert_eq!(wh.mode(), WatchMode::Polling, "left: its own again");
    }

    /// A group watch whose group a regroup dissolved holds no subscription,
    /// and nothing updates its values, so it reports `CacheOnly`.
    #[test]
    fn test_events_mode_without_a_subscription_reports_cache_only() {
        let state_manager = create_test_state_manager();
        let mode = mode_reader(
            WatchMode::Events,
            &state_manager,
            || None,
            GroupVolume::SERVICE,
        );
        assert_eq!(mode(), WatchMode::CacheOnly);
    }

    /// An `Events` handle reports `Polling` once an update for its subscription
    /// arrives by polling, and `Events` again after the next NOTIFY: `mode()` is a
    /// live read of the state layer's delivery record, not the mode `watch()`
    /// resolved.
    #[cfg(feature = "test-support")]
    #[test]
    fn test_mode_follows_delivery_source() {
        // TEST-NET-1: nothing answers there, so the worker's SUBSCRIBE and any
        // fallback poll fail and no real update can race the recorded ones. Not
        // loopback, where a sonos-events fake speaker might be listening on 1400.
        let ip: std::net::IpAddr = "192.0.2.1".parse().unwrap();
        let state_manager = StateManager::new();
        state_manager
            .add_devices(vec![Device {
                id: "RINCON_TEST123".to_string(),
                name: "Test Speaker".to_string(),
                room_name: "Test Room".to_string(),
                ip_address: ip.to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            }])
            .unwrap();
        let state_manager = Arc::new(state_manager);
        state_manager.start_events();
        let context = SpeakerContext::new(
            SpeakerId::new("RINCON_TEST123"),
            ip,
            Arc::clone(&state_manager),
            SonosClient::new(),
        );
        let handle: VolumeHandle = PropertyHandle::new(context);

        let wh = handle.watch().unwrap();
        assert_eq!(wh.mode(), WatchMode::Events);

        state_manager.record_test_delivery(ip, Volume::SERVICE, true);
        assert_eq!(wh.mode(), WatchMode::Polling);

        state_manager.record_test_delivery(ip, Volume::SERVICE, false);
        assert_eq!(wh.mode(), WatchMode::Events);
    }

    #[test]
    fn test_watch_handle_accessors() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");

        state_manager.set_property(&speaker_id, Volume::new(75));

        let context = create_test_context(Arc::clone(&state_manager));
        let handle: VolumeHandle = PropertyHandle::new(context);

        let wh = handle.watch().unwrap();
        assert!(wh.has_value());
        assert!(!wh.has_realtime_events());
        assert_eq!(wh.value().map(|v| v.value()), Some(75));
    }

    #[test]
    fn test_property_handle_clone() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");

        state_manager.set_property(&speaker_id, Volume::new(60));

        let context = create_test_context(Arc::clone(&state_manager));
        let handle: VolumeHandle = PropertyHandle::new(context);

        let cloned = handle.clone();

        assert_eq!(handle.get(), cloned.get());
        assert_eq!(handle.get(), Some(Volume::new(60)));
    }

    // ========================================================================
    // Group property handle tests
    // ========================================================================

    fn create_test_group_context(state_manager: Arc<StateManager>) -> Arc<GroupContext> {
        GroupContext::new(
            GroupId::new("RINCON_TEST123:1"),
            SpeakerId::new("RINCON_TEST123"),
            "192.168.1.100".parse().unwrap(),
            state_manager,
            SonosClient::new(),
        )
    }

    #[test]
    fn test_group_property_handle_get_returns_none_initially() {
        let state_manager = create_test_state_manager();
        let context = create_test_group_context(state_manager);

        let handle: GroupVolumeHandle = GroupPropertyHandle::new(context);

        assert!(handle.get().is_none());
    }

    #[test]
    fn test_group_property_handle_get_returns_cached_value() {
        let state_manager = create_test_state_manager();
        let group_id = GroupId::new("RINCON_TEST123:1");

        // Store a group property value
        state_manager.set_group_property(&group_id, GroupVolume::new(65));

        let context = create_test_group_context(Arc::clone(&state_manager));
        let handle: GroupVolumeHandle = GroupPropertyHandle::new(context);

        assert_eq!(handle.get(), Some(GroupVolume::new(65)));
    }

    #[test]
    fn test_group_property_handle_watch_and_drop() {
        let state_manager = create_test_state_manager();
        let context = create_test_group_context(Arc::clone(&state_manager));

        let handle: GroupVolumeHandle = GroupPropertyHandle::new(context);

        assert!(!handle.is_watched());
        let wh = handle.watch().unwrap();
        assert!(handle.is_watched());

        drop(wh);
        assert!(!handle.is_watched());
    }

    /// The group `watch()` is a second, independent construction site — it reads
    /// the *group* store rather than the speaker store, so the speaker tests above
    /// say nothing about it. Without this, reverting only the group site left the
    /// whole suite green.
    #[test]
    fn test_group_handle_held_across_change_reports_new_value() {
        let state_manager = create_test_state_manager();
        let group_id = GroupId::new("RINCON_TEST123:1");
        let context = create_test_group_context(Arc::clone(&state_manager));

        let handle: GroupVolumeHandle = GroupPropertyHandle::new(context);

        let wh = handle.watch().unwrap();
        assert!(!wh.has_value(), "the group store is empty at this point");

        state_manager.set_group_property(&group_id, GroupVolume::new(20));
        assert_eq!(
            wh.value(),
            Some(GroupVolume::new(20)),
            "a group handle must read the group store live, not a snapshot"
        );

        state_manager.set_group_property(&group_id, GroupVolume::new(21));
        assert_eq!(wh.value(), Some(GroupVolume::new(21)));
    }

    /// A handle whose group a regroup dissolved would watch a group nothing
    /// writes any more, so `watch()` says so instead of reading `None` forever.
    #[test]
    fn test_group_watch_refuses_a_group_that_is_gone() {
        let state_manager = create_test_state_manager();
        let handle: GroupVolumeHandle =
            GroupPropertyHandle::new(create_test_group_context(Arc::clone(&state_manager)));
        assert!(
            handle.watch().is_ok(),
            "no topology yet: nothing is known gone"
        );

        let speaker = SpeakerId::new("RINCON_TEST123");
        state_manager.initialize(sonos_state::Topology {
            speakers: vec![],
            groups: vec![sonos_state::GroupInfo::new(
                GroupId::new("RINCON_TEST123:2"),
                speaker.clone(),
                vec![speaker],
            )],
        });

        assert!(matches!(
            handle.watch(),
            Err(SdkError::InvalidOperation(message)) if message.contains("RINCON_TEST123:1")
        ));

        let current = GroupContext::new(
            GroupId::new("RINCON_TEST123:2"),
            SpeakerId::new("RINCON_TEST123"),
            "192.168.1.100".parse().unwrap(),
            Arc::clone(&state_manager),
            SonosClient::new(),
        );
        let current: GroupVolumeHandle = GroupPropertyHandle::new(current);
        assert!(
            current.watch().is_ok(),
            "a group the loaded topology has is not gone"
        );
    }

    /// A handle made before coordination moved acts on the coordinator the
    /// store names now, not the one in its snapshot.
    #[test]
    fn test_group_handle_follows_the_store_coordinator() {
        let state_manager = create_test_state_manager();
        let old = SpeakerId::new("RINCON_TEST123");
        let new = SpeakerId::new("RINCON_TEST456");
        let new_ip: IpAddr = "192.168.1.101".parse().unwrap();
        state_manager
            .add_devices(vec![Device {
                id: new.as_str().to_string(),
                name: "Second Speaker".to_string(),
                room_name: "Second Room".to_string(),
                ip_address: new_ip.to_string(),
                port: 1400,
                model_name: "Sonos One".to_string(),
            }])
            .unwrap();
        let context = create_test_group_context(Arc::clone(&state_manager));
        state_manager.initialize(sonos_state::Topology {
            speakers: vec![],
            groups: vec![sonos_state::GroupInfo::new(
                GroupId::new("RINCON_TEST123:1"),
                new.clone(),
                vec![new.clone(), old.clone()],
            )],
        });

        assert_eq!(context.current_coordinator(), (new.clone(), new_ip));

        let handle: GroupVolumeHandle = GroupPropertyHandle::new(context);
        let _watch = handle.watch().unwrap();
        assert!(state_manager.is_watched(&new, GroupVolume::KEY));
        assert!(!state_manager.is_watched(&old, GroupVolume::KEY));
        assert!(handle.is_watched());
    }

    #[test]
    fn test_group_property_handle_group_id() {
        let state_manager = create_test_state_manager();
        let context = create_test_group_context(state_manager);

        let handle: GroupVolumeHandle = GroupPropertyHandle::new(context);

        assert_eq!(handle.group_id().as_str(), "RINCON_TEST123:1");
    }

    #[test]
    fn test_group_mute_handle_accessible() {
        let state_manager = create_test_state_manager();
        let context = create_test_group_context(state_manager);

        let handle: GroupMuteHandle = GroupPropertyHandle::new(context);

        assert!(handle.get().is_none());
        assert_eq!(handle.group_id().as_str(), "RINCON_TEST123:1");
    }

    #[test]
    fn test_group_volume_changeable_handle_accessible() {
        let state_manager = create_test_state_manager();
        let context = create_test_group_context(state_manager);

        let handle: GroupVolumeChangeableHandle = GroupPropertyHandle::new(context);

        assert!(handle.get().is_none());
        assert_eq!(handle.group_id().as_str(), "RINCON_TEST123:1");
    }

    // ========================================================================
    // Trait implementation assertions
    // ========================================================================

    #[test]
    fn test_fetchable_impls_exist() {
        fn assert_fetchable<T: Fetchable>() {}
        assert_fetchable::<Volume>();
        assert_fetchable::<PlaybackState>();
        assert_fetchable::<Position>();
        assert_fetchable::<Mute>();
        assert_fetchable::<Bass>();
        assert_fetchable::<Treble>();
        assert_fetchable::<Loudness>();
        assert_fetchable::<OutputFixed>();
        assert_fetchable::<Trueplay>();
        assert_fetchable::<TrueplayAvailable>();
        assert_fetchable::<StatusLight>();
        assert_fetchable::<ButtonLock>();
        assert_fetchable::<IrRepeater>();
        assert_fetchable::<LedFeedback>();
        assert_fetchable::<LineInLevel>();
        assert_fetchable::<CurrentTrack>();
        assert_fetchable::<PlayMode>();
        assert_fetchable::<CrossfadeMode>();
        assert_fetchable::<SleepTimer>();
        assert_fetchable::<TransportActions>();
        assert_fetchable::<TransportStatus>();
        assert_fetchable::<MediaSource>();
    }

    #[test]
    fn test_media_source_from_response() {
        // The Roam's GetMediaInfo while Spotify Connect played, shortened.
        let response = GetMediaInfoResponse {
            nr_tracks: 1,
            media_duration: "NOT_IMPLEMENTED".to_string(),
            current_uri: "x-sonos-vli:RINCON_C43875CA135801400:2,spotify:f72f".to_string(),
            current_uri_meta_data:
                r#"<DIDL-Lite><item id="spotify"><dc:title>Spotify</dc:title></item></DIDL-Lite>"#
                    .to_string(),
            next_uri: String::new(),
            next_uri_meta_data: String::new(),
            play_medium: "NETWORK".to_string(),
            record_medium: "NOT_IMPLEMENTED".to_string(),
            write_status: "NOT_IMPLEMENTED".to_string(),
        };
        let source = MediaSource::from_response(response);
        assert_eq!(
            source.source(),
            Some(sonos_state::PlaybackSource::VirtualLineIn)
        );
        assert_eq!(source.title.as_deref(), Some("Spotify"));
    }

    #[test]
    fn test_transport_actions_from_response() {
        let response = GetCurrentTransportActionsResponse {
            actions: "Set, Stop, Pause, Play, Next".to_string(),
        };
        let actions = TransportActions::from_response(response);
        assert!(actions.can_pause() && actions.can_next() && !actions.can_previous());
    }

    #[test]
    fn test_transport_status_from_response() {
        let response = GetTransportInfoResponse {
            current_transport_state: "STOPPED".to_string(),
            current_transport_status: "ERROR_OCCURRED".to_string(),
            current_speed: "1".to_string(),
        };
        assert_eq!(
            TransportStatus::from_response(response),
            TransportStatus::ErrorOccurred
        );
    }

    #[test]
    fn test_current_track_duration_from_response() {
        // Bedroom's queue track, the Roam on Spotify Connect, nothing loaded.
        let duration = |track_duration: &str| {
            CurrentTrack::from_response(GetPositionInfoResponse {
                track: 1,
                track_duration: track_duration.to_string(),
                track_meta_data: String::new(),
                track_uri: String::new(),
                rel_time: "NOT_IMPLEMENTED".to_string(),
                abs_time: "NOT_IMPLEMENTED".to_string(),
                rel_count: i32::MAX,
                abs_count: i32::MAX,
            })
            .duration_ms
        };
        assert_eq!(duration("0:02:44"), Some(164_000));
        assert_eq!(duration("NOT_IMPLEMENTED"), None);
        assert_eq!(duration("0:00:00"), None);
    }

    #[test]
    fn test_current_track_uri_from_response_names_the_track() {
        // Spotify Connect: `TrackURI` names the source, the metadata the
        // track, which is what a NOTIFY's `CurrentTrackURI` says.
        let track = CurrentTrack::from_response(GetPositionInfoResponse {
            track: 0,
            track_duration: "0:26:09".to_string(),
            track_meta_data: r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/"><item id="-1" parentID="-1"><res>x-sonos-spotify:spotify:episode:4FSn</res></item></DIDL-Lite>"#.to_string(),
            track_uri: "x-sonos-vli:RINCON_001122AABB0301400:2,spotify:2931".to_string(),
            rel_time: "0:00:00".to_string(),
            abs_time: "NOT_IMPLEMENTED".to_string(),
            rel_count: i32::MAX,
            abs_count: i32::MAX,
        });
        assert_eq!(
            track.uri.as_deref(),
            Some("x-sonos-spotify:spotify:episode:4FSn")
        );
    }

    #[test]
    fn test_play_mode_and_sleep_timer_from_response() {
        let settings = |mode: &str| GetTransportSettingsResponse {
            play_mode: mode.to_string(),
            rec_quality_mode: "NOT_IMPLEMENTED".to_string(),
        };
        assert_eq!(
            PlayMode::from_response(settings("REPEAT_ONE")),
            PlayMode::RepeatOne
        );
        assert_eq!(PlayMode::from_response(settings("???")), PlayMode::Normal);

        let crossfade = |value: &str| GetCrossfadeModeResponse {
            crossfade_mode: value.to_string(),
        };
        assert_eq!(
            CrossfadeMode::from_response(crossfade("1")),
            CrossfadeMode(true)
        );
        assert_eq!(
            CrossfadeMode::from_response(crossfade("0")),
            CrossfadeMode(false)
        );

        let timer = |remaining: &str| GetRemainingSleepTimerDurationResponse {
            remaining_sleep_timer_duration: remaining.to_string(),
            current_sleep_timer_generation: 1,
        };
        assert_eq!(
            SleepTimer::from_response(timer("0:15:00")),
            SleepTimer::remaining(900_000)
        );
        assert_eq!(SleepTimer::from_response(timer("")), SleepTimer::off());
    }

    /// A play mode reaches a held `watch()` handle and `system.iter()` like any
    /// other evented property — the reason it became a property at all.
    #[test]
    fn test_play_mode_is_watchable() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");
        let context = create_test_context(Arc::clone(&state_manager));
        let handle: PlayModeHandle = PropertyHandle::new(context);

        let wh = handle.watch().unwrap();
        let iter = state_manager.iter();
        state_manager.set_property(&speaker_id, PlayMode::Shuffle);

        let event = iter
            .recv_timeout(std::time::Duration::from_millis(100))
            .expect("a watched play mode write must emit");
        assert!(matches!(
            event.change,
            sonos_state::PropertyChange::PlayMode(PlayMode::Shuffle)
        ));
        assert_eq!(wh.value(), Some(PlayMode::Shuffle));
    }

    #[test]
    fn test_balance_is_watchable() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");
        let handle: BalanceHandle =
            PropertyHandle::new(create_test_context(Arc::clone(&state_manager)));

        let wh = handle.watch().unwrap();
        let iter = state_manager.iter();
        state_manager.set_property(&speaker_id, Balance::new(0, 100));

        let event = iter
            .recv_timeout(std::time::Duration::from_millis(100))
            .expect("a watched balance write must emit");
        assert!(matches!(
            event.change,
            sonos_state::PropertyChange::Balance(b) if b == Balance::new(0, 100)
        ));
        assert_eq!(wh.value(), Some(Balance::new(0, 100)));
    }

    #[test]
    fn test_balance_writes_the_louder_channel_first() {
        // Panning fully right from fully left must raise RF before LF drops.
        assert_eq!(
            balance_write_order(Balance::from_position(100)),
            [("RF", 100), ("LF", 0)]
        );
        assert_eq!(
            balance_write_order(Balance::from_position(-100)),
            [("LF", 100), ("RF", 0)]
        );
    }

    #[test]
    fn test_settable_impls_exist() {
        fn assert_settable<T: Settable>() {}
        assert_settable::<Volume>();
        assert_settable::<Mute>();
        assert_settable::<Bass>();
        assert_settable::<Treble>();
        assert_settable::<Loudness>();
        assert_settable::<Trueplay>();
        assert_settable::<StatusLight>();
        assert_settable::<ButtonLock>();
        assert_settable::<IrRepeater>();
        assert_settable::<LedFeedback>();
        assert_settable::<LineInLevel>();
        assert_settable::<SubEnabled>();
        assert_settable::<SubLevel>();
        assert_settable::<SurroundEnabled>();
        assert_settable::<SurroundLevel>();
        assert_settable::<MusicSurroundLevel>();
        assert_settable::<SurroundMode>();
        assert_settable::<NightMode>();
        assert_settable::<SpeechEnhancement>();
        assert_settable::<AudioDelay>();
        assert_settable::<HeightChannelLevel>();

        fn assert_group_settable<T: GroupSettable>() {}
        assert_group_settable::<GroupVolume>();
        assert_group_settable::<GroupMute>();
    }

    /// An out-of-range value is rejected before any network call, and the
    /// cache is left alone — `set()` must not record a write that never
    /// happened. Offline: validation fails inside `build_set_operation()`.
    #[test]
    fn test_set_rejects_invalid_value_without_touching_cache() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");
        state_manager.set_property(&speaker_id, Bass::new(2));

        let context = create_test_context(Arc::clone(&state_manager));
        let bass: BassHandle = PropertyHandle::new(Arc::clone(&context));
        let volume: VolumeHandle = PropertyHandle::new(context);

        assert!(matches!(
            bass.set(Bass(15)),
            Err(SdkError::ValidationFailed(_))
        ));
        assert!(matches!(
            volume.set(Volume(150)),
            Err(SdkError::ValidationFailed(_))
        ));
        assert_eq!(bass.get(), Some(Bass::new(2)));
        assert_eq!(volume.get(), None);

        let group: GroupVolumeHandle =
            GroupPropertyHandle::new(create_test_group_context(state_manager));
        assert!(matches!(
            group.set(GroupVolume(101)),
            Err(SdkError::ValidationFailed(_))
        ));
        assert_eq!(group.get(), None);
    }

    #[test]
    fn test_settable_builds_the_value_it_was_given() {
        // The payload is the one thing each impl can get wrong (wrong field,
        // re-clamped value, wrong channel), so check it end to end.
        let bass = Bass::new(-3).build_set_operation().unwrap();
        assert!(bass
            .build_payload()
            .unwrap()
            .contains("<DesiredBass>-3</DesiredBass>"));

        let mute = Mute::new(true)
            .build_set_operation()
            .unwrap()
            .build_payload()
            .unwrap();
        assert!(mute.contains("<Channel>Master</Channel>"));
        assert!(mute.contains("<DesiredMute>1</DesiredMute>"));
    }

    /// Each home theater setting sends its own `EQType` with the value it was
    /// given, and reads the device value back into the same setting.
    #[test]
    fn test_home_theater_settings_round_trip_through_eq() {
        fn payload<T: Settable>(value: T) -> String {
            value
                .build_set_operation()
                .unwrap()
                .build_payload()
                .unwrap()
        }
        fn eq(eq_type: &str, value: i32) -> String {
            format!("<EQType>{eq_type}</EQType><DesiredValue>{value}</DesiredValue>")
        }
        fn read<T: Fetchable<Operation = GetEQOperation>>(value: i32) -> T {
            T::from_response(GetEQResponse {
                current_value: value,
            })
        }

        assert!(payload(SubEnabled(false)).ends_with(&eq("SubEnable", 0)));
        assert!(payload(SubLevel::new(-4)).ends_with(&eq("SubGain", -4)));
        assert!(payload(SurroundEnabled(true)).ends_with(&eq("SurroundEnable", 1)));
        assert!(payload(SurroundLevel::new(8)).ends_with(&eq("SurroundLevel", 8)));
        assert!(payload(MusicSurroundLevel::new(-2)).ends_with(&eq("MusicSurroundLevel", -2)));
        assert!(payload(SurroundMode::Ambient).ends_with(&eq("SurroundMode", 0)));
        assert!(payload(NightMode(true)).ends_with(&eq("NightMode", 1)));
        assert!(payload(SpeechEnhancement(1)).ends_with(&eq("DialogLevel", 1)));
        assert!(payload(SpeechEnhancement(4)).ends_with(&eq("DialogLevel", 4)));
        assert!(payload(AudioDelay::new(3)).ends_with(&eq("AudioDelay", 3)));
        assert!(payload(HeightChannelLevel::new(-4)).ends_with(&eq("HeightChannelLevel", -4)));

        // The values the Playbar reported in the live probe.
        assert_eq!(read::<SubEnabled>(1), SubEnabled(true));
        assert_eq!(read::<SurroundLevel>(8), SurroundLevel(8));
        assert_eq!(read::<MusicSurroundLevel>(0), MusicSurroundLevel(0));
        assert_eq!(read::<SurroundMode>(1), SurroundMode::Full);
        assert_eq!(read::<SpeechEnhancement>(1), SpeechEnhancement(1));
        // Levels beyond on/off are kept: newer soundbars report 1 to 4.
        assert_eq!(read::<SpeechEnhancement>(3), SpeechEnhancement(3));
        assert_eq!(read::<SpeechEnhanceEnabled>(0), SpeechEnhanceEnabled(false));
        // Out of range from the device: clamped, not wrapped.
        assert_eq!(read::<SubLevel>(300), SubLevel(15));
        assert_eq!(read::<AudioDelay>(-1), AudioDelay(0));
        assert_eq!(read::<HeightChannelLevel>(-11), HeightChannelLevel(-10));
    }

    /// Left goes to the left argument and right to the right one, and a
    /// value read back from `GetLineInLevel` builds the same write.
    #[test]
    fn test_line_in_level_round_trips_through_set_and_get() {
        let payload = LineInLevel::new(2, 7)
            .build_set_operation()
            .unwrap()
            .build_payload()
            .unwrap();
        assert!(payload.ends_with(
            "<DesiredLeftLineInLevel>2</DesiredLeftLineInLevel>\
             <DesiredRightLineInLevel>7</DesiredRightLineInLevel>"
        ));

        let read = LineInLevel::from_response(GetLineInLevelResponse {
            current_left_line_in_level: 2,
            current_right_line_in_level: 7,
        });
        assert_eq!(read, LineInLevel::new(2, 7));
    }

    #[test]
    fn test_line_in_level_set_rejects_out_of_range_values() {
        let state_manager = create_test_state_manager();
        let speaker_id = SpeakerId::new("RINCON_TEST123");
        state_manager.set_property(&speaker_id, LineInLevel::new(1, 1));
        let level: LineInLevelHandle = PropertyHandle::new(create_test_context(state_manager));

        for bad in [LineInLevel::new(0, 1), LineInLevel::new(1, 11)] {
            assert!(matches!(level.set(bad), Err(SdkError::ValidationFailed(_))));
        }
        assert_eq!(level.get(), Some(LineInLevel::new(1, 1)));
    }

    #[test]
    fn test_home_theater_set_rejects_out_of_range_values() {
        let context = create_test_context(create_test_state_manager());
        let sub: SubLevelHandle = PropertyHandle::new(Arc::clone(&context));
        let delay: AudioDelayHandle = PropertyHandle::new(Arc::clone(&context));
        let height: HeightChannelLevelHandle = PropertyHandle::new(context);

        assert!(matches!(
            sub.set(SubLevel(16)),
            Err(SdkError::ValidationFailed(_))
        ));
        assert!(matches!(
            delay.set(AudioDelay(6)),
            Err(SdkError::ValidationFailed(_))
        ));
        assert!(matches!(
            height.set(HeightChannelLevel(11)),
            Err(SdkError::ValidationFailed(_))
        ));
        assert_eq!(sub.get(), None);
    }

    #[test]
    fn test_battery_fetch_picks_this_speakers_more_info() {
        let response = GetZoneGroupStateResponse {
            zone_group_state: r#"<ZoneGroupState><ZoneGroups>
                <ZoneGroup Coordinator="RINCON_AMP" ID="RINCON_AMP:1">
                    <ZoneGroupMember UUID="RINCON_AMP" Location="http://192.168.1.10:1400/xml/device_description.xml" ZoneName="Bathroom" MoreInfo="TargetRoomName:Bathroom"/>
                </ZoneGroup>
                <ZoneGroup Coordinator="RINCON_ROAM" ID="RINCON_ROAM:1">
                    <ZoneGroupMember UUID="RINCON_ROAM" Location="http://192.168.1.11:1400/xml/device_description.xml" ZoneName="Office" MoreInfo="RawBattPct:89,BattPct:99,BattChg:CHARGING,BattTmp:35"/>
                </ZoneGroup>
            </ZoneGroups></ZoneGroupState>"#
                .to_string(),
        };
        let battery =
            |id: &str| Battery::from_response_with_context(response.clone(), &SpeakerId::new(id));

        assert_eq!(
            battery("RINCON_ROAM"),
            Some(Battery::new(99, ChargingState::Charging, Some(35)))
        );
        assert_eq!(battery("RINCON_AMP"), None);
        assert_eq!(battery("RINCON_GONE"), None);
    }

    #[test]
    fn test_room_name_fetch_picks_this_speakers_zone_name() {
        let response = GetZoneGroupStateResponse {
            zone_group_state: r#"<ZoneGroupState><ZoneGroups>
                <ZoneGroup Coordinator="RINCON_MAIN" ID="RINCON_MAIN:1">
                    <ZoneGroupMember UUID="RINCON_MAIN" Location="http://192.168.1.10:1400/xml/device_description.xml" ZoneName="Basement">
                        <Satellite UUID="RINCON_SAT" Location="http://192.168.1.12:1400/xml/device_description.xml" ZoneName="Basement" Invisible="1"/>
                    </ZoneGroupMember>
                    <ZoneGroupMember UUID="RINCON_ROAM" Location="http://192.168.1.11:1400/xml/device_description.xml" ZoneName="Office / Roam"/>
                </ZoneGroup>
            </ZoneGroups></ZoneGroupState>"#
                .to_string(),
        };
        let name =
            |id: &str| RoomName::from_response_with_context(response.clone(), &SpeakerId::new(id));

        assert_eq!(name("RINCON_ROAM"), Some(RoomName::new("Office / Roam")));
        assert_eq!(name("RINCON_MAIN"), Some(RoomName::new("Basement")));
        assert_eq!(name("RINCON_SAT"), None);
    }

    #[test]
    fn test_software_version_fetch_picks_this_speakers_version() {
        let response = GetZoneGroupStateResponse {
            zone_group_state: r#"<ZoneGroupState><ZoneGroups>
                <ZoneGroup Coordinator="RINCON_MAIN" ID="RINCON_MAIN:1">
                    <ZoneGroupMember UUID="RINCON_MAIN" Location="http://192.168.1.10:1400/xml/device_description.xml" ZoneName="Basement" SoftwareVersion="86.2-70230">
                        <Satellite UUID="RINCON_SAT" Location="http://192.168.1.12:1400/xml/device_description.xml" ZoneName="Basement" SoftwareVersion="92.0-71170" Invisible="1"/>
                    </ZoneGroupMember>
                    <ZoneGroupMember UUID="RINCON_ROAM" Location="http://192.168.1.11:1400/xml/device_description.xml" ZoneName="Office / Roam" SoftwareVersion="92.0-71170"/>
                    <ZoneGroupMember UUID="RINCON_OLD" Location="http://192.168.1.13:1400/xml/device_description.xml" ZoneName="Den"/>
                </ZoneGroup>
            </ZoneGroups></ZoneGroupState>"#
                .to_string(),
        };
        let version = |id: &str| {
            SoftwareVersion::from_response_with_context(response.clone(), &SpeakerId::new(id))
        };

        assert_eq!(
            version("RINCON_ROAM"),
            Some(SoftwareVersion::new("92.0-71170"))
        );
        assert_eq!(
            version("RINCON_MAIN"),
            Some(SoftwareVersion::new("86.2-70230"))
        );
        assert_eq!(version("RINCON_SAT"), None);
        assert_eq!(version("RINCON_OLD"), None);
    }

    /// Basement's live topology (a Playbar with two Sonos One surrounds) plus
    /// a stereo pair whose right speaker is an invisible member.
    #[test]
    fn test_bonded_set_fetch_reads_this_speakers_channel_map() {
        use sonos_state::{BondKind, ChannelRole};

        let response = GetZoneGroupStateResponse {
            zone_group_state: r#"<ZoneGroupState><ZoneGroups>
                <ZoneGroup Coordinator="RINCON_5CAAFDAE58BD01400" ID="RINCON_5CAAFDAE58BD01400:1">
                    <ZoneGroupMember UUID="RINCON_5CAAFDAE58BD01400" Location="http://192.168.5.89:1400/xml/device_description.xml" ZoneName="Basement" HTSatChanMapSet="RINCON_5CAAFDAE58BD01400:LF,RF;RINCON_7828CA128F0001400:LR;RINCON_7828CAFB9D9C01400:RR">
                        <Satellite UUID="RINCON_7828CAFB9D9C01400" Location="http://192.168.5.14:1400/xml/device_description.xml" ZoneName="Basement" HTSatChanMapSet="RINCON_5CAAFDAE58BD01400:LF,RF;RINCON_7828CAFB9D9C01400:RR" Invisible="1"/>
                    </ZoneGroupMember>
                </ZoneGroup>
                <ZoneGroup Coordinator="RINCON_L" ID="RINCON_L:1">
                    <ZoneGroupMember UUID="RINCON_L" Location="http://192.168.1.20:1400/xml/device_description.xml" ZoneName="Den" ChannelMapSet="RINCON_L:LF,LF;RINCON_R:RF,RF"/>
                    <ZoneGroupMember UUID="RINCON_R" Location="http://192.168.1.21:1400/xml/device_description.xml" ZoneName="Den" Invisible="1" ChannelMapSet="RINCON_L:LF,LF;RINCON_R:RF,RF"/>
                    <ZoneGroupMember UUID="RINCON_ROAM" Location="http://192.168.1.22:1400/xml/device_description.xml" ZoneName="Office"/>
                </ZoneGroup>
            </ZoneGroups></ZoneGroupState>"#
                .to_string(),
        };
        let set =
            |id: &str| BondedSet::from_response_with_context(response.clone(), &SpeakerId::new(id));

        let basement = set("RINCON_5CAAFDAE58BD01400").unwrap();
        assert_eq!(basement.kind, BondKind::HomeTheater);
        assert_eq!(basement.members.len(), 3);
        let right = set("RINCON_R").unwrap();
        assert_eq!(right.kind, BondKind::StereoPair);
        assert_eq!(
            right.role_of(&SpeakerId::new("RINCON_R")),
            Some(ChannelRole::Right)
        );
        assert_eq!(set("RINCON_ROAM"), Some(BondedSet::standalone()));
        assert_eq!(set("RINCON_7828CAFB9D9C01400"), None);
    }

    #[test]
    fn test_group_fetchable_impls_exist() {
        fn assert_group_fetchable<T: GroupFetchable>() {}
        assert_group_fetchable::<GroupVolume>();
        assert_group_fetchable::<GroupMute>();
    }
}
