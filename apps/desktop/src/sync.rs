//! The sync worker: one thread that syncs on start, 2 s after the last
//! local change (debounce), on request, and every 5 minutes while the app
//! is open (SYNC_DESIGN §8.7, §8.8). It also runs sign-in, which blocks on
//! the network and the browser, and on-demand media downloads.
//!
//! The worker has its own connection to the account database, so a sync
//! that waits on the network never blocks the UI's connection; events go
//! back to the UI on a channel the window awaits.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use inza_core::Store;

use crate::account::Account;
use crate::net::{self, Prompt, SyncSummary};

const DEBOUNCE: Duration = Duration::from_secs(2);
const PERIOD: Duration = Duration::from_secs(5 * 60);

enum Trigger {
    Now,
    Changed,
    SignIn(String),
    Fetch(Vec<String>),
}

/// What the worker reports to the UI.
#[derive(Debug)]
pub enum Event {
    Started,
    Finished(Result<SyncSummary, String>),
    Prompt(Prompt),
    SignedIn(Result<String, String>),
    /// Blobs a shown card needed arrived.
    MediaFetched,
}

#[derive(Clone)]
pub struct SyncHandle {
    tx: mpsc::Sender<Trigger>,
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

    pub fn sign_in(&self, user: String) {
        let _ = self.tx.send(Trigger::SignIn(user));
    }

    /// Download these blobs (SHA-256 hex) now: a shown card needs them.
    pub fn fetch(&self, hashes: Vec<String>) {
        let _ = self.tx.send(Trigger::Fetch(hashes));
    }
}

pub fn start(acct: Arc<Mutex<Account>>) -> (SyncHandle, UnboundedReceiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let (etx, erx) = unbounded();
    std::thread::Builder::new()
        .name("inza-sync".into())
        .spawn(move || worker(rx, etx, acct))
        .expect("sync thread");
    (SyncHandle { tx }, erx)
}

fn worker(
    rx: mpsc::Receiver<Trigger>,
    events: UnboundedSender<Event>,
    acct: Arc<Mutex<Account>>,
) {
    // Opened on this thread: the worker's own connection (WAL).
    let mut store: Option<Store> = None;
    let mut due = Some(Instant::now());
    let mut periodic = Instant::now() + PERIOD;
    loop {
        let wake = due.map_or(periodic, |d| d.min(periodic));
        let wait = wake.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok(Trigger::Now) => due = Some(Instant::now()),
            Ok(Trigger::Changed) => due = Some(Instant::now() + DEBOUNCE),
            Ok(Trigger::SignIn(user)) => {
                let tx = events.clone();
                let prompt = move |p: Prompt| {
                    let _ = tx.unbounded_send(Event::Prompt(p));
                };
                let r = net::login(&acct, &user, &prompt).map(|me| {
                    me["account"].as_str().unwrap_or(user.as_str()).to_string()
                });
                let ok = r.is_ok();
                if events.unbounded_send(Event::SignedIn(r)).is_err() {
                    return;
                }
                if ok {
                    due = Some(Instant::now());
                }
            }
            Ok(Trigger::Fetch(hashes)) => {
                if acct.lock().unwrap().signed_in() {
                    let r = own(&mut store, &acct).and_then(|s| net::fetch_media(&acct, s, &hashes));
                    match r {
                        Ok(n) if n > 0 => {
                            if events.unbounded_send(Event::MediaFetched).is_err() {
                                return;
                            }
                        }
                        Ok(_) => {}
                        Err(e) => eprintln!("inza-desktop: {e}"),
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        if due.is_some_and(|d| d <= now) || periodic <= now {
            due = None;
            periodic = now + PERIOD;
            if !acct.lock().unwrap().signed_in() {
                continue;
            }
            if events.unbounded_send(Event::Started).is_err() {
                return;
            }
            let r = own(&mut store, &acct).and_then(|s| net::sync(&acct, s));
            if events.unbounded_send(Event::Finished(r)).is_err() {
                return;
            }
        }
    }
}

/// The worker's connection, opened on first use.
fn own<'a>(store: &'a mut Option<Store>, acct: &Mutex<Account>) -> Result<&'a mut Store, String> {
    if store.is_none() {
        *store = Some(acct.lock().unwrap().open_store()?);
    }
    Ok(store.as_mut().expect("opened"))
}
