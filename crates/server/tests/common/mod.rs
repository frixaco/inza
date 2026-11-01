//! Test infrastructure: Postgres 17 and MinIO in Docker (one pair per test
//! binary, unique names and ports, removed at exit), a server per test on
//! its own database and bucket, and an HTTP transport for inza-sync devices.
//!
//! Set `INZA_TEST_KEEP_CONTAINERS=1` to keep the containers for debugging.
//!
//! Every port (containers and test servers) comes from [`PORTS`], so the
//! tests stay out of ports that other services on the machine use. Set
//! `INZA_TEST_PORTS=<first>-<last>` to use another range.

#![allow(dead_code)]

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use inza_server::app::AppState;
use inza_server::config::{AuthConfig, Config, S3Config};
use inza_server::push::{LogSender, PushSender};
use inza_sync::device::{Device, DeviceConfig, Transport};
use inza_sync::error::{Error, Result};
use inza_sync::protocol::{
    BucketDigests, BucketItems, Message, RepairReport, SnapshotInfo, SyncRequest, SyncResponse,
};
use inza_sync::types::{Hash, hex};
use inza_sync::wire;

pub const MINIO_USER: &str = "minio";
pub const MINIO_PASSWORD: &str = "minio-secret";
/// The same image as `docker-compose.yml`.
pub const MINIO_IMAGE: &str = "pgsty/minio:latest";

static CONTAINERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> std::ffi::c_int;
}

extern "C" fn remove_containers() {
    if std::env::var("INZA_TEST_KEEP_CONTAINERS").is_ok() {
        return;
    }
    let names = std::mem::take(&mut *CONTAINERS.lock().unwrap_or_else(|e| e.into_inner()));
    if !names.is_empty() {
        let _ = Command::new("docker")
            .arg("rm")
            .arg("-f")
            .args(&names)
            .output();
    }
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker");
    assert!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The default port range of the tests.
pub const PORTS: (u16, u16) = (18100, 18179);

fn port_range() -> (u16, u16) {
    std::env::var("INZA_TEST_PORTS")
        .ok()
        .and_then(|v| {
            let (a, b) = v.split_once('-')?;
            Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
        })
        .unwrap_or(PORTS)
}

/// A listener on a free port of the range. Ports are tried in turn from
/// where the last call stopped, so parallel tests get different ports.
pub fn listen() -> std::net::TcpListener {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let (lo, hi) = port_range();
    let n = u32::from(hi - lo) + 1;
    for _ in 0..n {
        let port = lo + (NEXT.fetch_add(1, Ordering::SeqCst) % n) as u16;
        if let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            return l;
        }
    }
    panic!("no free port in {lo}-{hi}");
}

/// Starts a container with `inner` published on a free port of the range.
/// Returns the host port.
fn run_container(name: &str, inner: u16, args: &[&str]) -> u16 {
    for _ in 0..20 {
        let port = listen().local_addr().unwrap().port();
        let publish = format!("127.0.0.1:{port}:{inner}");
        let mut all = vec!["run", "-d", "--rm", "--name", name, "-p", &publish];
        all.extend_from_slice(args);
        let out = Command::new("docker").args(&all).output().expect("docker");
        if out.status.success() {
            return port;
        }
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        // A race for the port with another process: try the next one.
        let _ = Command::new("docker").args(["rm", "-f", name]).output();
        assert!(
            err.contains("port is already allocated") || err.contains("address already in use"),
            "docker run {name}: {err}"
        );
    }
    panic!("could not publish a port for {name}");
}

pub struct Infra {
    pub pg: String,
    pub pg_port: String,
    pub minio_endpoint: String,
}

/// Starts the containers once per test binary.
pub fn infra() -> &'static Infra {
    static INFRA: OnceLock<Infra> = OnceLock::new();
    INFRA.get_or_init(|| {
        let id = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
                % 1_000_000
        );
        let pg = format!("inza-test-pg-{id}");
        let minio = format!("inza-test-minio-{id}");
        unsafe { atexit(remove_containers) };
        CONTAINERS.lock().unwrap().push(pg.clone());
        // pg_stat_statements: the load test reports the statements that
        // take the most time.
        let pg_port = run_container(
            &pg,
            5432,
            &[
                "-e",
                "POSTGRES_PASSWORD=pw",
                "postgres:17",
                "-c",
                "shared_preload_libraries=pg_stat_statements",
            ],
        )
        .to_string();
        CONTAINERS.lock().unwrap().push(minio.clone());
        let minio_port = run_container(
            &minio,
            9000,
            &[
                "-e",
                &format!("MINIO_ROOT_USER={MINIO_USER}"),
                "-e",
                &format!("MINIO_ROOT_PASSWORD={MINIO_PASSWORD}"),
                MINIO_IMAGE,
                "server",
                "/data",
            ],
        );
        let minio_endpoint = format!("http://127.0.0.1:{minio_port}");
        let start = Instant::now();
        loop {
            // Over TCP: the init phase of the image only listens on the socket.
            let ok = Command::new("docker")
                .args([
                    "exec",
                    &pg,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .is_ok_and(|o| o.status.success());
            if ok {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "postgres did not start"
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        let http = reqwest::blocking::Client::new();
        loop {
            if http
                .get(format!("{minio_endpoint}/minio/health/live"))
                .send()
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "minio did not start"
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        Infra {
            pg,
            pg_port,
            minio_endpoint,
        }
    })
}

/// Runs SQL in a database of the test Postgres.
pub fn psql(db: &str, sql: &str) -> String {
    let i = infra();
    docker(&[
        "exec",
        &i.pg,
        "psql",
        "-h",
        "127.0.0.1",
        "-U",
        "postgres",
        "-d",
        db,
        "-tAc",
        sql,
    ])
}

static NEXT_DB: AtomicU32 = AtomicU32::new(0);

/// A fresh database and its URL.
pub fn new_database() -> (String, String) {
    let i = infra();
    let name = format!(
        "t{}_{}",
        std::process::id(),
        NEXT_DB.fetch_add(1, Ordering::SeqCst)
    );
    psql("postgres", &format!("CREATE DATABASE {name}"));
    let url = format!("postgres://postgres:pw@127.0.0.1:{}/{name}", i.pg_port);
    (name, url)
}

pub struct Options {
    /// Reuse a database (a server restart).
    pub db: Option<(String, String)>,
    pub bucket: Option<String>,
    pub web_dir: Option<PathBuf>,
    pub rate: (f64, f64),
    pub push: Arc<dyn PushSender>,
    /// A JWKS URL instead of the dev issuer's own.
    pub jwks_url: Option<String>,
    pub timeouts: inza_server::config::Timeouts,
    /// An S3 endpoint instead of the test MinIO (a proxy in front of it).
    pub s3_endpoint: Option<String>,
    /// Trust the tokens of this test server's dev issuer instead of its
    /// own (a second instance of the same deployment).
    pub issuer_of: Option<String>,
    pub large_body_budget: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            db: None,
            bucket: None,
            web_dir: None,
            rate: (0.0, 0.0),
            push: Arc::new(LogSender),
            jwks_url: None,
            timeouts: Default::default(),
            s3_endpoint: None,
            issuer_of: None,
            large_body_budget: inza_server::api::LARGE_BODY_BUDGET,
        }
    }
}

pub struct TestServer {
    pub rt: tokio::runtime::Runtime,
    pub url: String,
    pub state: AppState,
    pub db: (String, String),
    pub bucket: String,
    pub http: reqwest::blocking::Client,
}

impl TestServer {
    pub fn start() -> TestServer {
        TestServer::start_with(Options::default())
    }

    pub fn start_with(o: Options) -> TestServer {
        let i = infra();
        let db = o.db.unwrap_or_else(new_database);
        let bucket = o
            .bucket
            .unwrap_or_else(|| format!("b-{}", db.0.replace('_', "-")));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        let listener = listen();
        listener.set_nonblocking(true).unwrap();
        let listener = rt
            .block_on(async { tokio::net::TcpListener::from_std(listener) })
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}");
        let cfg = Config {
            bind: "127.0.0.1".into(),
            port,
            public_url: url.clone(),
            database_url: db.1.clone(),
            database_max_connections: 10,
            s3: S3Config {
                endpoint: Some(o.s3_endpoint.unwrap_or_else(|| i.minio_endpoint.clone())),
                public_endpoint: None,
                bucket: bucket.clone(),
                access_key_id: MINIO_USER.into(),
                secret_access_key: MINIO_PASSWORD.into(),
                region: "us-east-1".into(),
                force_path_style: true,
                create_bucket: true,
            },
            auth: AuthConfig {
                issuer: format!("{}/dev-issuer", o.issuer_of.as_deref().unwrap_or(&url)),
                audiences: vec![o.issuer_of.clone().unwrap_or_else(|| url.clone())],
                jwks_url: o
                    .jwks_url
                    .or_else(|| o.issuer_of.as_ref().map(|u| format!("{u}/dev-issuer/jwks"))),
                workos_client_id: None,
                scopes_supported: vec!["sync".into()],
            },
            web_dir: o.web_dir,
            dev_issuer: true,
            rate_per_second: o.rate.0,
            rate_burst: o.rate.1,
            timeouts: o.timeouts,
            large_body_budget: o.large_body_budget,
        };
        let (router, state) = rt
            .block_on(inza_server::build(&cfg, o.push))
            .expect("build server");
        rt.spawn(inza_server::serve(
            listener,
            router,
            o.timeouts.header_read,
            std::future::pending(),
        ));
        TestServer {
            rt,
            url,
            state,
            db,
            bucket,
            // Long: the machine may be busy with other builds and tests.
            http: reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(180))
                .build()
                .unwrap(),
        }
    }

    /// A token from the dev issuer, over HTTP.
    pub fn token_json(&self, body: serde_json::Value) -> String {
        let r: serde_json::Value = self
            .http
            .post(format!("{}/dev-issuer/token", self.url))
            .json(&body)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .unwrap();
        r["access_token"].as_str().unwrap().to_string()
    }

    pub fn token(&self, sub: &str) -> String {
        self.token_json(serde_json::json!({ "sub": sub }))
    }

    pub fn transport(&self, token: &str) -> HttpTransport {
        HttpTransport {
            url: self.url.clone(),
            token: token.to_string(),
            http: self.http.clone(),
        }
    }

    pub fn psql(&self, sql: &str) -> String {
        psql(&self.db.0, sql)
    }

    /// POSTs a §12 body and decodes a §12 response. Returns the status on
    /// failure.
    pub fn call<Q: Message, R: Message>(
        &self,
        token: &str,
        path: &str,
        q: &Q,
    ) -> std::result::Result<R, u16> {
        let b = wire::encode(q);
        let r = self
            .http
            .post(format!("{}{path}", self.url))
            .bearer_auth(token)
            .header("content-type", b.content_type)
            .body(b.bytes)
            .send()
            .unwrap();
        decode_response(r)
    }
}

pub fn decode_response<R: Message>(r: reqwest::blocking::Response) -> std::result::Result<R, u16> {
    let status = r.status().as_u16();
    if status != 200 {
        return Err(status);
    }
    let ct = r
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    Ok(wire::decode(&ct, &r.bytes().unwrap()).expect("decode response"))
}

/// The device side of the HTTP API.
#[derive(Clone)]
pub struct HttpTransport {
    pub url: String,
    pub token: String,
    pub http: reqwest::blocking::Client,
}

fn http_err(r: &reqwest::blocking::Response) -> Error {
    Error::Http {
        status: r.status().as_u16(),
        retry_after_ms: r
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
            .map(|s| s * 1000),
    }
}

impl HttpTransport {
    /// `GET /v1/snapshot`.
    pub fn snapshot_info_pub(&mut self) -> SnapshotInfo {
        self.snapshot_info().expect("snapshot info")
    }

    fn send<R: Message>(&self, rb: reqwest::blocking::RequestBuilder) -> Result<R> {
        let r = rb
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| Error::Network(format!("{e:?}")))?;
        if r.status().as_u16() != 200 {
            return Err(http_err(&r));
        }
        let ct = r
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        wire::decode(
            &ct,
            &r.bytes().map_err(|e| Error::Network(format!("{e:?}")))?,
        )
    }

    fn post<Q: Message, R: Message>(&self, path: &str, q: &Q) -> Result<R> {
        let b = wire::encode(q);
        self.send(
            self.http
                .post(format!("{}{path}", self.url))
                .header("content-type", b.content_type)
                .body(b.bytes),
        )
    }
}

/// Body of `POST /v1/sync/buckets`.
struct BucketList(Vec<u8>);

impl Message for BucketList {
    fn to_value(&self) -> ciborium::value::Value {
        use ciborium::value::Value;
        inza_sync::cbor::MapW::new()
            .v(
                0,
                Value::Array(
                    self.0
                        .iter()
                        .map(|b| inza_sync::cbor::uint(*b as u64))
                        .collect(),
                ),
            )
            .build()
    }

    fn from_value(_: ciborium::value::Value) -> Result<Self> {
        unimplemented!()
    }
}

impl Transport for HttpTransport {
    fn sync(&mut self, req: &SyncRequest) -> Result<SyncResponse> {
        self.post("/v1/sync", req)
    }

    fn snapshot_info(&mut self) -> Result<SnapshotInfo> {
        self.send(self.http.get(format!("{}/v1/snapshot", self.url)))
    }

    fn snapshot_range(&mut self, hash: &Hash, offset: u64, len: u64) -> Result<Vec<u8>> {
        let r = self
            .http
            .get(format!("{}/v1/snapshot/{}", self.url, hex(hash)))
            .bearer_auth(&self.token)
            .header("range", format!("bytes={offset}-{}", offset + len - 1))
            .send()
            .map_err(|e| Error::Network(format!("{e:?}")))?;
        if r.status().as_u16() != 206 {
            return Err(http_err(&r));
        }
        Ok(r.bytes()
            .map_err(|e| Error::Network(format!("{e:?}")))?
            .to_vec())
    }

    fn bucket_digests(&mut self) -> Result<BucketDigests> {
        self.send(self.http.get(format!("{}/v1/sync/buckets", self.url)))
    }

    fn bucket_items(&mut self, buckets: &[u8]) -> Result<BucketItems> {
        self.post("/v1/sync/buckets", &BucketList(buckets.to_vec()))
    }

    fn report_repair(&mut self, report: &RepairReport) -> Result<()> {
        let b = wire::encode(report);
        let r = self
            .http
            .post(format!("{}/v1/sync/repair", self.url))
            .bearer_auth(&self.token)
            .header("content-type", b.content_type)
            .body(b.bytes)
            .send()
            .map_err(|e| Error::Network(format!("{e:?}")))?;
        if r.status().as_u16() != 204 {
            return Err(http_err(&r));
        }
        Ok(())
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// A device on an in-memory SQLite database, with the given hooks and a
/// clock that follows real time.
pub fn device(hooks: inza_sync::hooks::Hooks, seed: u64) -> Device {
    let clock = Arc::new(AtomicI64::new(now_ms()));
    device_with_clock(hooks, seed, clock)
}

pub fn device_with_clock(
    hooks: inza_sync::hooks::Hooks,
    seed: u64,
    clock: Arc<AtomicI64>,
) -> Device {
    Device::open(
        rusqlite::Connection::open_in_memory().unwrap(),
        hooks,
        DeviceConfig::default(),
        inza_sync::sim::TestEnv::new(clock, seed),
    )
    .unwrap()
}

/// Syncs until done; asserts no repair was needed.
pub fn sync_done(d: &mut Device, t: &mut dyn Transport) {
    let r = d.sync(t).expect("sync");
    assert!(r.done, "{r:?}");
    assert_eq!(r.repairs, 0, "a digest repair is a bug");
}

/// A TCP proxy in front of a service (Postgres, MinIO) for fault tests: it
/// adds latency to each chunk sent to the service, holds all traffic while
/// paused (a hung service), and cuts every connection while down (a
/// restart or a failover).
pub struct Proxy {
    pub port: u16,
    /// Delay before each chunk that goes to the service, in microseconds.
    pub delay_us: Arc<std::sync::atomic::AtomicU64>,
    pub paused: Arc<std::sync::atomic::AtomicBool>,
    down: Arc<std::sync::atomic::AtomicBool>,
    /// Bumped on `cut`: connections of an older generation close.
    generation: Arc<std::sync::atomic::AtomicU64>,
    _rt: tokio::runtime::Runtime,
}

impl Proxy {
    pub fn start(target_port: u16) -> Proxy {
        use std::sync::atomic::{AtomicBool, AtomicU64};
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let l = listen();
        l.set_nonblocking(true).unwrap();
        let port = l.local_addr().unwrap().port();
        let delay_us = Arc::new(AtomicU64::new(0));
        let paused = Arc::new(AtomicBool::new(false));
        let down = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let (d, p, dn, g) = (
            delay_us.clone(),
            paused.clone(),
            down.clone(),
            generation.clone(),
        );
        rt.spawn(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            loop {
                let Ok((client, _)) = l.accept().await else {
                    continue;
                };
                if dn.load(Ordering::SeqCst) {
                    drop(client);
                    continue;
                }
                let (d, p, g) = (d.clone(), p.clone(), g.clone());
                tokio::spawn(async move {
                    let Ok(server) =
                        tokio::net::TcpStream::connect(("127.0.0.1", target_port)).await
                    else {
                        return;
                    };
                    let _ = client.set_nodelay(true);
                    let _ = server.set_nodelay(true);
                    let mine = g.load(Ordering::SeqCst);
                    let (cr, cw) = client.into_split();
                    let (sr, sw) = server.into_split();
                    let up = pipe(cr, sw, d.clone(), p.clone(), g.clone(), mine);
                    let back = pipe(sr, cw, Arc::new(AtomicU64::new(0)), p, g, mine);
                    tokio::select! { _ = up => {}, _ = back => {} }
                });
            }
        });
        Proxy {
            port,
            delay_us,
            paused,
            down,
            generation,
            _rt: rt,
        }
    }

    pub fn set_delay(&self, d: Duration) {
        self.delay_us.store(d.as_micros() as u64, Ordering::SeqCst);
    }

    pub fn pause(&self, on: bool) {
        self.paused.store(on, Ordering::SeqCst);
    }

    /// Closes every open connection; while `down`, new ones close at once.
    pub fn cut(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// The URL of a test database through this proxy.
    pub fn pg_url(&self, db: &str) -> String {
        format!("postgres://postgres:pw@127.0.0.1:{}/{db}", self.port)
    }
}

async fn pipe(
    mut r: tokio::net::tcp::OwnedReadHalf,
    mut w: tokio::net::tcp::OwnedWriteHalf,
    delay_us: Arc<std::sync::atomic::AtomicU64>,
    paused: Arc<std::sync::atomic::AtomicBool>,
    generation: Arc<std::sync::atomic::AtomicU64>,
    mine: u64,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = tokio::select! {
            n = r.read(&mut buf) => match n { Ok(0) | Err(_) => return, Ok(n) => n },
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                if generation.load(Ordering::SeqCst) != mine { return; }
                continue;
            }
        };
        while paused.load(Ordering::SeqCst) {
            if generation.load(Ordering::SeqCst) != mine {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if generation.load(Ordering::SeqCst) != mine {
            return;
        }
        let d = delay_us.load(Ordering::SeqCst);
        if d > 0 {
            tokio::time::sleep(Duration::from_micros(d)).await;
        }
        if w.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

// ---- live sockets ----

pub type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A §12 message of a socket, decompressed.
pub fn decode_ws(b: &[u8]) -> Vec<u8> {
    let ct = if b.starts_with(&wire::ZSTD_MAGIC) {
        wire::CONTENT_TYPE_CBOR_ZSTD
    } else {
        wire::CONTENT_TYPE_CBOR
    };
    wire::decode_bytes(ct, b).unwrap()
}

/// Opens a live socket; `Err` with the HTTP status if refused.
pub fn try_open_ws(ts: &TestServer, tok: &str) -> std::result::Result<WsStream, u16> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = (ts.url.replace("http://", "ws://") + "/v1/sync/live")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {tok}").parse().unwrap());
    match ts.rt.block_on(tokio_tungstenite::connect_async(req)) {
        Ok((ws, _)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("open socket: {e}"),
    }
}

/// Opens a live socket; panics if refused.
pub fn open_ws(ts: &TestServer, tok: &str) -> WsStream {
    try_open_ws(ts, tok).unwrap_or_else(|s| panic!("socket refused: {s}"))
}

/// The close code of the socket's next frame (pings and pongs skipped).
pub fn close_code(ts: &TestServer, ws: &mut WsStream) -> u16 {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message as Ws;
    ts.rt.block_on(async {
        loop {
            match tokio::time::timeout(Duration::from_secs(30), ws.next())
                .await
                .expect("closed in time")
            {
                Some(Ok(Ws::Ping(_) | Ws::Pong(_))) => continue,
                Some(Ok(Ws::Close(Some(f)))) => return f.code.into(),
                other => panic!("expected a close frame, got {other:?}"),
            }
        }
    })
}

/// Asserts that the socket sends nothing for a while. A wrong push comes
/// within milliseconds of its cause, so a short window finds it.
pub fn assert_quiet(ts: &TestServer, ws: &mut WsStream, what: &str) {
    if let Some(b) = next_binary_within(ts, ws, Duration::from_millis(500)) {
        panic!("{what}: unexpected message of {} bytes", b.len());
    }
}

/// One maintenance pass of the server as if run at `at`.
pub fn maintenance_at(ts: &TestServer, at: i64) {
    let mut obj = ts.state.objects().clone();
    ts.rt
        .block_on(ts.state.blocking(move |mut s| {
            inza_server::run_maintenance(&mut s, &mut obj, at)
                .map_err(inza_sync::server::ServerError::Internal)
        }))
        .unwrap();
}

/// The next binary message within `within`; `None` if none came.
pub fn next_binary_within(ts: &TestServer, ws: &mut WsStream, within: Duration) -> Option<Vec<u8>> {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message as Ws;
    ts.rt.block_on(async {
        let end = tokio::time::Instant::now() + within;
        loop {
            match tokio::time::timeout_at(end, ws.next()).await {
                Ok(Some(Ok(Ws::Binary(b)))) => return Some(decode_ws(&b)),
                Ok(Some(Ok(Ws::Ping(_) | Ws::Pong(_) | Ws::Frame(_)))) => continue,
                Err(_) => return None,
                Ok(other) => {
                    eprintln!("socket ended: {other:?}");
                    return None;
                }
            }
        }
    })
}

/// The next binary message; panics if none comes within 30 s (long: the
/// machine may be busy).
pub fn next_binary(ts: &TestServer, ws: &mut WsStream) -> Vec<u8> {
    next_binary_within(ts, ws, Duration::from_secs(30)).expect("no message in time")
}

/// One request of a device over its socket; applies the reply.
pub fn ws_sync(ts: &TestServer, ws: &mut WsStream, d: &mut Device) {
    use futures_util::SinkExt;
    use inza_sync::device::Next;
    use tokio_tungstenite::tungstenite::Message as Ws;
    let r = d.build_request().unwrap();
    ts.rt
        .block_on(ws.send(Ws::Binary(wire::encode(&r).bytes.into())))
        .unwrap();
    let b = next_binary(ts, ws);
    let resp = SyncResponse::from_cbor(&b).unwrap();
    assert_eq!(d.handle_response(resp).unwrap(), Next::Done);
}

/// Waits for a live push on the socket and applies it.
pub fn ws_push(ts: &TestServer, ws: &mut WsStream, d: &mut Device, within: Duration) -> bool {
    match next_binary_within(ts, ws, within) {
        Some(b) => {
            let ok = inza_sync::protocol::SyncOk::from_cbor(&b).unwrap();
            d.handle_live(ok).unwrap();
            true
        }
        None => false,
    }
}

/// Waits until `f` holds, for at most `within`.
pub fn eventually(within: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + within;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    f()
}
