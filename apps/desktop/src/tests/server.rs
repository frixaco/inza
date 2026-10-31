//! A real server for the tests in live.rs and faults.rs: `inza-server`
//! with its dev issuer, on the Postgres and MinIO that
//! `apps/desktop/scripts/test-server.sh` starts, behind a TCP proxy that
//! can cut, stall, delay, and answer for the server. The presigned media
//! URLs name a second proxy in front of MinIO, so media transfers can fail
//! too.
//!
//! The tests run only when `INZA_TEST_PG` (a Postgres URL) and
//! `INZA_TEST_S3` (the MinIO URL) are set; else they pass without doing
//! anything. `INZA_TEST_SERVER_BIN` overrides the server binary (default
//! `target/debug/inza-server`, built with `--features dev-issuer`; the
//! script uses a release build, since a debug server needs minutes for the
//! large pushes of faults.rs).

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;
use inza_core::Store;

use super::TempDir;
use crate::account::Account;
use crate::sync::{self, Event, SyncHandle};

/// A free port in this app's range, from the top (the fake servers of
/// sync.rs take them from the bottom).
fn free_port() -> u16 {
    static NEXT: AtomicU64 = AtomicU64::new(18699);
    loop {
        let p = NEXT.fetch_sub(1, Ordering::SeqCst) as u16;
        assert!(p >= 18630, "out of test ports");
        if TcpListener::bind(("127.0.0.1", p)).is_ok() {
            return p;
        }
    }
}

/// The compose stack's Postgres and MinIO, if the tests should run.
pub fn stack() -> Option<(String, String)> {
    match (std::env::var("INZA_TEST_PG"), std::env::var("INZA_TEST_S3")) {
        (Ok(pg), Ok(s3)) => Some((pg, s3)),
        _ => {
            eprintln!("skipped: set INZA_TEST_PG and INZA_TEST_S3 (scripts/test-server.sh)");
            None
        }
    }
}

pub struct Server {
    /// The server's own URL (no proxy).
    pub direct: String,
    /// The proxy in front of the server: what devices use.
    pub proxy: Proxy,
    /// The proxy in front of MinIO, named by presigned URLs.
    pub s3_proxy: Proxy,
    port: u16,
    env: Vec<(String, String)>,
    child: Option<Child>,
}

impl Server {
    /// A server with these extra environment variables (such as a rate
    /// limit). `None` when the stack is not configured.
    pub fn start(extra: &[(&str, &str)]) -> Option<Server> {
        let (pg, s3) = stack()?;
        let port = free_port();
        let s3_proxy = Proxy::start(s3.trim_start_matches("http://"));
        let direct = format!("http://127.0.0.1:{port}");
        let mut env: Vec<(String, String)> = [
            ("PORT", port.to_string()),
            ("BIND", "127.0.0.1".into()),
            ("PUBLIC_URL", direct.clone()),
            ("DATABASE_URL", pg),
            ("DATABASE_MAX_CONNECTIONS", "5".into()),
            ("S3_ENDPOINT", s3),
            ("S3_PUBLIC_ENDPOINT", s3_proxy.url.clone()),
            ("S3_BUCKET", "inza-media".into()),
            ("S3_ACCESS_KEY_ID", "inza".into()),
            ("S3_SECRET_ACCESS_KEY", "inza-secret".into()),
            ("S3_REGION", "us-east-1".into()),
            ("S3_CREATE_BUCKET", "1".into()),
            ("DEV_ISSUER", "1".into()),
            ("RUST_LOG", "warn".into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let proxy = Proxy::start(&format!("127.0.0.1:{port}"));
        let mut s = Server {
            direct,
            proxy,
            s3_proxy,
            port,
            env,
            child: None,
        };
        s.spawn();
        Some(s)
    }

    fn bin() -> PathBuf {
        std::env::var_os("INZA_TEST_SERVER_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/inza-server")
            })
    }

    /// Starts the server and waits until it listens. One server starts at
    /// a time: two first starts on a new database race in the server's
    /// own setup (the dev issuer's `CREATE TABLE IF NOT EXISTS`, the
    /// bucket's create), and the loser exits.
    fn spawn(&mut self) {
        static STARTING: Mutex<()> = Mutex::new(());
        let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
        let mut child = Command::new(Self::bin())
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap_or_else(|e| {
                panic!(
                    "{}: {e} (cargo build -p inza-server --features dev-issuer)",
                    Self::bin().display()
                )
            });
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            if TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                self.child = Some(child);
                return;
            }
            if let Ok(Some(status)) = child.try_wait() {
                panic!("the server on {} exited: {status}", self.port);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("the server did not start on {}", self.port);
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// Stops the server and starts it again on the same port and database.
    pub fn restart(&mut self) {
        self.stop();
        self.spawn();
    }

    /// A dev issuer token for `user` (`sub`), valid for `ttl_s` seconds.
    pub fn token_for(&self, user: &str, ttl_s: u64) -> String {
        let r: serde_json::Value = crate::net::http()
            .post(format!("{}/dev-issuer/token", self.direct))
            .json(&serde_json::json!({"sub": user, "ttl_s": ttl_s}))
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.json())
            .expect("a dev token");
        r["access_token"].as_str().expect("a token").to_string()
    }

    pub fn token(&self, user: &str) -> String {
        self.token_for(user, 3600)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A unique user name, so tests do not share an account.
pub fn user(name: &str) -> String {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).unwrap();
    format!(
        "{name}-{}-{:08x}",
        std::process::id(),
        u32::from_le_bytes(b)
    )
}

// ---- the proxy ----

/// What the proxy does with new connections.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Pass,
    /// Accept and close at once.
    Refuse,
    /// Answer every HTTP request with this status (`Retry-After: 1`).
    Respond(u16),
}

#[derive(Default)]
struct Ctl {
    mode: Mutex<Option<Mode>>,
    /// Each chunk waits this long (ms).
    delay_ms: AtomicU64,
    /// Cut the next `cuts` connections after this many bytes each.
    cut_after: AtomicUsize,
    cuts: AtomicUsize,
    /// Open connections (both sides) and their stall flag, for
    /// [`Proxy::cut`] and [`Proxy::stall`].
    open: Mutex<Vec<(TcpStream, Arc<AtomicBool>)>>,
    /// Connections accepted.
    accepted: AtomicUsize,
}

#[derive(Clone)]
pub struct Proxy {
    pub url: String,
    ctl: Arc<Ctl>,
}

impl Proxy {
    /// A proxy to `upstream` (`host:port`).
    pub fn start(upstream: &str) -> Proxy {
        let port = free_port();
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("proxy port");
        let ctl = Arc::new(Ctl::default());
        *ctl.mode.lock().unwrap() = Some(Mode::Pass);
        let c = ctl.clone();
        let upstream = upstream.to_string();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                c.accepted.fetch_add(1, Ordering::SeqCst);
                let mode = c.mode.lock().unwrap().unwrap_or(Mode::Pass);
                match mode {
                    Mode::Refuse => drop(client),
                    Mode::Respond(status) => {
                        std::thread::spawn(move || respond(client, status));
                    }
                    Mode::Pass => {
                        let Ok(up) = TcpStream::connect(&upstream) else {
                            continue;
                        };
                        let budget = if c.cuts.load(Ordering::SeqCst) > 0 {
                            c.cuts.fetch_sub(1, Ordering::SeqCst);
                            Some(Arc::new(AtomicUsize::new(
                                c.cut_after.load(Ordering::SeqCst),
                            )))
                        } else {
                            None
                        };
                        let stalled = Arc::new(AtomicBool::new(false));
                        {
                            let mut open = c.open.lock().unwrap();
                            open.retain(|(s, _)| s.peer_addr().is_ok());
                            open.push((client.try_clone().unwrap(), stalled.clone()));
                            open.push((up.try_clone().unwrap(), stalled.clone()));
                        }
                        let link = Link {
                            ctl: c.clone(),
                            budget,
                            stalled,
                        };
                        pump(
                            client.try_clone().unwrap(),
                            up.try_clone().unwrap(),
                            link.clone(),
                        );
                        pump(up, client, link);
                    }
                }
            }
        });
        Proxy {
            url: format!("http://127.0.0.1:{port}"),
            ctl,
        }
    }

    pub fn set(&self, mode: Mode) {
        *self.ctl.mode.lock().unwrap() = Some(mode);
    }

    /// Closes every open connection (both sides).
    pub fn cut(&self) {
        for (s, _) in self.ctl.open.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    /// The open connections stop forwarding in both directions but stay
    /// open (a half-open network: a dead NAT entry, a sleeping router).
    /// New connections work.
    pub fn stall(&self) {
        for (_, stalled) in self.ctl.open.lock().unwrap().iter() {
            stalled.store(true, Ordering::SeqCst);
        }
    }

    pub fn delay(&self, ms: u64) {
        self.ctl.delay_ms.store(ms, Ordering::SeqCst);
    }

    /// The next `n` connections break after `bytes` bytes each.
    pub fn cut_after(&self, bytes: usize, n: usize) {
        self.ctl.cut_after.store(bytes, Ordering::SeqCst);
        self.ctl.cuts.store(n, Ordering::SeqCst);
    }

    /// Cuts armed by [`Proxy::cut_after`] that did not happen yet.
    pub fn cuts_left(&self) -> usize {
        self.ctl.cuts.load(Ordering::SeqCst)
    }

    pub fn accepted(&self) -> usize {
        self.ctl.accepted.load(Ordering::SeqCst)
    }
}

/// One proxied connection.
#[derive(Clone)]
struct Link {
    ctl: Arc<Ctl>,
    /// Bytes left before both sides are cut, shared by both directions.
    budget: Option<Arc<AtomicUsize>>,
    stalled: Arc<AtomicBool>,
}

/// Copies `from` to `to` until either side closes.
fn pump(mut from: TcpStream, mut to: TcpStream, link: Link) {
    let Link {
        ctl: c,
        budget,
        stalled,
    } = link;
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = match from.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let delay = c.delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            if stalled.load(Ordering::SeqCst) {
                continue;
            }
            if let Some(b) = &budget {
                let left = b.load(Ordering::SeqCst);
                if n >= left {
                    let _ = to.write_all(&buf[..left]);
                    let _ = from.shutdown(Shutdown::Both);
                    let _ = to.shutdown(Shutdown::Both);
                    break;
                }
                b.fetch_sub(n, Ordering::SeqCst);
            }
            if to.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Write);
    });
}

/// Reads one HTTP request (head and body) and answers `status` with no
/// body.
fn respond(mut s: TcpStream, status: u16) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) => head.push(b[0]),
            _ => break,
        }
    }
    let len = String::from_utf8_lossy(&head)
        .lines()
        .find_map(|l| {
            let l = l.to_ascii_lowercase();
            l.strip_prefix("content-length:")
                .and_then(|v| v.trim().parse::<u64>().ok())
        })
        .unwrap_or(0);
    let _ = std::io::copy(&mut (&mut s).take(len), &mut std::io::sink());
    let _ = write!(
        s,
        "HTTP/1.1 {status} X\r\nretry-after: 1\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
    );
}

// ---- devices ----

/// One install of the app: an account directory and its sync worker.
pub struct Device {
    pub dir: TempDir,
    pub sync: SyncHandle,
    pub events: UnboundedReceiver<Event>,
    /// Events seen so far, oldest first.
    pub log: Vec<Event>,
}

impl Device {
    /// A signed-in device on `server` (a URL) with `token`.
    pub fn new(server: &str, token: &str) -> Device {
        let dir = TempDir::new();
        let mut acct = Account::open(dir.0.clone()).unwrap();
        acct.cfg.server = Some(server.to_string());
        acct.cfg.access_token = Some(token.to_string());
        acct.save().unwrap();
        let (sync, events) = sync::start(Arc::new(Mutex::new(acct)));
        Device {
            dir,
            sync,
            events,
            log: Vec::new(),
        }
    }

    /// Another connection to this device's database.
    pub fn store(&self) -> Store {
        Account::open(self.dir.0.clone())
            .unwrap()
            .open_store()
            .unwrap()
    }

    /// Takes the events that arrived.
    pub fn drain(&mut self) {
        while let Ok(ev) = self.events.try_recv() {
            self.log.push(ev);
        }
    }

    /// Waits up to `secs` for `f` on this device's store; drains events
    /// meanwhile. True when it held.
    pub fn wait(&mut self, secs: f64, mut f: impl FnMut(&mut Store) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        let mut s = self.store();
        loop {
            self.drain();
            if f(&mut s) {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits up to `secs` for an event that `f` accepts, after the ones
    /// already in the log.
    pub fn wait_event(&mut self, secs: f64, f: impl Fn(&Event) -> bool) -> bool {
        let seen = self.log.len();
        let end = Instant::now() + Duration::from_secs_f64(secs);
        while Instant::now() < end {
            self.drain();
            if self.log[seen..].iter().any(&f) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Waits until the log holds `n` successful syncs.
    pub fn successes(&mut self, n: usize, secs: f64) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        loop {
            self.drain();
            let ok = self
                .log
                .iter()
                .filter(|e| matches!(e, Event::Finished(Ok(()))))
                .count();
            if ok >= n {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits for the next successful sync.
    pub fn synced(&mut self, secs: f64) -> bool {
        self.wait_event(secs, |e| matches!(e, Event::Finished(Ok(()))))
    }

    /// Cards in this device's local view.
    pub fn cards(&self) -> usize {
        self.store()
            .search(&inza_core::SearchQuery::default())
            .unwrap()
            .rows
            .len()
    }
}
