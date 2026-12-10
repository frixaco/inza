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
//! | `LOAD_IMPORTS` | 2000,5000 | Notes per deck import from a device (one run each, alone) |
//! | `LOAD_API_IMPORT` | 2000 | Notes of one `import_package` call through the API |
//! | `LOAD_BIG_PUSH` | 1 | `0`: no large pushes during the steady phase |
//! | `LOAD_SERVER_BIN` | this build | Another `inza-server` binary (to compare two builds in the same conditions) |
//!
//! It prints, per phase: throughput, latency percentiles, where the server
//! spent the time of a sync request (its `Server-Timing` header: waiting
//! for a pooled connection, waiting for the account lock, other database
//! calls, its own work, and the rest outside the server), the statements
//! with the most database time (`pg_stat_statements`), the server's peak
//! RSS and threads, the peak number of Postgres connections, and the
//! machine load.

mod common;

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use futures_util::{SinkExt, StreamExt};
use inza_core::core_hooks as hooks;
use inza_sync::cbor;
use inza_sync::device::Transport;
use inza_sync::event::Body;
use inza_sync::protocol::{
    BucketDigests, BucketItems, RepairReport, SnapshotInfo, SyncRequest, SyncResponse,
};
use inza_sync::types::{Hash, RecordKey};
use inza_sync::wire;
use tokio_tungstenite::tungstenite::Message as Ws;

use inza_core::Store;
use inza_core::sync::device::SystemEnv;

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
        let bin = std::env::var("LOAD_SERVER_BIN")
            .unwrap_or_else(|_| env!("CARGO_BIN_EXE_inza-server").to_string());
        let child = Command::new(bin)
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

    /// Threads of the server process.
    fn threads(&self) -> u64 {
        let out = Command::new("ps")
            .args(["-M", "-p", &self.child.id().to_string()])
            .output()
            .unwrap();
        (String::from_utf8_lossy(&out.stdout).lines().count() as u64).saturating_sub(1)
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

    fn transport(&self, token: &str, lat: Samples) -> Timed {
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

    /// The statements of this server's database with the most total time
    /// since the last [`ServerProc::reset_statements`].
    fn top_statements(&self, n: usize) -> String {
        psql(
            &self.db,
            &format!(
                "SELECT lpad(calls::text, 7) || ' calls ' || lpad(round(total_exec_time)::text, 7) || ' ms (mean '
                        || round(mean_exec_time::numeric, 3) || ' ms, ' || rows || ' rows)  '
                        || left(regexp_replace(query, '\\s+', ' ', 'g'), 110)
                 FROM pg_stat_statements s JOIN pg_database d ON d.oid = s.dbid
                 WHERE d.datname = current_database()
                 ORDER BY total_exec_time DESC LIMIT {n}"
            ),
        )
    }

    fn reset_statements(&self) {
        psql(
            &self.db,
            "CREATE EXTENSION IF NOT EXISTS pg_stat_statements",
        );
        psql(&self.db, "SELECT pg_stat_statements_reset()");
    }
}

/// One sync request as the client saw it, with the parts of the server's
/// `Server-Timing` header (milliseconds).
#[derive(Clone, Copy, Debug, Default)]
struct Sample {
    total: Duration,
    events: usize,
    pool: f64,
    lock: f64,
    db: f64,
    app: f64,
    server: f64,
}

type Samples = Arc<Mutex<Vec<Sample>>>;

fn samples() -> Samples {
    Arc::new(Mutex::new(Vec::new()))
}

fn server_timing(h: &str) -> Sample {
    let mut s = Sample::default();
    for part in h.split(',') {
        let mut it = part.trim().split(";dur=");
        let (Some(name), Some(v)) = (it.next(), it.next().and_then(|v| v.parse::<f64>().ok()))
        else {
            continue;
        };
        match name {
            "pool" => s.pool = v,
            "lock" => s.lock = v,
            "db" => s.db = v,
            "app" => s.app = v,
            "total" => s.server = v,
            _ => {}
        }
    }
    s
}

/// An HTTP transport that records each sync request ([`Sample`]).
struct Timed {
    inner: HttpTransport,
    lat: Samples,
}

impl Transport for Timed {
    fn sync(&mut self, req: &SyncRequest) -> inza_sync::Result<SyncResponse> {
        let t = Instant::now();
        let b = wire::encode(req);
        let r = self
            .inner
            .http
            .post(format!("{}/v1/sync", self.inner.url))
            .bearer_auth(&self.inner.token)
            .header("content-type", b.content_type)
            .body(b.bytes)
            .send()
            .map_err(|e| inza_sync::Error::Network(format!("{e:?}")))?;
        if r.status().as_u16() != 200 {
            return Err(inza_sync::Error::Http {
                status: r.status().as_u16(),
                retry_after_ms: None,
            });
        }
        let mut sample = r
            .headers()
            .get("server-timing")
            .and_then(|v| v.to_str().ok())
            .map(server_timing)
            .unwrap_or_default();
        let ct = r
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let body = r
            .bytes()
            .map_err(|e| inza_sync::Error::Network(format!("{e:?}")))?;
        let resp = wire::decode(&ct, &body)?;
        sample.total = t.elapsed();
        sample.events = req.batch.len();
        self.lat.lock().unwrap().push(sample);
        Ok(resp)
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

/// Where the time of `v` went, as means in milliseconds: all requests, and
/// the slowest 10 %.
fn split(v: &[Sample]) -> String {
    let mean = |v: &[&Sample]| {
        let n = v.len().max(1) as f64;
        let f = |g: fn(&Sample) -> f64| v.iter().map(|s| g(s)).sum::<f64>() / n;
        format!(
            "pool {:.1}, lock {:.1}, db {:.1}, server work {:.1}, outside the server {:.1}",
            f(|s| s.pool),
            f(|s| s.lock),
            f(|s| s.db),
            f(|s| s.app),
            f(|s| (s.total.as_secs_f64() * 1000.0 - s.server).max(0.0)),
        )
    };
    let mut all: Vec<&Sample> = v.iter().collect();
    all.sort_by_key(|s| s.total);
    let slow = &all[all.len() - all.len().div_ceil(10)..];
    format!(
        "  time split, mean ms (all requests): {}\n  time split, mean ms (slowest 10 %): {}",
        mean(&all),
        mean(slow)
    )
}

fn pct(v: &mut [Duration], p: f64) -> Duration {
    if v.is_empty() {
        return Duration::ZERO;
    }
    v.sort();
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn totals(v: &[Sample]) -> Vec<Duration> {
    v.iter().map(|s| s.total).collect()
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

/// Samples the server's RSS, threads and Postgres connections until `stop`.
fn sampler(s: &ServerProc, stop: &AtomicBool, peak: &Peaks) {
    while !stop.load(Ordering::SeqCst) {
        peak.rss.fetch_max(s.rss_kib(), Ordering::SeqCst);
        peak.threads.fetch_max(s.threads(), Ordering::SeqCst);
        peak.conns.fetch_max(s.pg_connections(), Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[derive(Default)]
struct Peaks {
    rss: AtomicU64,
    threads: AtomicU64,
    conns: AtomicU64,
}

impl Peaks {
    fn line(&self) -> String {
        format!(
            "server peak RSS {} MiB, peak threads {}, peak Postgres connections {}",
            self.rss.load(Ordering::SeqCst) / 1024,
            self.threads.load(Ordering::SeqCst),
            self.conns.load(Ordering::SeqCst)
        )
    }
}

/// A deck package with `n` notes, as an author would write it.
fn package(name: &str, n: u64) -> inza_core::deck::Files {
    let mut notes = String::from("notes:\n");
    for i in 0..n {
        notes.push_str(&format!(
            "  - id: n{i:05}\n    type: prompt_response\n    tags: [load, part/{}]\n    prompt: What is item <b>{i}</b> of the list?\n    answer: It is the answer for item {i}, with some words.\n",
            i % 20
        ));
    }
    let mut f = inza_core::deck::Files::new();
    f.insert(
        "deck.yaml".into(),
        format!("format: open-deck\nid: load/{name}\ntitle: Load {name}\n").into_bytes(),
    );
    f.insert("notes/a.yaml".into(), notes.into_bytes());
    f
}

/// Deck imports, alone on the server: an import on a device (as the
/// apps and the CLI do) and its sync, then one import through the API.
fn imports(s: &ServerProc) {
    let sizes: Vec<u64> = std::env::var("LOAD_IMPORTS")
        .unwrap_or_else(|_| "2000,5000".into())
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    for n in sizes {
        let tok = s.token(&format!("import-{n}"));
        let mut store = Store::open_in_memory(Box::new(SystemEnv::default())).unwrap();
        let prepared = inza_core::import::prepare(&package(&format!("d{n}"), n)).unwrap();
        store
            .apply_import(&prepared, &inza_core::ImportChoices::default())
            .unwrap();
        let lat = samples();
        let mut t = s.transport(&tok, lat.clone());
        s.reset_statements();
        let load = loadavg();
        let t0 = Instant::now();
        let r = store.sync(&mut t).unwrap();
        let took = t0.elapsed();
        assert!(r.done && r.repairs == 0, "{r:?}");
        let v = lat.lock().unwrap().clone();
        eprintln!(
            "\nimport of {n} notes on a device, then sync: {took:?} in {} requests, {} events (machine load before: {load})",
            v.len(),
            v.iter().map(|s| s.events).sum::<usize>(),
        );
        for x in &v {
            eprintln!(
                "  request: {} events, {:?}; pool {:.1} ms, lock {:.1} ms, db {:.1} ms, server work {:.1} ms",
                x.events, x.total, x.pool, x.lock, x.db, x.app
            );
        }
        eprintln!("  statements with the most time:\n{}", s.top_statements(6));
    }

    let n = env("LOAD_API_IMPORT", 2000);
    if n == 0 {
        return;
    }
    let tok = s.token("import-api");
    let files: serde_json::Map<String, serde_json::Value> = package("api", n)
        .into_iter()
        .map(|(k, v)| (k, String::from_utf8(v).unwrap().into()))
        .collect();
    s.reset_statements();
    let load = loadavg();
    let t0 = Instant::now();
    let r = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .unwrap()
        .post(format!("{}/v1/api/tools/import_package", s.url))
        .bearer_auth(&tok)
        .json(&serde_json::json!({"files": files, "idempotency_key": "load-import"}))
        .send()
        .unwrap();
    let took = t0.elapsed();
    assert!(r.status().is_success(), "{:?}", r.text());
    eprintln!(
        "\nimport of {n} notes through the API (import_package): {took:?} (machine load before: {load})"
    );
    eprintln!("  statements with the most time:\n{}", s.top_statements(6));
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
    imports(&s);

    // ---- steady phase: every device commits and syncs in a loop ----
    let stop = Arc::new(AtomicBool::new(false));
    let peaks = Peaks::default();
    let lat = samples();
    let events = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(AtomicU64::new(0));
    s.reset_statements();
    let start = Instant::now();
    std::thread::scope(|sc| {
        sc.spawn(|| sampler(&s, &stop, &peaks));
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
            if env("LOAD_BIG_PUSH", 1) == 0 {
                return Vec::new();
            }
            let tok = s.token("load-big");
            let mut dev = device(hooks(), 999_999);
            let mut t = s.transport(&tok, samples());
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
        let v = lat.lock().unwrap().clone();
        let mut l = totals(&v);
        eprintln!(
            "\nsteady: {accounts} accounts x {devices} devices, {:.1} s, {workers} server workers, {pg} Postgres connections",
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
        eprintln!("{}", split(&v));
        for (what, d, ok) in &big {
            eprintln!("  under load, {what}: {d:?} (done: {ok})");
        }
        eprintln!("  {}", peaks.line());
        eprintln!("  machine load after: {}", loadavg());
        eprintln!("  statements with the most time:\n{}", s.top_statements(12));
        // Nothing here fails on its own (no faults, no rate limit): a
        // failed sync is a bug, not load.
        assert_eq!(errors.load(Ordering::SeqCst), 0, "failed syncs");
        assert!(big.iter().all(|(_, _, ok)| *ok), "a large push failed");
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
    let lat = samples();
    let (stop, peaks) = (AtomicBool::new(false), Peaks::default());
    let (socks, push_lat) = std::thread::scope(|sc| {
        sc.spawn(|| sampler(&s, &stop, &peaks));
        let r = rt.block_on(async {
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
        stop.store(true, Ordering::SeqCst);
        r
    });
    let mut push_lat = push_lat;
    eprintln!(
        "  {} writes at once; every socket got its push: p50 {:?}, p99 {:?}, max {:?} after the writes started",
        socket_accounts,
        pct(&mut push_lat, 0.5),
        pct(&mut push_lat, 0.99),
        pct(&mut push_lat, 1.0)
    );
    eprintln!("  during the push: {}", peaks.line());
    // §1 goal 4: changes reach other online devices in less than 2 s.
    let p99 = pct(&mut push_lat, 0.99);
    assert!(p99 < Duration::from_secs(2), "push p99 {p99:?}");
    std::thread::sleep(Duration::from_secs(1));
    eprintln!(
        "  1 s later: server RSS {} MiB, threads {}; machine load {}",
        s.rss_kib() / 1024,
        s.threads(),
        loadavg()
    );
    drop(socks);
}
