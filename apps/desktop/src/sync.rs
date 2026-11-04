//! The sync worker: one thread with its own connection to the account
//! database, so a sync that waits on the network never blocks the UI. It
//! also runs sign-in, which blocks on the network and the browser, and
//! on-demand media downloads. Events go back to the UI on a channel the
//! app awaits.
//!
//! When it syncs (SYNC_DESIGN §8.7, §8.8, §9.7):
//! - on start, on request, and when the app goes to the background or
//!   comes back;
//! - when the computer wakes from sleep (the live socket is opened anew);
//! - 2 s after the last local change (debounce);
//! - every 5 minutes while the live socket is closed;
//! - after a failure, again with exponential backoff and full jitter
//!   (1 s base, 5 minute cap), never before the server's `Retry-After`.
//!
//! The live socket (§8.7, live.rs) opens after a `POST /v1/sync` that
//! reaches the server's head. While it is open, each sync round is one
//! socket message, and the server pushes other devices' events, which the
//! core applies when they follow the device cursor. Anything the socket
//! cannot finish (no reply in 15 s, a snapshot, a new device ID, a repair,
//! three rounds that leave more to do) falls back to one `POST`. When the
//! socket fails, the next round is a `POST`, and the socket opens again
//! after a successful one, with the same backoff; 4001 (token expired)
//! opens it again at once.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use inza_core::Store;

use inza_core::sync::device::Next;

use crate::account::Account;
use crate::live::{Closed, Live, is_reply};
use crate::lock;
use crate::net::{self, Prompt};

const DEBOUNCE: Duration = Duration::from_secs(2);
const PERIOD: Duration = Duration::from_secs(5 * 60);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_CAP: Duration = Duration::from_secs(5 * 60);
/// The longest wait a server's `Retry-After` gets.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60 * 60);
/// While the live socket is open, the worker reads it this often: a push
/// waits at most this long (SYNC §1 allows 2 s), and an idle app wakes 4
/// times a second, not 50.
const LIVE_POLL: Duration = Duration::from_millis(250);
/// A live request without a reply in this time falls back to POST.
const LIVE_REPLY: Duration = Duration::from_secs(15);
/// Socket rounds in a row that end with more to do before POST takes over.
const MAX_LIVE_ROUNDS: u32 = 3;
/// Signed in, the worker looks at least this often whether the computer
/// slept ([`woke`]).
const WAKE_CHECK: Duration = Duration::from_secs(5);
/// The wall clock moved this much more than the awake time: the
/// computer slept (or the clock was set ahead).
const SLEPT: Duration = Duration::from_secs(30);

/// Whether the computer slept between two looks at the clocks: the wall
/// clock moved more than the awake time ([`awake_time`]). After a sleep
/// the live socket is likely dead without a close (the server or a router
/// dropped it meanwhile), and a pending timer may count only the time
/// awake.
fn woke(awake: Duration, wall: Option<Duration>) -> bool {
    wall.is_some_and(|w| w > awake + SLEPT)
}

/// The time the computer was awake, from a fixed start: a clock that
/// stops while the computer sleeps. On macOS (`CLOCK_UPTIME_RAW`) and
/// Linux (`CLOCK_MONOTONIC`) that is `Instant`. On Windows `Instant` is
/// `QueryPerformanceCounter`, which counts sleep and hibernation too
/// (Microsoft, "Acquiring high-resolution time stamps"), so a sleep would
/// go unnoticed; `QueryUnbiasedInterruptTime` counts only the working
/// state, in units of 100 ns.
#[cfg(windows)]
fn awake_time() -> Duration {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryUnbiasedInterruptTime(unbiased_time: *mut u64) -> i32;
    }
    let mut t = 0u64;
    // SAFETY: the function writes one u64 to the pointer it is given.
    unsafe { QueryUnbiasedInterruptTime(&mut t) };
    Duration::from_nanos(t.saturating_mul(100))
}

#[cfg(not(windows))]
fn awake_time() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

/// Why a sync failed, for the learner.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncError {
    pub kind: SyncErrorKind,
    pub message: String,
    /// The server's `Retry-After`: the next try waits at least this long.
    pub retry_after: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncErrorKind {
    /// The server could not be reached.
    Offline,
    /// The server or the local database failed; it may pass.
    Failed,
    /// Only the learner can fix it: sign in again, update Inza.
    NeedsAction,
}

impl SyncError {
    pub fn new(kind: SyncErrorKind, message: impl Into<String>) -> SyncError {
        SyncError {
            kind,
            message: message.into(),
            retry_after: None,
        }
    }

    /// Whether trying again later can succeed without the learner.
    pub fn retry(&self) -> bool {
        self.kind != SyncErrorKind::NeedsAction
    }
}

enum Trigger {
    Now,
    Changed,
    /// The name, and the attempt number.
    SignIn(String, u64),
    Fetch(Vec<String>),
}

/// What the worker reports to the UI.
#[derive(Debug)]
pub enum Event {
    Started,
    Finished(Result<(), SyncError>),
    /// What sign-in attempt `.0` asks the app to show.
    Prompt(u64, Prompt),
    /// Sign-in attempt `.0` ended.
    SignedIn(u64, Result<(), String>),
    /// Blobs a shown card needed arrived.
    MediaFetched,
}

#[derive(Clone)]
pub struct SyncHandle {
    tx: mpsc::Sender<Trigger>,
    /// Sign-in attempts up to this number are cancelled.
    cancelled: Arc<AtomicU64>,
}

impl SyncHandle {
    /// Sync as soon as possible.
    pub fn now(&self) {
        let _ = self.tx.send(Trigger::Now);
    }

    /// A local change: sync 2 s after the last one.
    pub fn changed(&self) {
        let _ = self.tx.send(Trigger::Changed);
    }

    /// Starts sign-in attempt `attempt`. Attempt numbers grow; each one
    /// is cancelled on its own, so cancelling an attempt and starting the
    /// next one at once cannot leave the first one waiting.
    pub fn sign_in(&self, user: String, attempt: u64) {
        let _ = self.tx.send(Trigger::SignIn(user, attempt));
    }

    /// Stops sign-in attempt `attempt` (and earlier ones) if it waits for
    /// the browser or a device code, or has not started.
    pub fn cancel_sign_in(&self, attempt: u64) {
        self.cancelled.fetch_max(attempt, Ordering::SeqCst);
    }

    /// Download these blobs (SHA-256 hex) now: a shown card needs them.
    pub fn fetch(&self, hashes: Vec<String>) {
        let _ = self.tx.send(Trigger::Fetch(hashes));
    }
}

pub fn start(acct: Arc<Mutex<Account>>) -> (SyncHandle, UnboundedReceiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let (etx, erx) = unbounded();
    let cancelled = Arc::new(AtomicU64::new(0));
    let worker_cancelled = cancelled.clone();
    std::thread::Builder::new()
        .name("inza-sync".into())
        .spawn(move || Worker::new(acct, etx, worker_cancelled).run(rx))
        .expect("spawn the sync thread");
    (SyncHandle { tx, cancelled }, erx)
}

/// When the next sync is due.
#[derive(Debug)]
struct Timer {
    /// The live socket is open: no periodic sync (§8.8).
    live: bool,
    /// A sync asked for: a trigger or a retry.
    due: Option<Instant>,
    /// 2 s after the last local change.
    debounce: Option<Instant>,
    /// The periodic sync.
    periodic: Instant,
    /// Failures in a row, for the backoff.
    failures: u32,
}

impl Timer {
    fn new(now: Instant) -> Timer {
        Timer {
            live: false,
            due: Some(now),
            debounce: None,
            periodic: now + PERIOD,
            failures: 0,
        }
    }

    fn wake(&self) -> Instant {
        let periodic = if self.live {
            Instant::now() + PERIOD
        } else {
            self.periodic
        };
        [self.due, self.debounce]
            .into_iter()
            .flatten()
            .fold(periodic, Instant::min)
    }

    fn now(&mut self, now: Instant) {
        self.due = Some(now);
    }

    /// A sync at `t` at the latest.
    fn at(&mut self, t: Instant) {
        self.due = Some(self.due.map_or(t, |d| d.min(t)));
    }

    /// A local change: each one restarts the debounce.
    fn changed(&mut self, now: Instant) {
        self.debounce = Some(now + DEBOUNCE);
    }

    /// Whether a sync runs now; if so, the timer resets.
    fn take(&mut self, now: Instant) -> bool {
        if self.wake() > now {
            return false;
        }
        self.due = None;
        self.debounce = None;
        self.periodic = now + PERIOD;
        true
    }

    /// After a sync: `Ok`, or the error. A failure that can pass on its
    /// own (network, server error) tries again with backoff, but not
    /// before the server's `Retry-After`. `jitter` is in [0, 1).
    fn finished(&mut self, r: Result<(), &SyncError>, now: Instant, jitter: f64) {
        let e = match r {
            Ok(()) => {
                self.failures = 0;
                return;
            }
            Err(e) => e,
        };
        self.failures = self.failures.saturating_add(1);
        if e.retry() {
            let wait = backoff_cap(self.failures).mul_f64(jitter);
            let asked = e.retry_after.unwrap_or_default().min(MAX_RETRY_AFTER);
            self.due = Some(now + wait.max(asked));
        }
    }
}

/// The backoff window after `failures` failures in a row: 1 s, 2 s, 4 s,
/// … up to 5 minutes.
fn backoff_cap(failures: u32) -> Duration {
    let exp = failures.saturating_sub(1).min(16);
    (BACKOFF_BASE * 2u32.pow(exp)).min(BACKOFF_CAP)
}

fn jitter() -> f64 {
    let mut b = [0u8; 8];
    if getrandom::fill(&mut b).is_err() {
        return 0.5;
    }
    (u64::from_le_bytes(b) >> 11) as f64 / (1u64 << 53) as f64
}

struct Worker {
    acct: Arc<Mutex<Account>>,
    events: UnboundedSender<Event>,
    cancelled: Arc<AtomicU64>,
    /// Opened on first use, on this thread.
    store: Option<Store>,
    /// The live socket, while it is open.
    live: Option<Socket>,
    /// Socket failures in a row, for its reconnect backoff.
    live_failures: u32,
    /// The socket opens again after a successful sync from this time.
    live_after: Instant,
    /// The awake time and the wall clock at the last look, to notice a
    /// sleep ([`woke`]).
    clocks: (Duration, SystemTime),
}

/// The open live socket and the request it waits for.
struct Socket {
    live: Live,
    /// The reply deadline of the request in flight (one at a time, §8.5).
    awaiting: Option<Instant>,
    /// Rounds in a row on the socket that ended with more to do.
    rounds: u32,
    /// A sync was asked for while a request was in flight.
    again: bool,
}

impl Worker {
    fn new(
        acct: Arc<Mutex<Account>>,
        events: UnboundedSender<Event>,
        cancelled: Arc<AtomicU64>,
    ) -> Worker {
        Worker {
            acct,
            events,
            cancelled,
            store: None,
            live: None,
            live_failures: 0,
            live_after: Instant::now(),
            clocks: (awake_time(), SystemTime::now()),
        }
    }

    /// After a sleep: the socket goes (it is likely dead, and a dead one
    /// is noticed only after `DEAD_AFTER` awake), and a sync runs at once
    /// (SYNC §8.8: the network is likely back).
    fn check_wake(&mut self, timer: &mut Timer, now: Instant, clocks: (Duration, SystemTime)) {
        let (awake, wall) = (
            clocks.0.saturating_sub(self.clocks.0),
            clocks.1.duration_since(self.clocks.1).ok(),
        );
        self.clocks = clocks;
        if !woke(awake, wall) {
            return;
        }
        if let Some(s) = self.live.take() {
            s.live.close();
        }
        self.live_after = now;
        timer.now(now);
    }

    fn signed_in(&self) -> bool {
        lock(&self.acct).signed_in()
    }

    /// Sends an event; false when the app is gone.
    fn send(&self, ev: Event) -> bool {
        self.events.unbounded_send(ev).is_ok()
    }

    fn store(&mut self) -> Result<&mut Store, String> {
        if self.store.is_none() {
            let s = lock(&self.acct).open_store()?;
            self.store = Some(s);
        }
        Ok(self.store.as_mut().expect("opened above"))
    }

    fn run(mut self, rx: mpsc::Receiver<Trigger>) {
        let mut timer = Timer::new(Instant::now());
        loop {
            timer.live = self.live.is_some();
            let mut wait = timer
                .wake()
                .saturating_duration_since(Instant::now())
                .min(WAKE_CHECK);
            if self.live.is_some() {
                wait = wait.min(LIVE_POLL);
            }
            // Signed out, nothing is due until a trigger (sign-in, Sync
            // now): wait for it. A timeout here would spin, because the
            // due sync never runs.
            let got = if self.live.is_none() && !self.signed_in() {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                rx.recv_timeout(wait)
            };
            match got {
                Ok(Trigger::Now) => timer.now(Instant::now()),
                Ok(Trigger::Changed) => timer.changed(Instant::now()),
                Ok(Trigger::SignIn(user, attempt)) => {
                    let ok = self.sign_in(&user, attempt);
                    if !self.send(Event::SignedIn(attempt, ok)) {
                        return;
                    }
                    timer.now(Instant::now());
                }
                Ok(Trigger::Fetch(hashes)) => {
                    if !self.fetch(&hashes) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if !self.signed_in() {
                // Signed out: the socket belongs to the old sign-in.
                if let Some(s) = self.live.take() {
                    s.live.close();
                }
                continue;
            }
            self.check_wake(
                &mut timer,
                Instant::now(),
                (awake_time(), SystemTime::now()),
            );
            if !self.poll_live(&mut timer) {
                return;
            }
            timer.live = self.live.is_some();
            if !timer.take(Instant::now()) {
                continue;
            }
            if !self.round(&mut timer) {
                return;
            }
        }
    }

    /// One sync round: a message on the live socket when it is open, else
    /// `POST /v1/sync`. False when the app is gone.
    fn round(&mut self, timer: &mut Timer) -> bool {
        if let Some(s) = &mut self.live
            && s.awaiting.is_some()
        {
            // One request in flight (§8.5); another round after its reply.
            s.again = true;
            return true;
        }
        if !self.send(Event::Started) {
            return false;
        }
        if self.live.is_some() {
            let req = self
                .store()
                .and_then(|s| s.live_request().map_err(|e| e.to_string()));
            let sock = self.live.as_mut().expect("checked above");
            match req.map_err(Closed::Failed).and_then(|r| sock.live.send(r)) {
                Ok(()) => {
                    // The reply finishes the round (poll_live).
                    sock.awaiting = Some(Instant::now() + LIVE_REPLY);
                    return true;
                }
                Err(c) => self.closed(c, timer),
            }
        }
        self.post(timer)
    }

    /// `POST /v1/sync`, then the live socket if it is not open. False when
    /// the app is gone.
    fn post(&mut self, timer: &mut Timer) -> bool {
        let acct = self.acct.clone();
        let r = self
            .store()
            .map_err(|e| SyncError::new(SyncErrorKind::Failed, e))
            .and_then(|s| net::sync(&acct, s));
        timer.finished(r.as_ref().map(|_| ()), Instant::now(), jitter());
        let done = matches!(r, Ok(true));
        if !self.send(Event::Finished(r.map(|_| ()))) {
            return false;
        }
        if done && self.live.is_none() && Instant::now() >= self.live_after {
            self.open_live(timer);
        }
        true
    }

    fn open_live(&mut self, timer: &mut Timer) {
        match net::live(&self.acct) {
            Ok(live) => {
                self.live = Some(Socket {
                    live,
                    awaiting: None,
                    rounds: 0,
                    again: false,
                });
                // The first request registers the socket; then the server
                // pushes.
                timer.now(Instant::now());
            }
            Err(c) => self.closed(c, timer),
        }
    }

    /// The socket is gone or could not open: the next sync goes over
    /// `POST /v1/sync`, and the socket opens again after it, with backoff.
    fn closed(&mut self, why: Closed, timer: &mut Timer) {
        let now = Instant::now();
        if let Some(s) = self.live.take()
            && s.awaiting.is_some()
        {
            // The request in flight has no reply: finish it over POST.
            timer.now(now);
        }
        match why {
            // 4001: open again at once, with the token that the next
            // sync refreshes. A token the socket keeps refusing backs off.
            Closed::TokenExpired if self.live_failures == 0 => {
                self.live_failures = 1;
                self.live_after = now;
                timer.now(now);
            }
            why => {
                eprintln!("inza-desktop: {why:?}");
                self.live_failures = self.live_failures.saturating_add(1);
                self.live_after = now + backoff_cap(self.live_failures).mul_f64(jitter());
                timer.at(self.live_after);
            }
        }
    }

    /// Reads what the socket received and applies it. False when the app
    /// is gone.
    fn poll_live(&mut self, timer: &mut Timer) -> bool {
        loop {
            let Some(s) = &mut self.live else {
                return true;
            };
            if s.awaiting.is_some_and(|d| Instant::now() > d) {
                self.closed(
                    Closed::Failed("the live socket did not answer".into()),
                    timer,
                );
                return true;
            }
            match s.live.poll() {
                Ok(None) => return true,
                Ok(Some(bytes)) => {
                    self.live_failures = 0;
                    if !self.on_message(&bytes, timer) {
                        return false;
                    }
                }
                Err(c) => {
                    self.closed(c, timer);
                    return true;
                }
            }
        }
    }

    /// One message from the socket: the reply to the request in flight,
    /// or a push of other devices' events. False when the app is gone.
    fn on_message(&mut self, bytes: &[u8], timer: &mut Timer) -> bool {
        let reply = self.live.as_ref().is_some_and(|s| s.awaiting.is_some()) && is_reply(bytes);
        let next = self
            .store()
            .and_then(|s| s.live_message(bytes).map_err(|e| e.to_string()));
        let sock = self.live.as_mut().expect("a message comes from the socket");
        if !reply {
            // A push: applied when it follows the device cursor (§8.5),
            // else one sync round fetches what it carried.
            return match next {
                Ok(Next::Done) => self.media_after_live(),
                _ => {
                    timer.now(Instant::now());
                    true
                }
            };
        }
        sock.awaiting = None;
        let again = std::mem::take(&mut sock.again);
        match next {
            Ok(Next::Done) => {
                sock.rounds = 0;
                timer.finished(Ok(()), Instant::now(), 0.0);
                if again {
                    timer.now(Instant::now());
                }
                self.media_after_live()
            }
            // More to send or to pull: another round on the socket, a few
            // times, then POST.
            Ok(Next::Again) if sock.rounds + 1 < MAX_LIVE_ROUNDS => {
                sock.rounds += 1;
                timer.now(Instant::now());
                self.send(Event::Finished(Ok(())))
            }
            // A snapshot, a new device ID, a repair, a backoff, a pulled
            // kind this version cannot read, or an error: POST handles it.
            _ => {
                sock.rounds = 0;
                self.post(timer)
            }
        }
    }

    /// After the socket applied events: media, then the UI reloads.
    fn media_after_live(&mut self) -> bool {
        let acct = self.acct.clone();
        let r = self
            .store()
            .map_err(|e| SyncError::new(SyncErrorKind::Failed, e))
            .and_then(|s| net::sync_media(&acct, s));
        if let Err(e) = &r {
            eprintln!("inza-desktop: media: {}", e.message);
        }
        // A media failure does not undo the events; the next sync retries.
        self.send(Event::Finished(Ok(())))
    }

    fn sign_in(&mut self, user: &str, attempt: u64) -> Result<(), String> {
        let tx = self.events.clone();
        let prompt = move |p: Prompt| {
            let _ = tx.unbounded_send(Event::Prompt(attempt, p));
        };
        let cancelled = self.cancelled.clone();
        let cancel = move || cancelled.load(Ordering::SeqCst) >= attempt;
        if cancel() {
            return Err(net::CANCELLED.into());
        }
        // A new sign-in may be another account: the old socket goes.
        if let Some(s) = self.live.take() {
            s.live.close();
        }
        net::login(&self.acct, user, &prompt, &cancel)
    }

    /// Downloads blobs a shown card needs. False when the app is gone.
    fn fetch(&mut self, hashes: &[String]) -> bool {
        if !self.signed_in() {
            return true;
        }
        let acct = self.acct.clone();
        match self
            .store()
            .and_then(|s| net::fetch_media(&acct, s, hashes))
        {
            Ok(0) => true,
            Ok(_) => self.send(Event::MediaFetched),
            Err(e) => {
                eprintln!("inza-desktop: {e}");
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn failed() -> SyncError {
        SyncError::new(SyncErrorKind::Failed, "HTTP 500")
    }

    #[test]
    fn syncs_at_start_then_every_five_minutes() {
        let t0 = Instant::now();
        let mut t = Timer::new(t0);
        assert!(t.take(t0));
        t.finished(Ok(()), t0, 0.0);
        assert!(!t.take(t0 + secs(299)));
        assert_eq!(t.wake(), t0 + PERIOD);
        assert!(t.take(t0 + secs(300)));
    }

    #[test]
    fn a_change_waits_for_the_debounce_and_each_change_restarts_it() {
        let t0 = Instant::now();
        let mut t = Timer::new(t0);
        assert!(t.take(t0));
        t.finished(Ok(()), t0, 0.0);
        t.changed(t0 + secs(10));
        t.changed(t0 + secs(11));
        assert!(!t.take(t0 + secs(12)));
        assert!(t.take(t0 + secs(13)));
    }

    #[test]
    fn failures_back_off_exponentially_up_to_five_minutes() {
        assert_eq!(backoff_cap(1), secs(1));
        assert_eq!(backoff_cap(2), secs(2));
        assert_eq!(backoff_cap(5), secs(16));
        assert_eq!(backoff_cap(9), secs(256));
        assert_eq!(backoff_cap(10), secs(300));
        assert_eq!(backoff_cap(1000), secs(300));

        let t0 = Instant::now();
        let mut t = Timer::new(t0);
        assert!(t.take(t0));
        for n in 1..=4 {
            t.finished(Err(&failed()), t0, 0.999);
            let wait = t.wake() - t0;
            assert!(
                wait < backoff_cap(n) && wait > backoff_cap(n).mul_f64(0.99),
                "{n}: {wait:?}"
            );
        }
        t.finished(Ok(()), t0, 0.5);
        assert_eq!(t.failures, 0);
    }

    /// The server's Retry-After counts, but a huge one (a broken proxy)
    /// neither panics the sync thread (an `Instant` overflow stopped sync
    /// until the app restarted) nor stops sync for longer than an hour.
    #[test]
    fn a_huge_retry_after_waits_an_hour_at_most() {
        let t0 = Instant::now();
        let mut t = Timer::new(t0);
        assert!(t.take(t0));
        let e = SyncError {
            retry_after: Some(Duration::from_millis(u64::MAX)),
            ..failed()
        };
        t.finished(Err(&e), t0, 0.5);
        assert_eq!(t.due, Some(t0 + MAX_RETRY_AFTER));
    }

    #[test]
    fn a_failure_that_needs_the_learner_waits_for_the_next_trigger() {
        let t0 = Instant::now();
        let mut t = Timer::new(t0);
        assert!(t.take(t0));
        let e = SyncError::new(SyncErrorKind::NeedsAction, "Sign in again.");
        t.finished(Err(&e), t0, 0.0);
        assert_eq!(t.wake(), t0 + PERIOD);
    }

    /// After a sleep the worker syncs at once instead of waiting out a
    /// timer that counted only the time awake. A clock set back, or time
    /// passing as usual, changes nothing.
    #[test]
    fn a_sleep_syncs_at_once() {
        let (tx, _rx) = unbounded();
        let dir = crate::tests::TempDir::new();
        let mut w = Worker::new(
            Arc::new(Mutex::new(Account::open(dir.0.clone()).unwrap())),
            tx,
            Arc::new(AtomicU64::new(0)),
        );
        let (t0, a0, s0) = (Instant::now(), secs(100), SystemTime::now());
        w.clocks = (a0, s0);
        let mut t = Timer::new(t0);
        assert!(t.take(t0));
        t.finished(Ok(()), t0, 0.0);
        // Five seconds on both clocks; then the clock set back an hour.
        w.check_wake(&mut t, t0 + secs(5), (a0 + secs(5), s0 + secs(5)));
        w.check_wake(&mut t, t0 + secs(10), (a0 + secs(10), s0 - secs(3600)));
        assert!(!t.take(t0 + secs(10)));
        // Eight hours asleep: five seconds awake.
        w.check_wake(&mut t, t0 + secs(15), (a0 + secs(15), s0 + secs(8 * 3600)));
        assert!(t.take(t0 + secs(15)));
    }

    #[test]
    fn a_change_does_not_push_back_a_sooner_retry() {
        let t0 = Instant::now();
        let mut t = Timer::new(t0);
        assert!(t.take(t0));
        t.finished(Err(&failed()), t0, 0.1); // retry in 0.1 s
        t.changed(t0);
        assert!(t.wake() < t0 + secs(1));
    }
}
