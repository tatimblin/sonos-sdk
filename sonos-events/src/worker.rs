//! The event worker: one thread, one current-thread Tokio runtime.
//!
//! The worker owns the callback server and one [task](crate::registration::task) per
//! `(ip, service)` registration. It never waits on the network: it spawns and closes
//! tasks, routes each NOTIFY to the task whose SID it carries, and drives the lease
//! pool's grace-period teardowns from its own loop. Everything it owns is touched only
//! here, so none of it is locked.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sonos_api::{Service, SonosClient};
use sublease::ManualTimer;
use tokio::sync::mpsc as tokio_mpsc;
use tokio::task::JoinSet;
use tracing::{debug, error, info, warn};

use crate::callback::{CallbackServer, NotificationPayload};
use crate::polling::strategies::DeviceStatePoller;
use crate::registration::machine::Timing;
use crate::registration::task::{self, Env, FromTask, Key, ToTask};
use crate::registration::RegistrationId;
use crate::EnrichedEvent;

/// How long shutdown waits for the registrations' UNSUBSCRIBEs before giving up on
/// them.
const SHUTDOWN_PATIENCE: Duration = Duration::from_secs(2);

/// What the manager, the lease pool and the watch guards tell the worker.
#[derive(Debug)]
pub(crate) enum Command {
    /// The first lease on this key was taken.
    Subscribe { ip: IpAddr, service: Service },
    /// The last lease on this key was released and its grace period ran out.
    Unsubscribe { ip: IpAddr, service: Service },
    /// A lease was released: a teardown may now be due sooner than the worker thought.
    Nudge,
}

/// The lease pool's clock, advanced by real time.
///
/// The pool runs on a [`ManualTimer`] that the worker drives from its loop instead of a
/// timer thread of its own. A dropped lease schedules its teardown on this clock, so
/// whoever drops one [`sync`](Self::sync)s it first: otherwise the deadline would be
/// counted from whenever the worker last woke.
#[derive(Debug)]
pub(crate) struct Clock {
    pub(crate) timer: ManualTimer,
    synced: Mutex<Instant>,
}

impl Clock {
    pub(crate) fn new() -> Self {
        Self {
            timer: ManualTimer::new(),
            synced: Mutex::new(Instant::now()),
        }
    }

    /// Move the timer's clock to now. Runs nothing.
    pub(crate) fn sync(&self) {
        let mut synced = self.synced.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        self.timer
            .advance_silently(now.saturating_duration_since(*synced));
        *synced = now;
    }
}

/// The worker's tunables. Production uses [`Config::default`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Config {
    pub(crate) callback_port_range: (u16, u16),
    pub(crate) timing: Timing,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            callback_port_range: (3400, 3500),
            timing: Timing::default(),
        }
    }
}

pub(crate) fn spawn_event_worker(
    commands: tokio_mpsc::UnboundedReceiver<Command>,
    events: mpsc::Sender<EnrichedEvent>,
    clock: Arc<Clock>,
    config: Config,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name(WORKER_THREAD.into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    error!(error = %e, "failed to create the event worker's runtime; no events will be delivered");
                    return;
                }
            };
            rt.block_on(run(commands, events, &clock, config));
        })
        // As `std::thread::spawn` does: without the worker nothing works at all.
        .expect("failed to spawn the event worker thread")
}

/// The worker thread's name.
pub(crate) const WORKER_THREAD: &str = "sonos-events";

/// A running registration.
struct Running {
    inbox: tokio_mpsc::UnboundedSender<ToTask>,
    id: RegistrationId,
}

async fn run(
    mut commands: tokio_mpsc::UnboundedReceiver<Command>,
    events: mpsc::Sender<EnrichedEvent>,
    clock: &Clock,
    config: Config,
) {
    let (notify_tx, mut notifies) = tokio_mpsc::unbounded_channel();
    let server = match CallbackServer::new(config.callback_port_range, notify_tx).await {
        Ok(server) => server,
        Err(e) => {
            error!(error = %e, "failed to start the callback server; no events will be delivered");
            return;
        }
    };
    let router = std::sync::Arc::clone(server.router());
    let (from_tasks_tx, mut from_tasks) = tokio_mpsc::unbounded_channel();
    let env = Env {
        // Its retries already pace a missing speaker, and the first one after the
        // speaker answers again must go out rather than wait out the memo's 30 s.
        client: SonosClient::new().always_attempting(),
        callback_url: server.base_url().to_string(),
        poller: Arc::new(DeviceStatePoller::new()),
        events,
        worker: from_tasks_tx,
        timing: config.timing,
    };

    let mut registrations: HashMap<Key, Running> = HashMap::new();
    let mut sids: HashMap<String, Key> = HashMap::new();
    // Devices that did not deliver a first NOTIFY in time: a new registration for one
    // polls from the start. Any NOTIFY from the device clears it.
    let mut silent: HashSet<IpAddr> = HashSet::new();
    // Each device's last BootSeq, from topology events. A change means it restarted
    // or rejoined the network and may have forgotten its SIDs.
    let mut boot_seqs: HashMap<IpAddr, u32> = HashMap::new();
    let mut tasks = JoinSet::new();
    let mut next_id = 1u64;

    info!(callback_url = %env.callback_url, "event worker started");

    loop {
        clock.sync();
        let due = clock.timer.next_due();
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Subscribe { ip, service }) => {
                    let key = (ip, service);
                    if registrations.contains_key(&key) {
                        // The pool subscribes a key once until it is torn down.
                        debug!(%ip, ?service, "already registered");
                        continue;
                    }
                    warn_if_speaker_unreachable(&server, ip);
                    let id = RegistrationId::new(next_id);
                    next_id += 1;
                    let (inbox, inbox_rx) = tokio_mpsc::unbounded_channel();
                    let blocked = silent.contains(&ip);
                    debug!(%ip, ?service, registration = %id, blocked, "registering");
                    tasks.spawn(task::run(key, id, blocked, env.clone(), inbox_rx));
                    registrations.insert(key, Running { inbox, id });
                }
                Some(Command::Unsubscribe { ip, service }) => {
                    if let Some(running) = registrations.remove(&(ip, service)) {
                        debug!(%ip, ?service, registration = %running.id, "closing");
                        let _ = running.inbox.send(ToTask::Close);
                    }
                }
                Some(Command::Nudge) => {}
                None => break,
            },
            Some(message) = from_tasks.recv() => {
                handle_task_message(message, &router, &registrations, &mut sids, &mut silent, &mut boot_seqs).await;
            }
            Some(payload) = notifies.recv() => {
                route_notify(payload, &registrations, &sids, &mut silent, &env.client);
            }
            () = sleep(due), if due.is_some() => {
                clock.sync();
                // Runs due teardowns here, on the worker thread: each one queues an
                // `Unsubscribe` and clears the registry's watched set for its key.
                clock.timer.fire_due();
            }
            Some(ended) = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(e) = ended {
                    // Not expected: every request a task makes is caught. Its key stays
                    // registered, inert, until its last holder lets go.
                    error!(error = %e, "a registration task panicked");
                }
            }
        }
    }

    // Every holder is gone. Close what is left and give the UNSUBSCRIBEs a moment.
    debug!(
        remaining = registrations.len(),
        "event worker shutting down"
    );
    for running in registrations.values() {
        let _ = running.inbox.send(ToTask::Close);
    }
    let drained = tokio::time::timeout(SHUTDOWN_PATIENCE, async {
        while !tasks.is_empty() {
            tokio::select! {
                Some(message) = from_tasks.recv() => {
                    handle_task_message(message, &router, &registrations, &mut sids, &mut silent, &mut boot_seqs).await;
                }
                Some(_) = tasks.join_next() => {}
            }
        }
    })
    .await;
    if drained.is_err() {
        warn!(
            abandoned = tasks.len(),
            "registrations still unsubscribing at shutdown; abandoned"
        );
    }
    drop(server);
    info!("event worker shut down");
}

async fn sleep(due: Option<Duration>) {
    if let Some(due) = due {
        tokio::time::sleep(due).await;
    }
}

async fn handle_task_message(
    message: FromTask,
    router: &crate::callback::EventRouter,
    registrations: &HashMap<Key, Running>,
    sids: &mut HashMap<String, Key>,
    silent: &mut HashSet<IpAddr>,
    boot_seqs: &mut HashMap<IpAddr, u32>,
) {
    match message {
        // Mapped before the router learns the SID, so a NOTIFY the router buffered
        // and now replays already has somewhere to go.
        FromTask::Bind { key, sid } => {
            sids.insert(sid.clone(), key);
            router.register(sid).await;
        }
        FromTask::Unbind { sid } => {
            sids.remove(&sid);
            router.unregister(&sid).await;
        }
        FromTask::Silent { ip } => {
            silent.insert(ip);
        }
        FromTask::BootSeqs(reports) => report_boot_seqs(reports, registrations, boot_seqs),
        FromTask::Finished { key, id } => {
            debug!(ip = %key.0, service = ?key.1, registration = %id, "registration ended");
        }
    }
}

/// Record BootSeqs from a topology event, and tell every registration on a device whose
/// BootSeq changed that it restarted.
fn report_boot_seqs(
    reports: Vec<(IpAddr, u32)>,
    registrations: &HashMap<Key, Running>,
    boot_seqs: &mut HashMap<IpAddr, u32>,
) {
    for ip in restarted(boot_seqs, reports) {
        info!(%ip, "device restarted; renewing its subscriptions now");
        for ((_, service), running) in registrations.iter().filter(|(key, _)| key.0 == ip) {
            debug!(%ip, ?service, registration = %running.id, "restarted");
            let _ = running.inbox.send(ToTask::Restarted);
        }
    }
}

/// Record `reports` in `known` and return the devices whose BootSeq changed. A first
/// sighting is not a change: there is nothing to compare it with.
fn restarted(known: &mut HashMap<IpAddr, u32>, reports: Vec<(IpAddr, u32)>) -> Vec<IpAddr> {
    let mut changed = Vec::new();
    for (ip, boot_seq) in reports {
        if known
            .insert(ip, boot_seq)
            .is_some_and(|old| old != boot_seq)
            && !changed.contains(&ip)
        {
            changed.push(ip);
        }
    }
    changed
}

fn route_notify(
    payload: NotificationPayload,
    registrations: &HashMap<Key, Running>,
    sids: &HashMap<String, Key>,
    silent: &mut HashSet<IpAddr>,
    client: &SonosClient,
) {
    let Some(key) = sids.get(&payload.subscription_id) else {
        debug!(sid = %payload.subscription_id, "NOTIFY for an unbound SID dropped");
        return;
    };
    // This device delivers events after all, and is up: requests to it need not
    // wait out a connect failure recorded earlier.
    silent.remove(&key.0);
    client.mark_reachable(key.0);
    if let Some(running) = registrations.get(key) {
        let _ = running.inbox.send(ToTask::Notify(payload));
    }
}

/// Warn, once per device, when a speaker is on no local subnet: its NOTIFYs cannot
/// reach the callback server, so it will be polled.
fn warn_if_speaker_unreachable(server: &CallbackServer, speaker_ip: IpAddr) {
    static WARNED: std::sync::OnceLock<Mutex<HashSet<IpAddr>>> = std::sync::OnceLock::new();

    let IpAddr::V4(v4) = speaker_ip else {
        return;
    };
    if CallbackServer::local_ip_for_speaker(v4).is_some() {
        return;
    }
    let first = WARNED
        .get_or_init(Default::default)
        .lock()
        .map_or(true, |mut warned| warned.insert(speaker_ip));
    if first {
        warn!(
            %speaker_ip,
            callback_url = %server.base_url(),
            "speaker is not on any local subnet; UPnP events will not reach the \
             callback server and this device will fall back to polling"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(sid: &str) -> NotificationPayload {
        NotificationPayload {
            subscription_id: sid.into(),
            event_xml: String::new(),
            received_at: Instant::now(),
        }
    }

    /// A NOTIFY from a device the worker had marked silent clears the mark, so its
    /// next registration no longer polls from the start, and ends any unreachable
    /// skip on it; one for an unknown SID changes nothing.
    #[test]
    fn a_notify_clears_the_silent_hint() {
        // RFC 5737 TEST-NET-1: the memo is process-wide, so keep clear of real hosts.
        let ip: IpAddr = "192.0.2.20".parse().unwrap();
        let key = (ip, Service::RenderingControl);
        let (inbox, mut inbox_rx) = tokio_mpsc::unbounded_channel();
        let registrations = HashMap::from([(
            key,
            Running {
                inbox,
                id: RegistrationId::new(1),
            },
        )]);
        let sids = HashMap::from([("uuid:known".to_string(), key)]);
        let mut silent = HashSet::from([ip]);

        let client = SonosClient::new();
        client.mark_unreachable(ip);

        route_notify(
            payload("uuid:stranger"),
            &registrations,
            &sids,
            &mut silent,
            &client,
        );
        assert!(silent.contains(&ip), "an unknown SID says nothing");
        assert!(client.is_skipping(ip));
        assert!(inbox_rx.try_recv().is_err());

        route_notify(
            payload("uuid:known"),
            &registrations,
            &sids,
            &mut silent,
            &client,
        );
        assert!(!silent.contains(&ip), "the device delivers after all");
        assert!(!client.is_skipping(ip), "a NOTIFY proves the device is up");
        assert!(matches!(inbox_rx.try_recv(), Ok(ToTask::Notify(_))));
    }

    fn running(id: u64) -> (Running, tokio_mpsc::UnboundedReceiver<ToTask>) {
        let (inbox, inbox_rx) = tokio_mpsc::unbounded_channel();
        (
            Running {
                inbox,
                id: RegistrationId::new(id),
            },
            inbox_rx,
        )
    }

    /// L6: a BootSeq change reaches every registration on that device and no other.
    /// A first sighting, or the same value again, reaches none.
    #[test]
    fn a_boot_seq_change_restarts_that_devices_registrations() {
        let x: IpAddr = "192.168.1.20".parse().unwrap();
        let y: IpAddr = "192.168.1.21".parse().unwrap();
        let (x_rc, mut x_rc_rx) = running(1);
        let (x_av, mut x_av_rx) = running(2);
        let (y_rc, mut y_rc_rx) = running(3);
        let registrations = HashMap::from([
            ((x, Service::RenderingControl), x_rc),
            ((x, Service::AVTransport), x_av),
            ((y, Service::RenderingControl), y_rc),
        ]);
        let mut boot_seqs = HashMap::new();
        let restarted = |rx: &mut tokio_mpsc::UnboundedReceiver<ToTask>| {
            let mut n = 0;
            while let Ok(message) = rx.try_recv() {
                assert!(matches!(message, ToTask::Restarted));
                n += 1;
            }
            n
        };

        report_boot_seqs(vec![(x, 7), (y, 3)], &registrations, &mut boot_seqs);
        report_boot_seqs(vec![(x, 7), (y, 3)], &registrations, &mut boot_seqs);
        assert_eq!(restarted(&mut x_rc_rx), 0, "first sighting, then unchanged");
        assert_eq!(restarted(&mut y_rc_rx), 0);

        // The same device can appear in one event twice (a group and its members);
        // it is restarted once.
        report_boot_seqs(vec![(x, 8), (x, 8), (y, 3)], &registrations, &mut boot_seqs);
        assert_eq!(restarted(&mut x_rc_rx), 1);
        assert_eq!(restarted(&mut x_av_rx), 1);
        assert_eq!(restarted(&mut y_rc_rx), 0, "another device is untouched");
    }
}
