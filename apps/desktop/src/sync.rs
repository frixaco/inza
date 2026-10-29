//! The sync worker: one thread with its own connection to the account
//! database, so a sync that waits on the network never blocks the UI. It
//! also runs sign-in, which blocks on the network and the browser, and
//! on-demand media downloads. Events go back to the UI on a channel the
//! app awaits.
//!
//! When it syncs (SYNC_DESIGN §8.7, §8.8, §9.7):
//! - on start, on request, and when the app goes to the background or
//!   comes back;
//! - 2 s after the last local change (debounce);
//! - every 5 minutes;
//! - after a failure, again with exponential backoff and full jitter
//!   (1 s base, 5 minute cap), never before the server's `Retry-After`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use inza_core::Store;

use crate::account::Account;
use crate::net::{self, Prompt};
use crate::state::{SyncError, SyncErrorKind, lock};

const DEBOUNCE: Duration = Duration::from_secs(2);
const PERIOD: Duration = Duration::from_secs(5 * 60);
const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_CAP: Duration = Duration::from_secs(5 * 60);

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
            due: Some(now),
            debounce: None,
            periodic: now + PERIOD,
            failures: 0,
        }
    }

    fn wake(&self) -> Instant {
        [self.due, self.debounce]
            .into_iter()
            .flatten()
            .fold(self.periodic, Instant::min)
    }

    fn now(&mut self, now: Instant) {
        self.due = Some(now);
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
            self.due = Some(now + wait.max(e.retry_after.unwrap_or_default()));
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
        }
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
            let wait = timer.wake().saturating_duration_since(Instant::now());
            match rx.recv_timeout(wait) {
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
            if !timer.take(Instant::now()) || !self.signed_in() {
                continue;
            }
            if !self.send(Event::Started) {
                return;
            }
            let acct = self.acct.clone();
            let r = self
                .store()
                .map_err(|e| SyncError::new(SyncErrorKind::Failed, e))
                .and_then(|s| net::sync(&acct, s));
            timer.finished(r.as_ref().map(|_| ()), Instant::now(), jitter());
            if !self.send(Event::Finished(r)) {
                return;
            }
        }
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

    #[test]
    fn a_failure_that_needs_the_learner_waits_for_the_next_trigger() {
        let t0 = Instant::now();
        let mut t = Timer::new(t0);
        assert!(t.take(t0));
        let e = SyncError::new(SyncErrorKind::NeedsAction, "Sign in again.");
        t.finished(Err(&e), t0, 0.0);
        assert_eq!(t.wake(), t0 + PERIOD);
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
