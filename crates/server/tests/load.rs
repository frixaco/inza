//! Load test (SYNC_DESIGN §14): the `inza-server` binary as its own
//! process, against Postgres 17 and MinIO in Docker, with many accounts
//! and devices syncing at once, one large push under that load, and many
//! live sockets. Ignored by default; run it in release mode:
//!
//! ```sh
//! cargo test --release -p inza-server --test load -- --ignored --nocapture
//! ```
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `LOAD_ACCOUNTS` | 50 | Accounts in the steady phase |
//! | `LOAD_DEVICES` | 2 | Devices per account |
//! | `LOAD_SECS` | 30 | Length of the steady phase |
//! | `LOAD_SOCKETS` | 1000 | Live sockets in the socket phase |
//! | `LOAD_WORKERS` | 4 | Tokio worker threads of the server |
//! | `LOAD_PG_CONNECTIONS` | 20 | `DATABASE_MAX_CONNECTIONS` of the server |
//!
//! It prints throughput, latency percentiles, the server's peak RSS, the
//! peak number of Postgres connections, and the machine load.

mod common;

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use futures_util::{SinkExt, StreamExt};
use inza_server::domain::hooks;
use inza_sync::cbor;
use inza_sync::device::Transport;
use inza_sync::event::Body;
use inza_sync::protocol::{
    BucketDigests, BucketItems, RepairReport, SnapshotInfo, SyncRequest, SyncResponse,
};
use inza_sync::types::{Hash, RecordKey};
use inza_sync::wire;
use tokio_tungstenite::tungstenite::Message as Ws;

const NOTE: u16 = inza_core::schema::DECK;

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn text(s: &str) -> Vec<u8> {
    cbor::enc(ciborium::value::Value::Text(s.into()))
}

fn create(id: &str, v: &str) -> Body {
    Body::RecordCreate {
        key: RecordKey::new(NOTE, id),
        fields: vec![(1, text(v)), (2, text("back"))],
        tags: vec!["t".into()],
    }
}

/// The server binary, killed on drop.
struct ServerProc {
    child: Child,
    url: String,
    db: String,
}

impl Drop for ServerProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl ServerProc {
    fn start(workers: u64, pg_connections: u64) -> ServerProc {
        let i = infra();
        let (db, url) = new_database();
        let port = listen().local_addr().unwrap().port();
        let public = format!("http://127.0.0.1:{port}");
        let child = Command::new(env!("CARGO_BIN_EXE_inza-server"))
            .env("BIND", "127.0.0.1")
            .env("PORT", port.to_string())
            .env("PUBLIC_URL", &public)
            .env("DATABASE_URL", url)
            .env("DATABASE_MAX_CONNECTIONS", pg_connections.to_string())
            .env("S3_ENDPOINT", &i.minio_endpoint)
            .env("S3_BUCKET", format!("load-{}", db.replace('_', "-")))
            .env("S3_ACCESS_KEY_ID", MINIO_USER)
            .env("S3_SECRET_ACCESS_KEY", MINIO_PASSWORD)
            .env("S3_CREATE_BUCKET", "1")
            .env("DEV_ISSUER", "1")
            .env("RATE_PER_SECOND", "0")
            .env("TOKIO_WORKER_THREADS", workers.to_string())
            .env("RUST_LOG", "warn")
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start inza-server");
        let s = ServerProc {
            child,
            url: public,
            db,
        };
        let http = reqwest::blocking::Client::new();
        let start = Instant::now();
        while !http
            .get(format!("{}/healthz", s.url))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "server did not start"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        s
    }

    fn token(&self, sub: &str) -> String {
        let r: serde_json::Value = reqwest::blocking::Client::new()
            .post(format!("{}/dev-issuer/token", self.url))
            .json(&serde_json::json!({"sub": sub, "ttl_s": 86400}))
            .send()
            .unwrap()
            .json()
            .unwrap();
        r["access_token"].as_str().unwrap().to_string()
    }

    fn rss_kib(&self) -> u64 {
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &self.child.id().to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0)
    }

    fn pg_connections(&self) -> u64 {
        psql(
            "postgres",
            &format!(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = '{}'",
                self.db
            ),
        )
        .parse()
        .unwrap_or(0)
    }

    fn transport(&self, token: &str, lat: Arc<Mutex<Vec<Duration>>>) -> Timed {
        Timed {
            inner: HttpTransport {
                url: self.url.clone(),
                token: token.to_string(),
                http: reqwest::blocking::Client::builder()
                    .timeout(Duration::from_secs(300))
                    .build()
                    .unwrap(),
            },
            lat,
        }
    }
}

/// An HTTP transport that records the latency of each sync request.
struct Timed {
    inner: HttpTransport,
    lat: Arc<Mutex<Vec<Duration>>>,
}

impl Transport for Timed {
    fn sync(&mut self, req: &SyncRequest) -> inza_sync::Result<SyncResponse> {
        let t = Instant::now();
        let r = self.inner.sync(req);
        if r.is_ok() {
            self.lat.lock().unwrap().push(t.elapsed());
        }
        r
    }
    fn snapshot_info(&mut self) -> inza_sync::Result<SnapshotInfo> {
        self.inner.snapshot_info()
    }
    fn snapshot_range(&mut self, h: &Hash, o: u64, l: u64) -> inza_sync::Result<Vec<u8>> {
        self.inner.snapshot_range(h, o, l)
    }
    fn bucket_digests(&mut self) -> inza_sync::Result<BucketDigests> {
        self.inner.bucket_digests()
    }
    fn bucket_items(&mut self, b: &[u8]) -> inza_sync::Result<BucketItems> {
        self.inner.bucket_items(b)
    }
    fn report_repair(&mut self, r: &RepairReport) -> inza_sync::Result<()> {
        self.inner.report_repair(r)
    }
}

fn pct(v: &mut [Duration], p: f64) -> Duration {
    if v.is_empty() {
        return Duration::ZERO;
    }
    v.sort();
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn loadavg() -> String {
    let out = Command::new("uptime").output().unwrap();
    let s = String::from_utf8_lossy(&out.stdout).to_string();
    s.split("load average")
        .nth(1)
        .unwrap_or(&s)
        .trim_start_matches(['s', ':', ' '])
        .trim()
        .to_string()
}

/// Samples the server's RSS and Postgres connections until `stop`.
fn sampler(s: &ServerProc, stop: &AtomicBool, rss: &AtomicU64, conns: &AtomicU64) {
    while !stop.load(Ordering::SeqCst) {
        rss.fetch_max(s.rss_kib(), Ordering::SeqCst);
        conns.fetch_max(s.pg_connections(), Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
#[ignore]
fn load() {
    let accounts = env("LOAD_ACCOUNTS", 50);
    let devices = env("LOAD_DEVICES", 2);
    let secs = env("LOAD_SECS", 30);
    let sockets = env("LOAD_SOCKETS", 1000);
    let workers = env("LOAD_WORKERS", 4);
    let pg = env("LOAD_PG_CONNECTIONS", 20);
    eprintln!("machine load before: {}", loadavg());
    let s = ServerProc::start(workers, pg);
    eprintln!("server RSS at start: {} MiB", s.rss_kib() / 1024);

    // ---- steady phase: every device commits and syncs in a loop ----
    let stop = Arc::new(AtomicBool::new(false));
    let (rss, conns) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let lat = Arc::new(Mutex::new(Vec::new()));
    let events = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(AtomicU64::new(0));
    let start = Instant::now();
    std::thread::scope(|sc| {
        sc.spawn(|| sampler(&s, &stop, &rss, &conns));
        for a in 0..accounts {
            let tok = s.token(&format!("load-{a}"));
            for d in 0..devices {
                let (stop, lat, events, errors, tok, s) =
                    (&stop, lat.clone(), &events, &errors, tok.clone(), &s);
                sc.spawn(move || {
                    let mut dev = device(hooks(), a * 100 + d);
                    let mut t = s.transport(&tok, lat);
                    let mut i = 0u64;
                    while !stop.load(Ordering::SeqCst) {
                        // One create and two edits, then a sync.
                        let id = format!("d{d}-{i}");
                        let mut bodies = vec![create(&id, "front")];
                        for v in ["one", "two"] {
                            dev.commit(std::mem::take(&mut bodies), false).unwrap();
                            let b = dev
                                .edit_body(&RecordKey::new(NOTE, id.as_str()), vec![(1, text(v))])
                                .unwrap();
                            bodies.push(b);
                        }
                        dev.commit(bodies, false).unwrap();
                        match dev.sync(&mut t) {
                            Ok(r) if r.done => {
                                events.fetch_add(3, Ordering::SeqCst);
                            }
                            _ => {
                                errors.fetch_add(1, Ordering::SeqCst);
                                std::thread::sleep(Duration::from_millis(200));
                            }
                        }
                        i += 1;
                    }
                });
            }
        }
        // One large push under the load, three times: 1000 single
        // events, then a group of 1000 events (an import).
        let big = sc.spawn(|| {
            let tok = s.token("load-big");
            let mut dev = device(hooks(), 999_999);
            let mut t = s.transport(&tok, Arc::new(Mutex::new(Vec::new())));
            std::thread::sleep(Duration::from_secs(secs / 4));
            let mut out = Vec::new();
            for round in 0..3 {
                for i in 0..1000 {
                    dev.commit(vec![create(&format!("s{round}-{i}"), "x")], false)
                        .unwrap();
                }
                let t0 = Instant::now();
                let ok = dev.sync(&mut t).is_ok_and(|r| r.done);
                out.push(("1000 single events", t0.elapsed(), ok));
                let bodies = (0..1000)
                    .map(|i| create(&format!("g{round}-{i}"), "x"))
                    .collect();
                dev.commit(bodies, true).unwrap();
                let t0 = Instant::now();
                let ok = dev.sync(&mut t).is_ok_and(|r| r.done);
                out.push(("group of 1000 events", t0.elapsed(), ok));
            }
            out
        });
        std::thread::sleep(Duration::from_secs(secs));
        stop.store(true, Ordering::SeqCst);
        let big = big.join().unwrap();
        let elapsed = start.elapsed();
        let mut l = lat.lock().unwrap().clone();
        eprintln!(
            "\nsteady: {accounts} accounts x {devices} devices, {:.1} s",
            elapsed.as_secs_f64()
        );
        eprintln!(
            "  sync requests: {} ({:.0}/s), events stored: {} ({:.0}/s), failed syncs: {}",
            l.len(),
            l.len() as f64 / elapsed.as_secs_f64(),
            events.load(Ordering::SeqCst),
            events.load(Ordering::SeqCst) as f64 / elapsed.as_secs_f64(),
            errors.load(Ordering::SeqCst)
        );
        eprintln!(
            "  request latency p50 {:?}, p90 {:?}, p99 {:?}, max {:?}",
            pct(&mut l, 0.5),
            pct(&mut l, 0.9),
            pct(&mut l, 0.99),
            pct(&mut l, 1.0)
        );
        for (what, d, ok) in big {
            eprintln!("  under load, {what}: {d:?} (done: {ok})");
        }
        eprintln!(
            "  server peak RSS {} MiB, peak Postgres connections {}",
            rss.load(Ordering::SeqCst) / 1024,
            conns.load(Ordering::SeqCst)
        );
        eprintln!("  machine load after: {}", loadavg());
    });

    // ---- live sockets: open many, then measure push latency ----
    if sockets == 0 {
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let per_account = 10u64;
    let socket_accounts = sockets.div_ceil(per_account);
    let tokens: Vec<String> = (0..socket_accounts)
        .map(|a| s.token(&format!("live-{a}")))
        .collect();
    let rss_before = s.rss_kib();
    let url = s.url.replace("http://", "ws://");
    let t0 = Instant::now();
    let socks = rt.block_on(async {
        let mut socks = Vec::new();
        for n in 0..sockets {
            let a = (n / per_account) as usize;
            let (mut ws, _) = tokio_tungstenite::connect_async(format!(
                "{url}/v1/sync/live?access_token={}",
                tokens[a]
            ))
            .await
            .expect("open socket");
            let req = SyncRequest {
                protocol: inza_sync::protocol::PROTOCOL_VERSION,
                client_version: "load".into(),
                device_id: inza_sync::types::DeviceId(*uuid::Uuid::now_v7().as_bytes()),
                epoch: None,
                cursor: 0,
                cursor_hash: [0; 32],
                batch: Vec::new(),
                full_bodies: false,
                retired: Vec::new(),
            };
            ws.send(Ws::Binary(wire::encode(&req).bytes.into()))
                .await
                .unwrap();
            // The reply.
            loop {
                match ws.next().await.unwrap().unwrap() {
                    Ws::Binary(_) => break,
                    _ => continue,
                }
            }
            socks.push((a, ws));
        }
        socks
    });
    let open_time = t0.elapsed();
    std::thread::sleep(Duration::from_secs(1));
    let rss_open = s.rss_kib();
    eprintln!(
        "\nsockets: {sockets} open in {open_time:?}; server RSS {} MiB -> {} MiB ({:.1} KiB per socket); Postgres connections {}",
        rss_before / 1024,
        rss_open / 1024,
        (rss_open.saturating_sub(rss_before)) as f64 / sockets as f64,
        s.pg_connections()
    );
    // Every account gets one write at once; each socket must receive it.
    let lat = Arc::new(Mutex::new(Vec::new()));
    let (socks, push_lat) = rt.block_on(async {
        let mut waits = Vec::new();
        let t0 = Instant::now();
        for (a, mut ws) in socks {
            waits.push(tokio::spawn(async move {
                loop {
                    match tokio::time::timeout(Duration::from_secs(60), ws.next()).await {
                        Ok(Some(Ok(Ws::Binary(_)))) => return (a, ws, Some(t0.elapsed())),
                        Ok(Some(Ok(_))) => continue,
                        _ => return (a, ws, None),
                    }
                }
            }));
        }
        let writers: Vec<_> = (0..socket_accounts as usize)
            .map(|a| {
                let tok = tokens[a].clone();
                let url = s.url.clone();
                let lat = lat.clone();
                tokio::task::spawn_blocking(move || {
                    let mut dev = device(hooks(), 500_000 + a as u64);
                    dev.commit(vec![create("w", "x")], false).unwrap();
                    let mut t = Timed {
                        inner: HttpTransport {
                            url,
                            token: tok,
                            http: reqwest::blocking::Client::new(),
                        },
                        lat,
                    };
                    dev.sync(&mut t).unwrap();
                })
            })
            .collect();
        for w in writers {
            w.await.unwrap();
        }
        let mut socks = Vec::new();
        let mut push = Vec::new();
        let mut missed = 0;
        for w in waits {
            let (a, ws, d) = w.await.unwrap();
            match d {
                Some(d) => push.push(d),
                None => missed += 1,
            }
            socks.push((a, ws));
        }
        assert_eq!(missed, 0, "sockets without the push");
        (socks, push)
    });
    let mut push_lat = push_lat;
    eprintln!(
        "  {} writes at once; every socket got its push: p50 {:?}, p99 {:?}, max {:?} after the writes started",
        socket_accounts,
        pct(&mut push_lat, 0.5),
        pct(&mut push_lat, 0.99),
        pct(&mut push_lat, 1.0)
    );
    eprintln!(
        "  server RSS {} MiB, machine load {}",
        s.rss_kib() / 1024,
        loadavg()
    );
    drop(socks);
}
