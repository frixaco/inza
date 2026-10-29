//! Test infrastructure: Postgres 17 and MinIO in Docker (one pair per test
//! binary, unique names and ports, removed at exit), a server per test on
//! its own database and bucket, and an HTTP transport for inza-sync devices.
//!
//! Set `INZA_TEST_KEEP_CONTAINERS=1` to keep the containers for debugging.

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
use inza_sync::protocol::{BucketDigests, BucketItems, Message, RepairReport, SnapshotInfo, SyncRequest, SyncResponse};
use inza_sync::types::{Hash, hex};
use inza_sync::wire;

pub const MINIO_USER: &str = "minio";
pub const MINIO_PASSWORD: &str = "minio-secret";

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
        let _ = Command::new("docker").arg("rm").arg("-f").args(&names).output();
    }
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn host_port(name: &str, port: &str) -> String {
    let p = docker(&["port", name, port]);
    let first = p.lines().next().expect("port mapping");
    first.rsplit(':').next().unwrap().to_string()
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
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() % 1_000_000
        );
        let pg = format!("inza-test-pg-{id}");
        let minio = format!("inza-test-minio-{id}");
        unsafe { atexit(remove_containers) };
        CONTAINERS.lock().unwrap().push(pg.clone());
        docker(&["run", "-d", "--rm", "--name", &pg, "-e", "POSTGRES_PASSWORD=pw", "-p", "127.0.0.1::5432", "postgres:17"]);
        CONTAINERS.lock().unwrap().push(minio.clone());
        docker(&[
            "run", "-d", "--rm", "--name", &minio,
            "-e", &format!("MINIO_ROOT_USER={MINIO_USER}"),
            "-e", &format!("MINIO_ROOT_PASSWORD={MINIO_PASSWORD}"),
            "-p", "127.0.0.1::9000",
            "pgsty/minio:latest", "server", "/data",
        ]);
        let pg_port = host_port(&pg, "5432/tcp");
        let minio_endpoint = format!("http://127.0.0.1:{}", host_port(&minio, "9000/tcp"));
        let start = Instant::now();
        loop {
            // Over TCP: the init phase of the image only listens on the socket.
            let ok = Command::new("docker")
                .args(["exec", &pg, "psql", "-h", "127.0.0.1", "-U", "postgres", "-c", "SELECT 1"])
                .output()
                .is_ok_and(|o| o.status.success());
            if ok {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "postgres did not start");
            std::thread::sleep(Duration::from_millis(250));
        }
        let http = reqwest::blocking::Client::new();
        loop {
            if http.get(format!("{minio_endpoint}/minio/health/live")).send().is_ok_and(|r| r.status().is_success()) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "minio did not start");
            std::thread::sleep(Duration::from_millis(250));
        }
        Infra { pg, pg_port, minio_endpoint }
    })
}

/// Runs SQL in a database of the test Postgres.
pub fn psql(db: &str, sql: &str) -> String {
    let i = infra();
    docker(&["exec", &i.pg, "psql", "-h", "127.0.0.1", "-U", "postgres", "-d", db, "-tAc", sql])
}

static NEXT_DB: AtomicU32 = AtomicU32::new(0);

/// A fresh database and its URL.
pub fn new_database() -> (String, String) {
    let i = infra();
    let name = format!("t{}_{}", std::process::id(), NEXT_DB.fetch_add(1, Ordering::SeqCst));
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
}

impl Default for Options {
    fn default() -> Self {
        Options { db: None, bucket: None, web_dir: None, rate: (0.0, 0.0), push: Arc::new(LogSender) }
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
        let bucket = o.bucket.unwrap_or_else(|| format!("b-{}", db.0.replace('_', "-")));
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}");
        let cfg = Config {
            bind: "127.0.0.1".into(),
            port,
            public_url: url.clone(),
            database_url: db.1.clone(),
            database_max_connections: 10,
            s3: S3Config {
                endpoint: Some(i.minio_endpoint.clone()),
                public_endpoint: None,
                bucket: bucket.clone(),
                access_key_id: MINIO_USER.into(),
                secret_access_key: MINIO_PASSWORD.into(),
                region: "us-east-1".into(),
                force_path_style: true,
                create_bucket: true,
            },
            auth: AuthConfig {
                issuer: format!("{url}/dev-issuer"),
                audiences: vec![url.clone()],
                jwks_url: None,
                workos_client_id: None,
                scopes_supported: vec!["sync".into()],
            },
            web_dir: o.web_dir,
            dev_issuer: true,
            rate_per_second: o.rate.0,
            rate_burst: o.rate.1,
        };
        let (router, state) = rt.block_on(inza_server::build(&cfg, &inza_server::entry::entry_points(), o.push)).expect("build server");
        rt.spawn(async move { axum::serve(listener, router).await.unwrap() });
        TestServer { rt, url, state, db, bucket, http: reqwest::blocking::Client::new() }
    }

    /// A token from the dev issuer, over HTTP.
    pub fn token_json(&self, body: serde_json::Value) -> String {
        let r: serde_json::Value =
            self.http.post(format!("{}/dev-issuer/token", self.url)).json(&body).send().unwrap().error_for_status().unwrap().json().unwrap();
        r["access_token"].as_str().unwrap().to_string()
    }

    pub fn token(&self, sub: &str) -> String {
        self.token_json(serde_json::json!({ "sub": sub }))
    }

    pub fn transport(&self, token: &str) -> HttpTransport {
        HttpTransport { url: self.url.clone(), token: token.to_string(), http: self.http.clone() }
    }

    pub fn psql(&self, sql: &str) -> String {
        psql(&self.db.0, sql)
    }

    /// POSTs a §12 body and decodes a §12 response. Returns the status on
    /// failure.
    pub fn call<Q: Message, R: Message>(&self, token: &str, path: &str, q: &Q) -> std::result::Result<R, u16> {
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
    let ct = r.headers().get("content-type").unwrap().to_str().unwrap().to_string();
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
        retry_after_ms: r.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<u64>().ok()).map(|s| s * 1000),
    }
}

impl HttpTransport {
    fn send<R: Message>(&self, rb: reqwest::blocking::RequestBuilder) -> Result<R> {
        let r = rb.bearer_auth(&self.token).send().map_err(|e| Error::Network(e.to_string()))?;
        if r.status().as_u16() != 200 {
            return Err(http_err(&r));
        }
        let ct = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        wire::decode(&ct, &r.bytes().map_err(|e| Error::Network(e.to_string()))?)
    }

    fn post<Q: Message, R: Message>(&self, path: &str, q: &Q) -> Result<R> {
        let b = wire::encode(q);
        self.send(self.http.post(format!("{}{path}", self.url)).header("content-type", b.content_type).body(b.bytes))
    }
}

/// Body of `POST /v1/sync/buckets`.
struct BucketList(Vec<u8>);

impl Message for BucketList {
    fn to_value(&self) -> ciborium::value::Value {
        use ciborium::value::Value;
        inza_sync::cbor::MapW::new().v(0, Value::Array(self.0.iter().map(|b| inza_sync::cbor::uint(*b as u64)).collect())).build()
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
            .map_err(|e| Error::Network(e.to_string()))?;
        if r.status().as_u16() != 206 {
            return Err(http_err(&r));
        }
        Ok(r.bytes().map_err(|e| Error::Network(e.to_string()))?.to_vec())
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
            .map_err(|e| Error::Network(e.to_string()))?;
        if r.status().as_u16() != 204 {
            return Err(http_err(&r));
        }
        Ok(())
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

/// A device on an in-memory SQLite database, with the given hooks and a
/// clock that follows real time.
pub fn device(hooks: inza_sync::hooks::Hooks, seed: u64) -> Device {
    let clock = Arc::new(AtomicI64::new(now_ms()));
    device_with_clock(hooks, seed, clock)
}

pub fn device_with_clock(hooks: inza_sync::hooks::Hooks, seed: u64, clock: Arc<AtomicI64>) -> Device {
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
