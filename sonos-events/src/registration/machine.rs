//! The state of one `(ip, service)` registration, as a pure state machine.
//!
//! [`Machine::handle`] takes an [`Input`] and the current instant and returns the
//! [`Action`]s to carry out. It does no I/O and reads no clock, so every transition is
//! tested here, as a table, without a speaker or a runtime. The task in
//! [`super::task`] owns one machine, performs its actions and feeds back their results.
//!
//! The machine tracks two things that used to live in four structures:
//!
//! - **the subscription**: none (backing off before the next SUBSCRIBE), a SUBSCRIBE in
//!   flight, or live with a SID that is renewed at half its grant;
//! - **polling**: on whenever events cannot be relied on, and off once a NOTIFY arrives
//!   on the live SID.
//!
//! Polling turns on when:
//!
//! - a SUBSCRIBE fails. The SUBSCRIBE is then retried with backoff, so a speaker that
//!   was unreachable at first moves back to events once it answers (L7). The first poll
//!   goes out one interval later;
//! - no NOTIFY arrives within a second of an accepted SUBSCRIBE. The first poll goes out
//!   at once, so the consumer gets the first state then rather than whenever the NOTIFY
//!   comes. If none has come by the first-notify deadline, which is what a firewall that
//!   drops callbacks looks like, the device is reported silent;
//! - the device is already known to drop callbacks (the worker's hint): from the start,
//!   first poll at once.
//!
//! An idle speaker that has delivered its first NOTIFY stays on events however long it
//! is quiet (L1), and polling never gives up on errors, it only backs off (L2).
//!
//! A speaker that reboots forgets its SIDs and sends nothing, so silence cannot reveal
//! it. Two things do (L6): the next RENEW answers 412, and the grant is short enough
//! that it comes soon; and [`Input::Restarted`], from a BootSeq change seen in a
//! topology event, brings that RENEW forward to now.
//!
//! The invariant [`Machine::is_covered`] holds after every input until [`Input::Close`]:
//! a registration is always subscribing, subscribed or polling, never none of them.

use std::time::{Duration, Instant};

/// The machine's tunables. Production uses [`Timing::default`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    /// How long after a successful SUBSCRIBE the first NOTIFY may take before the
    /// registration polls for the first state. Its first poll goes out at once.
    pub(crate) first_poll: Duration,
    /// How long after a successful SUBSCRIBE the first NOTIFY may take before the
    /// device is reported silent: one that cannot deliver events.
    pub(crate) first_notify: Duration,
    /// The polling interval while polls succeed.
    pub(crate) poll_interval: Duration,
    /// The longest polling interval after repeated poll failures.
    pub(crate) poll_max: Duration,
    /// The first retry delay after a failed SUBSCRIBE or RENEW; it doubles per failure.
    pub(crate) retry_base: Duration,
    /// The longest retry delay.
    pub(crate) retry_max: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            first_poll: Duration::from_secs(1),
            first_notify: Duration::from_secs(15),
            poll_interval: Duration::from_secs(5),
            poll_max: Duration::from_secs(30),
            retry_base: Duration::from_secs(2),
            retry_max: Duration::from_secs(150),
        }
    }
}

impl Timing {
    /// The delay before retrying after the `failures`-th consecutive failure: the base,
    /// doubling per failure, capped at the maximum.
    pub(crate) fn retry_backoff(&self, failures: u32) -> Duration {
        let doublings = failures.saturating_sub(1).min(16);
        self.retry_base
            .saturating_mul(1u32 << doublings)
            .min(self.retry_max)
    }

    /// The delay before the next poll after `errors` consecutive poll failures: the
    /// interval, doubling per error, capped at the maximum.
    pub(crate) fn poll_delay(&self, errors: u32) -> Duration {
        self.poll_interval
            .saturating_mul(1 << errors.min(16))
            .min(self.poll_max.max(self.poll_interval))
    }
}

/// Something that happened to the registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Input {
    /// The registration starts. `blocked` is the worker's hint that this device
    /// already failed to deliver a first NOTIFY, so polling starts at once.
    Start { blocked: bool },
    /// A SUBSCRIBE returned this SID. `renew_in` is when to renew it.
    Subscribed { sid: String, renew_in: Duration },
    /// A SUBSCRIBE failed.
    SubscribeFailed,
    /// A RENEW succeeded. `renew_in` is when to renew next.
    Renewed { renew_in: Duration },
    /// A RENEW failed. `gone` means the speaker no longer knows the SID (HTTP 412, or
    /// the subscription already expired), so only a new SUBSCRIBE helps.
    RenewFailed { gone: bool },
    /// An UNSUBSCRIBE finished, whatever its result.
    Unsubscribed,
    /// A NOTIFY arrived for this SID.
    Notified { sid: String },
    /// A poll returned the service's state.
    Polled,
    /// A poll failed.
    PollFailed,
    /// The time reported by [`Machine::next_deadline`] has come.
    Tick,
    /// The device's BootSeq changed: it restarted or rejoined the network, and may have
    /// forgotten the SID. Renew (or resubscribe) now instead of at the scheduled time;
    /// a forgotten SID then answers 412, which resubscribes.
    Restarted,
    /// The last holder let go: tear down.
    Close,
}

/// Something for the task to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Send a SUBSCRIBE.
    Subscribe,
    /// Send a RENEW for this SID.
    Renew(String),
    /// Send an UNSUBSCRIBE for this SID.
    Unsubscribe(String),
    /// Route NOTIFYs for this SID to this registration.
    Bind(String),
    /// Stop routing NOTIFYs for this SID.
    Unbind(String),
    /// Deliver the NOTIFY just reported, as an event.
    Deliver,
    /// Polling starts: forget the last polled state, so the next poll is delivered.
    StartPolling,
    /// Polling stops.
    StopPolling,
    /// Read the service's state.
    Poll,
    /// Deliver the state just polled, if it changed.
    DeliverPolled,
    /// Tell the worker this device did not deliver a first NOTIFY in time.
    ReportSilent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Subscription {
    /// No subscription. A SUBSCRIBE is due at `retry_at`.
    None { retry_at: Instant },
    /// A SUBSCRIBE is in flight.
    Pending,
    /// Torn down after `Close`; never subscribes again.
    Closed,
    /// Subscribed as `sid`.
    Live {
        sid: String,
        renew_at: Instant,
        /// A RENEW is in flight.
        renewing: bool,
        /// Whether a NOTIFY has arrived on this SID, and if not, when to poll and when
        /// to report the device silent.
        heard: Heard,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    /// No NOTIFY yet on this SID.
    Waiting {
        /// Polling starts here, first poll at once, unless it is already on.
        poll_at: Instant,
        /// `ReportSilent` goes out here, once.
        report_at: Instant,
        reported: bool,
    },
    Yes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Polling {
    Off,
    On {
        /// When the next poll goes out; `None` while one is in flight.
        next: Option<Instant>,
        errors: u32,
    },
}

/// One registration's state. See the [module docs](self).
#[derive(Debug, Clone)]
pub(crate) struct Machine {
    timing: Timing,
    subscription: Subscription,
    /// Consecutive failed SUBSCRIBEs or RENEWs, for the backoff.
    failures: u32,
    polling: Polling,
    /// A GENA request (SUBSCRIBE, RENEW or UNSUBSCRIBE) is in flight. Only one runs at
    /// a time, so a RENEW can never race the UNSUBSCRIBE of the same SID.
    gena_busy: bool,
    /// `Close` was handled: nothing new starts, and the task ends once
    /// [`is_finished`](Self::is_finished).
    closing: bool,
}

impl Machine {
    pub(crate) fn new(timing: Timing, now: Instant) -> Self {
        Self {
            timing,
            subscription: Subscription::None { retry_at: now },
            failures: 0,
            polling: Polling::Off,
            gena_busy: false,
            closing: false,
        }
    }

    /// Whether the registration is delivering by polling, for logs and tests.
    pub(crate) fn is_polling(&self) -> bool {
        matches!(self.polling, Polling::On { .. })
    }

    /// The SID NOTIFYs are currently accepted on, if any.
    pub(crate) fn sid(&self) -> Option<&str> {
        match &self.subscription {
            Subscription::Live { sid, .. } => Some(sid),
            _ => None,
        }
    }

    /// Always true until `Close`: the registration is subscribing, subscribed or polling.
    #[cfg(test)]
    pub(crate) fn is_covered(&self) -> bool {
        self.closing
            || self.is_polling()
            || matches!(
                self.subscription,
                Subscription::Pending | Subscription::Live { .. }
            )
    }

    /// `Close` has been handled.
    pub(crate) fn is_closing(&self) -> bool {
        self.closing
    }

    /// Closed, with no request left in flight: the task can end.
    pub(crate) fn is_finished(&self) -> bool {
        self.closing && !self.gena_busy && !self.poll_in_flight()
    }

    fn poll_in_flight(&self) -> bool {
        matches!(self.polling, Polling::On { next: None, .. })
    }

    /// The earliest instant at which [`Input::Tick`] has something to do.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        if self.closing {
            return None;
        }
        let subscription = match &self.subscription {
            Subscription::None { retry_at } if !self.gena_busy => Some(*retry_at),
            Subscription::Live {
                renew_at,
                renewing,
                heard,
                ..
            } => {
                let renew = (!renewing && !self.gena_busy).then_some(*renew_at);
                let (poll, report) = match *heard {
                    Heard::Waiting {
                        poll_at,
                        report_at,
                        reported,
                    } => (
                        (!self.is_polling()).then_some(poll_at),
                        (!reported).then_some(report_at),
                    ),
                    Heard::Yes => (None, None),
                };
                [renew, poll, report].into_iter().flatten().min()
            }
            _ => None,
        };
        let poll = match self.polling {
            Polling::On { next, .. } => next,
            Polling::Off => None,
        };
        [subscription, poll].into_iter().flatten().min()
    }

    /// Apply `input` at `now` and return what to do about it.
    pub(crate) fn handle(&mut self, input: Input, now: Instant) -> Vec<Action> {
        let mut actions = Vec::new();
        if self.closing {
            self.handle_closing(input, &mut actions);
            return actions;
        }
        match input {
            Input::Start { blocked } => {
                self.subscription = Subscription::Pending;
                self.gena_busy = true;
                actions.push(Action::Subscribe);
                if blocked {
                    // Known to drop callbacks: no point waiting for a NOTIFY.
                    self.start_polling(now, &mut actions);
                }
            }
            Input::Subscribed { sid, renew_in } => {
                self.gena_busy = false;
                self.failures = 0;
                actions.push(Action::Bind(sid.clone()));
                self.subscription = Subscription::Live {
                    sid,
                    renew_at: now + renew_in,
                    renewing: false,
                    heard: Heard::Waiting {
                        poll_at: now + self.timing.first_poll,
                        report_at: now + self.timing.first_notify,
                        reported: false,
                    },
                };
                // Polling, if on, stays on until the first NOTIFY proves events work.
            }
            Input::SubscribeFailed => {
                self.gena_busy = false;
                self.failures = self.failures.saturating_add(1);
                self.subscription = Subscription::None {
                    retry_at: now + self.timing.retry_backoff(self.failures),
                };
                self.start_polling(now + self.timing.poll_interval, &mut actions);
            }
            Input::Renewed { renew_in } => {
                self.gena_busy = false;
                self.failures = 0;
                if let Subscription::Live {
                    renew_at, renewing, ..
                } = &mut self.subscription
                {
                    *renew_at = now + renew_in;
                    *renewing = false;
                }
            }
            Input::RenewFailed { gone } => {
                self.gena_busy = false;
                self.failures = self.failures.saturating_add(1);
                let backoff = self.timing.retry_backoff(self.failures);
                if gone {
                    // The speaker has forgotten the SID: stop routing it and subscribe
                    // afresh at once. Polling starts only if that SUBSCRIBE fails.
                    if let Some(sid) = self.sid().map(str::to_owned) {
                        actions.push(Action::Unbind(sid));
                    }
                    self.subscription = Subscription::Pending;
                    self.gena_busy = true;
                    actions.push(Action::Subscribe);
                } else if let Subscription::Live {
                    renew_at, renewing, ..
                } = &mut self.subscription
                {
                    *renew_at = now + backoff;
                    *renewing = false;
                }
            }
            Input::Unsubscribed => self.gena_busy = false,
            Input::Notified { sid } => {
                if let Subscription::Live {
                    sid: live, heard, ..
                } = &mut self.subscription
                {
                    if *live == sid {
                        *heard = Heard::Yes;
                        actions.push(Action::Deliver);
                        if self.is_polling() {
                            self.polling = Polling::Off;
                            actions.push(Action::StopPolling);
                        }
                    }
                }
            }
            Input::Polled | Input::PollFailed => {
                let failed = input == Input::PollFailed;
                let mut recovered = false;
                if let Polling::On { next, errors } = &mut self.polling {
                    recovered = !failed && *errors > 0;
                    *errors = if failed { errors.saturating_add(1) } else { 0 };
                    *next = Some(now + self.timing.poll_delay(*errors));
                    if !failed {
                        actions.push(Action::DeliverPolled);
                    }
                }
                // A poll that returns after polling stopped is dropped: a NOTIFY
                // already proved events work, and is at least as fresh.

                // The device answers again after failing polls. If it has no
                // subscription, it was unreachable when the last SUBSCRIBE went out:
                // subscribe now, from a fresh backoff, instead of waiting out a
                // backoff grown while it was gone.
                if recovered && !self.gena_busy {
                    if let Subscription::None { .. } = self.subscription {
                        self.failures = 0;
                        self.subscription = Subscription::Pending;
                        self.gena_busy = true;
                        actions.push(Action::Subscribe);
                    }
                }
            }
            Input::Tick => self.tick(now, &mut actions),
            Input::Restarted => {
                match &mut self.subscription {
                    Subscription::None { retry_at } => *retry_at = now,
                    Subscription::Live { renew_at, .. } => *renew_at = now,
                    // A SUBSCRIBE in flight answers for the device as it is now.
                    Subscription::Pending | Subscription::Closed => {}
                }
                self.tick(now, &mut actions);
            }
            Input::Close => {
                self.closing = true;
                if self.is_polling() {
                    actions.push(Action::StopPolling);
                }
                if let Polling::On { next, .. } = &mut self.polling {
                    // Keep "in flight" visible so the task waits for it; schedule
                    // nothing new.
                    if next.is_some() {
                        self.polling = Polling::Off;
                    }
                }
                if !self.gena_busy {
                    self.teardown(&mut actions);
                }
            }
        }
        actions
    }

    fn handle_closing(&mut self, input: Input, actions: &mut Vec<Action>) {
        match input {
            // A SUBSCRIBE that lands after `Close` is undone at once, never routed.
            Input::Subscribed { sid, .. } => actions.push(Action::Unsubscribe(sid)),
            // A RENEW or a failed SUBSCRIBE finished: now the UNSUBSCRIBE can go.
            Input::SubscribeFailed | Input::Renewed { .. } | Input::RenewFailed { .. } => {
                self.gena_busy = false;
                self.teardown(actions);
            }
            Input::Unsubscribed => self.gena_busy = false,
            Input::Polled | Input::PollFailed => self.polling = Polling::Off,
            Input::Start { .. }
            | Input::Notified { .. }
            | Input::Tick
            | Input::Restarted
            | Input::Close => {}
        }
    }

    /// Unbind and unsubscribe the live SID, if any, and forget it.
    fn teardown(&mut self, actions: &mut Vec<Action>) {
        let previous = std::mem::replace(&mut self.subscription, Subscription::Closed);
        if let Subscription::Live { sid, .. } = previous {
            actions.push(Action::Unbind(sid.clone()));
            actions.push(Action::Unsubscribe(sid));
            self.gena_busy = true;
        }
    }

    fn tick(&mut self, now: Instant, actions: &mut Vec<Action>) {
        match &mut self.subscription {
            Subscription::None { retry_at } if !self.gena_busy && *retry_at <= now => {
                self.subscription = Subscription::Pending;
                self.gena_busy = true;
                actions.push(Action::Subscribe);
            }
            Subscription::Live {
                sid,
                renew_at,
                renewing,
                heard,
            } => {
                if let Heard::Waiting {
                    poll_at,
                    report_at,
                    reported,
                } = heard
                {
                    if !*reported && *report_at <= now {
                        *reported = true;
                        actions.push(Action::ReportSilent);
                    }
                    // No NOTIFY yet: read the first state now rather than wait for it.
                    // A NOTIFY that comes later still stops polling.
                    if *poll_at <= now && !matches!(self.polling, Polling::On { .. }) {
                        self.polling = Polling::On {
                            next: Some(now),
                            errors: 0,
                        };
                        actions.push(Action::StartPolling);
                    }
                }
                if !*renewing && !self.gena_busy && *renew_at <= now {
                    *renewing = true;
                    self.gena_busy = true;
                    actions.push(Action::Renew(sid.clone()));
                }
            }
            _ => {}
        }
        if let Polling::On { next, .. } = &mut self.polling {
            if next.is_some_and(|at| at <= now) {
                *next = None;
                actions.push(Action::Poll);
            }
        }
    }

    /// Turn polling on, first poll at `first`, unless it is already on.
    fn start_polling(&mut self, first: Instant, actions: &mut Vec<Action>) {
        if !self.is_polling() {
            self.polling = Polling::On {
                next: Some(first),
                errors: 0,
            };
            actions.push(Action::StartPolling);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "uuid:sid-1";

    fn timing() -> Timing {
        Timing::default()
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// A machine that has been started at `t0` and whose SUBSCRIBE succeeded at `t0`,
    /// renewing after 900 s.
    fn subscribed(t0: Instant) -> Machine {
        let mut m = Machine::new(timing(), t0);
        m.handle(Input::Start { blocked: false }, t0);
        m.handle(
            Input::Subscribed {
                sid: SID.into(),
                renew_in: secs(900),
            },
            t0,
        );
        m
    }

    fn notified() -> Input {
        Input::Notified { sid: SID.into() }
    }

    #[test]
    fn start_subscribes_without_polling() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        assert_eq!(
            m.handle(Input::Start { blocked: false }, t0),
            [Action::Subscribe]
        );
        assert!(!m.is_polling());
        assert_eq!(
            m.next_deadline(),
            None,
            "nothing to do while SUBSCRIBE is out"
        );
    }

    /// A device the worker already knows drops callbacks polls from the start, first
    /// poll at once, while it still subscribes.
    #[test]
    fn start_on_a_blocked_device_polls_at_once() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        assert_eq!(
            m.handle(Input::Start { blocked: true }, t0),
            [Action::Subscribe, Action::StartPolling]
        );
        assert_eq!(m.next_deadline(), Some(t0));
        assert_eq!(m.handle(Input::Tick, t0), [Action::Poll]);
    }

    #[test]
    fn subscribe_binds_the_sid_and_arms_renewal_and_first_notify() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        m.handle(Input::Start { blocked: false }, t0);
        let actions = m.handle(
            Input::Subscribed {
                sid: SID.into(),
                renew_in: secs(900),
            },
            t0,
        );
        assert_eq!(actions, [Action::Bind(SID.into())]);
        assert_eq!(m.sid(), Some(SID));
        assert_eq!(
            m.next_deadline(),
            Some(t0 + secs(1)),
            "the first poll comes before the silent report and the renewal"
        );
    }

    /// L1: once the first NOTIFY has arrived, silence never means polling.
    #[test]
    fn idle_after_the_first_notify_never_polls() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        assert_eq!(m.handle(notified(), t0 + secs(1)), [Action::Deliver]);
        assert_eq!(m.next_deadline(), Some(t0 + secs(900)), "only the renewal");
        assert_eq!(m.handle(Input::Tick, t0 + secs(899)), []);
        assert!(!m.is_polling());
    }

    /// Without a NOTIFY, polling starts a second after the SUBSCRIBE, first poll at
    /// once; at the first-notify deadline the device is reported, once, and polling
    /// carries on.
    #[test]
    fn no_first_notify_polls_and_reports_the_device() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        assert_eq!(
            m.handle(Input::Tick, t0 + Duration::from_millis(999)),
            [],
            "not yet"
        );
        assert_eq!(
            m.handle(Input::Tick, t0 + secs(1)),
            [Action::StartPolling, Action::Poll]
        );
        assert_eq!(
            m.handle(Input::Polled, t0 + secs(1)),
            [Action::DeliverPolled]
        );
        for at in [6, 11] {
            assert_eq!(m.handle(Input::Tick, t0 + secs(at)), [Action::Poll]);
            m.handle(Input::Polled, t0 + secs(at));
        }
        assert_eq!(m.next_deadline(), Some(t0 + secs(15)), "the report");
        assert_eq!(m.handle(Input::Tick, t0 + secs(15)), [Action::ReportSilent]);
        assert_eq!(m.next_deadline(), Some(t0 + secs(16)), "reported once");
        assert!(m.is_polling());
        assert_eq!(m.sid(), Some(SID), "the subscription is kept");
    }

    #[test]
    fn a_notify_stops_polling() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(Input::Tick, t0 + secs(15));
        assert_eq!(
            m.handle(notified(), t0 + secs(16)),
            [Action::Deliver, Action::StopPolling]
        );
        assert!(!m.is_polling());
        assert_eq!(m.next_deadline(), Some(t0 + secs(900)));
    }

    #[test]
    fn a_notify_on_another_sid_is_ignored() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        let stale = Input::Notified {
            sid: "uuid:old".into(),
        };
        assert_eq!(m.handle(stale, t0), []);
        assert_eq!(
            m.handle(Input::Tick, t0 + secs(1)),
            [Action::StartPolling, Action::Poll],
            "still polls"
        );
    }

    /// What a subscription whose first NOTIFY comes at `notify_at` (or never) looks
    /// like over its first minute, with every poll answered at once.
    #[derive(Debug, PartialEq)]
    struct FirstMinute {
        /// When the first state was delivered, by a poll or the NOTIFY.
        first_state: Duration,
        polls: usize,
        reports: usize,
        polling_at_end: bool,
    }

    fn first_minute(notify_at: Option<Duration>) -> FirstMinute {
        let t0 = Instant::now();
        let end = t0 + secs(60);
        let mut m = subscribed(t0);
        let mut notify_at = notify_at.map(|d| t0 + d);
        let (mut first_state, mut polls, mut reports) = (None, 0, 0);
        loop {
            let next = m.next_deadline().unwrap();
            let (now, actions) = match notify_at {
                Some(at) if at <= next => {
                    notify_at = None;
                    (at, m.handle(notified(), at))
                }
                _ if next >= end => break,
                _ => (next, m.handle(Input::Tick, next)),
            };
            for action in actions {
                let delivered = match action {
                    Action::Poll => {
                        polls += 1;
                        m.handle(Input::Polled, now)
                            .contains(&Action::DeliverPolled)
                    }
                    Action::Deliver => true,
                    Action::ReportSilent => {
                        reports += 1;
                        false
                    }
                    _ => false,
                };
                if delivered && first_state.is_none() {
                    first_state = Some(now - t0);
                }
            }
        }
        FirstMinute {
            first_state: first_state.expect("no state in a minute"),
            polls,
            reports,
            polling_at_end: m.is_polling(),
        }
    }

    /// The first state comes within a second of the SUBSCRIBE whenever the NOTIFY
    /// does, polling stops at the NOTIFY, and only a speaker silent past 15 s is
    /// reported.
    #[test]
    fn first_state_within_a_second_whenever_the_notify_comes() {
        let ms = Duration::from_millis;
        let expect = |first_state, polls, reports, polling_at_end| FirstMinute {
            first_state,
            polls,
            reports,
            polling_at_end,
        };
        assert_eq!(first_minute(Some(ms(300))), expect(ms(300), 0, 0, false));
        assert_eq!(first_minute(Some(secs(3))), expect(secs(1), 1, 0, false));
        // Polls at 1, 6, 11 and 16 s; the NOTIFY at 21 s comes before the next.
        assert_eq!(first_minute(Some(secs(21))), expect(secs(1), 4, 1, false));
        // Polls every 5 s from 1 s to 56 s.
        assert_eq!(first_minute(None), expect(secs(1), 12, 1, true));
    }

    /// L7: a failed first SUBSCRIBE polls, retries the SUBSCRIBE with backoff, and
    /// returns to events once a NOTIFY arrives on the new SID.
    #[test]
    fn a_failed_subscribe_polls_and_is_retried_until_events_flow() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        m.handle(Input::Start { blocked: false }, t0);
        assert_eq!(m.handle(Input::SubscribeFailed, t0), [Action::StartPolling]);
        assert_eq!(m.next_deadline(), Some(t0 + secs(2)), "retry before poll");
        assert_eq!(m.handle(Input::Tick, t0 + secs(2)), [Action::Subscribe]);

        assert!(m.handle(Input::SubscribeFailed, t0 + secs(3)).is_empty());
        assert_eq!(
            m.next_deadline(),
            Some(t0 + secs(5)),
            "the poll (t0+5) comes before the second retry (t0+3+4)"
        );
        assert_eq!(m.handle(Input::Tick, t0 + secs(5)), [Action::Poll]);
        assert_eq!(m.handle(Input::Tick, t0 + secs(7)), [Action::Subscribe]);

        assert_eq!(
            m.handle(
                Input::Subscribed {
                    sid: SID.into(),
                    renew_in: secs(900)
                },
                t0 + secs(8)
            ),
            [Action::Bind(SID.into())]
        );
        assert!(m.is_polling(), "until a NOTIFY proves events work");
        assert_eq!(
            m.handle(notified(), t0 + secs(9)),
            [Action::Deliver, Action::StopPolling]
        );
    }

    /// Answer every SUBSCRIBE and poll in `actions` with a failure.
    fn fail_all(m: &mut Machine, actions: Vec<Action>, now: Instant) {
        for action in actions {
            match action {
                Action::Subscribe => drop(m.handle(Input::SubscribeFailed, now)),
                Action::Poll => drop(m.handle(Input::PollFailed, now)),
                _ => {}
            }
        }
    }

    /// A speaker that was gone long enough for the SUBSCRIBE backoff to grow is
    /// resubscribed as soon as a poll reaches it again, and the backoff restarts.
    /// A poll that succeeds without a failure before it changes nothing.
    #[test]
    fn recovered_polls_resubscribe_at_once() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        let actions = m.handle(Input::Start { blocked: false }, t0);
        fail_all(&mut m, actions, t0);
        // Gone for five minutes, then answering: the first poll after that succeeds.
        loop {
            let now = m.next_deadline().unwrap();
            let actions = m.handle(Input::Tick, now);
            let last = now >= t0 + secs(300) && actions.contains(&Action::Poll);
            fail_all(&mut m, actions, now);
            if last {
                break;
            }
        }
        assert!(
            m.failures >= 6,
            "backoff has grown: {} failures",
            m.failures
        );
        let now = m.next_deadline().unwrap();
        let actions = m.handle(Input::Tick, now);
        assert!(actions.contains(&Action::Poll), "{actions:?}");

        assert_eq!(
            m.handle(Input::Polled, now),
            [Action::DeliverPolled, Action::Subscribe]
        );
        assert_eq!(m.handle(Input::SubscribeFailed, now), [], "still polling");
        assert_eq!(
            m.next_deadline(),
            Some(now + secs(2)),
            "the backoff starts over"
        );
        assert_eq!(
            m.handle(Input::Polled, now),
            [Action::DeliverPolled],
            "polls that never failed do not resubscribe"
        );
    }

    #[test]
    fn retry_backoff_doubles_up_to_the_cap() {
        let t = timing();
        let delays: Vec<u64> = (1..=9).map(|f| t.retry_backoff(f).as_secs()).collect();
        assert_eq!(delays, [2, 4, 8, 16, 32, 64, 128, 150, 150]);
        assert_eq!(t.retry_backoff(u32::MAX), secs(150));
    }

    #[test]
    fn renewal_goes_out_when_due_and_is_rescheduled() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(notified(), t0);
        assert_eq!(
            m.handle(Input::Tick, t0 + secs(900)),
            [Action::Renew(SID.into())]
        );
        assert_eq!(m.next_deadline(), None, "nothing while the RENEW is out");
        assert!(m
            .handle(
                Input::Renewed {
                    renew_in: secs(900)
                },
                t0 + secs(901)
            )
            .is_empty());
        assert_eq!(m.next_deadline(), Some(t0 + secs(1801)));
    }

    /// A RENEW that fails for a reason other than a forgotten SID is retried with
    /// backoff, and does not poll: the subscription may well still be live.
    #[test]
    fn a_failed_renewal_backs_off_without_polling() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(notified(), t0);
        m.handle(Input::Tick, t0 + secs(900));
        assert!(m
            .handle(Input::RenewFailed { gone: false }, t0 + secs(900))
            .is_empty());
        assert!(!m.is_polling());
        assert_eq!(m.next_deadline(), Some(t0 + secs(902)));
        m.handle(Input::Tick, t0 + secs(902));
        m.handle(Input::RenewFailed { gone: false }, t0 + secs(902));
        assert_eq!(m.next_deadline(), Some(t0 + secs(906)), "doubled");
    }

    /// A 412 or an expired subscription resubscribes at once; polling starts only if
    /// that SUBSCRIBE fails too, and stops again at the next NOTIFY.
    #[test]
    fn a_forgotten_sid_resubscribes_and_polls_only_if_that_fails() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(notified(), t0);
        m.handle(Input::Tick, t0 + secs(900));
        assert_eq!(
            m.handle(Input::RenewFailed { gone: true }, t0 + secs(900)),
            [Action::Unbind(SID.into()), Action::Subscribe]
        );
        assert!(!m.is_polling());
        assert_eq!(
            m.handle(Input::SubscribeFailed, t0 + secs(901)),
            [Action::StartPolling]
        );
        assert_eq!(m.sid(), None);
    }

    #[test]
    fn resubscribing_rearms_the_first_notify_check() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(notified(), t0);
        m.handle(Input::Tick, t0 + secs(900));
        m.handle(Input::RenewFailed { gone: true }, t0 + secs(900));
        m.handle(
            Input::Subscribed {
                sid: "uuid:sid-2".into(),
                renew_in: secs(900),
            },
            t0 + secs(900),
        );
        assert_eq!(
            m.handle(Input::Tick, t0 + secs(901)),
            [Action::StartPolling, Action::Poll],
            "the new SID must prove itself too"
        );
        m.handle(Input::Polled, t0 + secs(901));
        assert_eq!(
            m.handle(Input::Tick, t0 + secs(915)),
            [Action::ReportSilent, Action::Poll]
        );
    }

    /// L2: polling never gives up; it backs off to the cap and recovers.
    #[test]
    fn polling_backs_off_on_errors_and_never_stops() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        m.handle(Input::Start { blocked: true }, t0);
        let mut now = t0 + secs(5);
        let mut gaps = Vec::new();
        for _ in 0..8 {
            assert_eq!(m.handle(Input::Tick, now), [Action::Poll]);
            m.handle(Input::PollFailed, now);
            let next = m.next_deadline().unwrap();
            gaps.push((next - now).as_secs());
            now = next;
        }
        assert_eq!(gaps, [10, 20, 30, 30, 30, 30, 30, 30]);
        assert!(m.is_polling());
        assert_eq!(m.handle(Input::Tick, now), [Action::Poll]);
        assert_eq!(m.handle(Input::Polled, now), [Action::DeliverPolled]);
        assert_eq!(
            m.next_deadline(),
            Some(now + secs(5)),
            "back to the interval"
        );
    }

    #[test]
    fn poll_delay_backs_off_to_the_cap() {
        let t = timing();
        let delays: Vec<u64> = (0..6).map(|e| t.poll_delay(e).as_secs()).collect();
        assert_eq!(delays, [5, 10, 20, 30, 30, 30]);
        assert_eq!(t.poll_delay(u32::MAX), secs(30));
    }

    #[test]
    fn close_unbinds_and_unsubscribes_then_finishes() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        assert_eq!(
            m.handle(Input::Close, t0),
            [Action::Unbind(SID.into()), Action::Unsubscribe(SID.into())]
        );
        assert!(!m.is_finished(), "UNSUBSCRIBE still out");
        assert_eq!(m.handle(Input::Unsubscribed, t0), []);
        assert!(m.is_finished());
        assert_eq!(m.next_deadline(), None);
    }

    /// A SUBSCRIBE in flight at `Close` is undone when it lands, and never routed.
    #[test]
    fn close_during_subscribe_unsubscribes_what_lands() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        m.handle(Input::Start { blocked: false }, t0);
        assert_eq!(m.handle(Input::Close, t0), []);
        assert!(!m.is_finished());
        let landed = Input::Subscribed {
            sid: SID.into(),
            renew_in: secs(900),
        };
        assert_eq!(m.handle(landed, t0), [Action::Unsubscribe(SID.into())]);
        m.handle(Input::Unsubscribed, t0);
        assert!(m.is_finished());
    }

    #[test]
    fn close_during_renewal_waits_for_it() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(notified(), t0);
        m.handle(Input::Tick, t0 + secs(900));
        assert_eq!(m.handle(Input::Close, t0 + secs(900)), []);
        assert_eq!(
            m.handle(
                Input::Renewed {
                    renew_in: secs(900)
                },
                t0 + secs(901)
            ),
            [Action::Unbind(SID.into()), Action::Unsubscribe(SID.into())]
        );
    }

    /// A poll in flight at `Close` is waited for and then dropped.
    #[test]
    fn close_waits_for_a_poll_in_flight_and_drops_it() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        m.handle(Input::Start { blocked: false }, t0);
        m.handle(Input::SubscribeFailed, t0);
        m.handle(Input::Tick, t0 + secs(2));
        m.handle(Input::SubscribeFailed, t0 + secs(2));
        assert_eq!(m.handle(Input::Tick, t0 + secs(5)), [Action::Poll]);
        assert_eq!(m.handle(Input::Close, t0 + secs(5)), [Action::StopPolling]);
        assert!(!m.is_finished(), "the poll is still out");
        assert_eq!(m.handle(Input::Polled, t0 + secs(6)), [], "not delivered");
        assert!(m.is_finished());
    }

    /// L6: a restarted device is renewed now, not at the scheduled time. A forgotten SID
    /// then fails with 412, which resubscribes at once.
    #[test]
    fn a_restart_renews_now() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(notified(), t0 + secs(1));
        let at = t0 + secs(60);
        assert_eq!(m.handle(Input::Restarted, at), [Action::Renew(SID.into())]);
        assert_eq!(
            m.handle(Input::RenewFailed { gone: true }, at),
            [Action::Unbind(SID.into()), Action::Subscribe]
        );
        assert!(!m.is_polling());
    }

    /// A BootSeq change without a reboot (a network rejoin) costs one RENEW, which
    /// succeeds and keeps the SID.
    #[test]
    fn a_restart_that_kept_the_sid_renews_and_carries_on() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(notified(), t0 + secs(1));
        let at = t0 + secs(60);
        m.handle(Input::Restarted, at);
        assert_eq!(
            m.handle(
                Input::Renewed {
                    renew_in: secs(150)
                },
                at
            ),
            []
        );
        assert_eq!(m.sid(), Some(SID));
        assert_eq!(m.next_deadline(), Some(at + secs(150)));
    }

    /// With a RENEW already out, a restart sends nothing more: that RENEW's answer
    /// decides, and only one GENA request runs at a time.
    #[test]
    fn a_restart_during_a_renew_waits_for_it() {
        let t0 = Instant::now();
        let mut m = subscribed(t0);
        m.handle(notified(), t0 + secs(1));
        assert_eq!(
            m.handle(Input::Tick, t0 + secs(900)),
            [Action::Renew(SID.into())]
        );
        assert_eq!(m.handle(Input::Restarted, t0 + secs(900)), []);
    }

    /// A device that was unreachable, so the registration polls and backs off before
    /// the next SUBSCRIBE, is retried at once when it comes back.
    #[test]
    fn a_restart_cuts_the_subscribe_backoff_short() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        m.handle(Input::Start { blocked: false }, t0);
        m.handle(Input::SubscribeFailed, t0);
        assert_eq!(m.next_deadline(), Some(t0 + secs(2)));
        assert_eq!(
            m.handle(Input::Restarted, t0 + secs(1)),
            [Action::Subscribe]
        );
    }

    /// A SUBSCRIBE in flight answers for the device as it is now; a closing
    /// registration starts nothing.
    #[test]
    fn a_restart_while_subscribing_or_closing_does_nothing() {
        let t0 = Instant::now();
        let mut m = Machine::new(timing(), t0);
        m.handle(Input::Start { blocked: false }, t0);
        assert_eq!(m.handle(Input::Restarted, t0), []);

        let mut m = subscribed(t0);
        m.handle(Input::Close, t0);
        assert_eq!(m.handle(Input::Restarted, t0), []);
    }

    /// The invariant, over every sequence of up to five inputs after `Start`: until
    /// `Close`, the registration is always subscribing, subscribed or polling.
    /// Inputs arrive in any order, including results nothing asked for, and each one
    /// lands a little later than the last, with a `Tick`.
    #[test]
    fn never_held_with_nothing() {
        let alphabet = [
            Input::Subscribed {
                sid: SID.into(),
                renew_in: secs(1),
            },
            Input::SubscribeFailed,
            Input::Renewed { renew_in: secs(1) },
            Input::RenewFailed { gone: false },
            Input::RenewFailed { gone: true },
            Input::Unsubscribed,
            notified(),
            Input::Polled,
            Input::PollFailed,
            Input::Tick,
            Input::Restarted,
        ];
        let t0 = Instant::now();
        let mut checked = 0usize;
        let mut stack: Vec<Vec<usize>> = vec![vec![]];
        while let Some(seq) = stack.pop() {
            for blocked in [false, true] {
                let mut m = Machine::new(timing(), t0);
                m.handle(Input::Start { blocked }, t0);
                assert!(m.is_covered());
                let mut now = t0;
                for &i in &seq {
                    now += secs(20);
                    m.handle(alphabet[i].clone(), now);
                    m.handle(Input::Tick, now);
                    assert!(
                        m.is_covered(),
                        "uncovered after {:?} (blocked: {blocked})",
                        seq.iter().map(|&i| &alphabet[i]).collect::<Vec<_>>()
                    );
                }
                checked += 1;
            }
            if seq.len() < 5 {
                for i in 0..alphabet.len() {
                    let mut next = seq.clone();
                    next.push(i);
                    stack.push(next);
                }
            }
        }
        assert!(checked > 200_000, "checked {checked} sequences");
    }
}
