//! The HTTP layer: shared state, routes, and handlers.
//!
//! | Route | Use |
//! |---|---|
//! | `POST /v1/sync` | Push and pull (§8.2). Body: `SyncRequest`, response: `SyncResponse`. |
//! | `GET /v1/sync/live` | WebSocket (§8.7), see [`crate::live`]. |
//! | `GET /v1/sync/buckets` | The 256 bucket digests (§9.1). |
//! | `POST /v1/sync/buckets` | Items of some buckets. Body: CBOR `{0: [bucket, ...]}`. |
//! | `POST /v1/sync/repair` | A device reports a digest repair (§9.1). Body: `RepairReport`. |
//! | `GET /v1/snapshot` | Builds or reuses a snapshot (§11). Response: `SnapshotInfo`. |
//! | `GET /v1/snapshot/{hash}` | The snapshot file, with HTTP `Range` (206). |
//! | `POST /v1/media/missing` | Which blobs are missing, with presigned PUT URLs (§10). |
//! | `POST /v1/media/commit` | Checks and stores staged uploads (§10). |
//! | `POST /v1/media/urls` | Presigned GET URLs. Body: CBOR `{0: [sha256, ...]}`; response `{0: [[sha256, url or null], ...]}`. Only for blobs the account references and uploaded; else `null`. |
//! | `GET /v1/media/{sha256}` | 302 redirect to a presigned GET URL; 404 unless the account may read the blob (as for `urls`). |
//! | `POST /v1/push/register` | Sets or clears a device's APNs or FCM token. JSON. |
//! | `GET /healthz` | Health check (database reachable). |
//! | `GET /.well-known/oauth-protected-resource[/mcp]` | Protected resource metadata (RFC 9728). |
//! | everything else | The web app's static files, SPA fallback to `index.html`. |
//!
//! Sync and media bodies use the wire format of §12: `Content-Type:
//! application/vnd.inza.sync+cbor` or `…+cbor+zstd`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRef, Path, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_RANGE, CONTENT_TYPE, ETAG, LOCATION, RANGE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use ciborium::value::Value;
use inza_sync::cbor::{self, MapR, MapW, as_array, uint};
use inza_sync::error::Error;
use inza_sync::hooks::Hooks;
use inza_core::media::{UrlsRequest, UrlsResponse};
use inza_sync::media::{self, CommitRequest, CommitResult, MediaIndex, MissingRequest};
use inza_sync::outcome::Outcome;
use inza_sync::event::Body as EventBody;
use inza_sync::protocol::{EventResult, Message, RepairReport, SyncRequest, SyncResponse};
use inza_sync::server::live::end_cursor;
use inza_sync::server::{Server, ServerConfig, ServerError, ServerStore};
use inza_sync::types::{AccountId, DeviceId, EventId, Hash, Seq, hex};
use inza_sync::wire::{self, CONTENT_TYPE_CBOR, CONTENT_TYPE_CBOR_ZSTD, MAX_DECOMPRESSED_BYTES};
use serde::Deserialize;
use sqlx_core::query::query;
use sqlx_postgres::Postgres;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use crate::auth::{self, AuthContext, Authed};
use crate::db::{AccountMediaView, PgMediaIndex, PgStore, PgTx};
use crate::entry::EntryPoint;
use crate::live::{self, CHANNEL, Hub};
use crate::push::{Platform, PushError, PushMessage, PushSender};
use crate::s3::S3Store;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Shared state of all handlers. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    store: PgStore,
    objects: S3Store,
    hooks: Hooks,
    sync_cfg: ServerConfig,
    auth: AuthContext,
    hub: Arc<Hub>,
    push: Arc<dyn PushSender>,
    /// Holds the snapshot cache (§11). Only snapshot calls lock it.
    snapshots: Mutex<Server<PgStore>>,
    snapshot_sizes: Mutex<HashMap<(AccountId, Hash), u64>>,
    /// Token bucket per account (§9.7): (tokens, last refill).
    limiter: Mutex<HashMap<AccountId, (f64, Instant)>>,
    rate: (f64, f64),
}

impl FromRef<AppState> for AuthContext {
    fn from_ref(s: &AppState) -> AuthContext {
        s.inner.auth.clone()
    }
}

/// Parts of [`AppState`].
pub struct StateParts {
    pub store: PgStore,
    pub objects: S3Store,
    pub hooks: Hooks,
    pub sync_cfg: ServerConfig,
    pub auth: AuthContext,
    pub push: Arc<dyn PushSender>,
    /// `(per_second, burst)`.
    pub rate: (f64, f64),
}

impl AppState {
    pub fn new(p: StateParts) -> AppState {
        let snapshots = Server::new(p.store.clone(), p.hooks.clone(), p.sync_cfg.clone());
        AppState {
            inner: Arc::new(Inner {
                store: p.store,
                objects: p.objects,
                hooks: p.hooks,
                sync_cfg: p.sync_cfg,
                auth: p.auth,
                hub: Arc::new(Hub::default()),
                push: p.push,
                snapshots: Mutex::new(snapshots),
                snapshot_sizes: Mutex::new(HashMap::new()),
                limiter: Mutex::new(HashMap::new()),
                rate: p.rate,
            }),
        }
    }

    pub fn store(&self) -> &PgStore {
        &self.inner.store
    }

    pub fn objects(&self) -> &S3Store {
        &self.inner.objects
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.inner.hub
    }

    pub fn auth(&self) -> &AuthContext {
        &self.inner.auth
    }

    /// A sync server over the Postgres store. It is cheap: the store is a
    /// pool handle. Each request uses its own; the account lock in Postgres
    /// orders requests of one account.
    pub fn server(&self) -> Server<PgStore> {
        Server::new(self.inner.store.clone(), self.inner.hooks.clone(), self.inner.sync_cfg.clone())
    }

    /// Runs synchronous server logic on a blocking thread.
    pub async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(Server<PgStore>) -> Result<T, ServerError> + Send + 'static,
    ) -> Result<T, ServerError> {
        let s = self.server();
        tokio::task::spawn_blocking(move || f(s))
            .await
            .unwrap_or_else(|e| Err(ServerError::Internal(Error::Storage(format!("task failed: {e}")))))
    }

    /// A read-only `REPEATABLE READ` transaction on one account's replica.
    pub async fn read<T: Send + 'static>(
        &self,
        account: AccountId,
        f: impl FnOnce(&mut PgTx) -> inza_sync::Result<T> + Send + 'static,
    ) -> Result<T, ServerError> {
        self.blocking(move |mut s| {
            let mut tx = s.store.begin(&account, false)?;
            Ok(f(&mut tx)?)
        })
        .await
    }

    /// Writes events as the server device (MCP, CLI, API; §3) and wakes the
    /// account's devices. `group`: the bodies apply together (§5.3).
    pub async fn write(&self, account: AccountId, bodies: Vec<EventBody>, group: bool) -> Result<Vec<(EventId, Outcome)>, ServerError> {
        if bodies.is_empty() {
            return Ok(Vec::new());
        }
        let a = account.clone();
        let (out, head) = self
            .blocking(move |mut s| {
                let out = s.write(&a, bodies, group, now_ms())?;
                let mut tx = s.store.begin(&a, false)?;
                let head = inza_sync::server::ServerTx::account(&mut tx)?.head_seq;
                Ok((out, head))
            })
            .await?;
        self.committed(&account, None, head);
        Ok(out)
    }

    fn check_rate(&self, account: &AccountId) -> Result<(), ServerError> {
        let (per_s, burst) = self.inner.rate;
        if per_s <= 0.0 {
            return Ok(());
        }
        let mut l = self.inner.limiter.lock().unwrap();
        let now = Instant::now();
        if l.len() > 100_000 {
            l.retain(|_, (t, at)| *t < burst || now.duration_since(*at).as_secs() < 60);
        }
        let (tokens, last) = l.entry(account.clone()).or_insert((burst, now));
        *tokens = (*tokens + now.duration_since(*last).as_secs_f64() * per_s).min(burst);
        *last = now;
        if *tokens < 1.0 {
            let wait = ((1.0 - *tokens) / per_s * 1000.0).ceil() as u64;
            return Err(ServerError::TooManyRequests { retry_after_ms: wait });
        }
        *tokens -= 1.0;
        Ok(())
    }

    /// One sync request (§8.3), for `POST /v1/sync` and the live socket.
    pub async fn sync(&self, account: &AccountId, req: SyncRequest) -> Result<SyncResponse, ServerError> {
        self.check_rate(account)?;
        let a = account.clone();
        let device = req.device_id;
        let cursor = req.cursor;
        let resp = self.blocking(move |mut s| s.handle_sync(&a, &req, now_ms())).await?;
        if let SyncResponse::Ok(ok) = &resp {
            self.inner.hub.synced(account, device, end_cursor(ok));
            let stored = ok.results.iter().any(|(_, r)| matches!(r, EventResult::Stored { seq, .. } if *seq > cursor));
            if stored {
                self.committed(account, Some(device), ok.head);
            }
        }
        Ok(resp)
    }

    /// After a commit with new events (§8.3 step 7): wakes the live sockets
    /// of the account on every instance, and sends silent pushes to the
    /// other devices.
    pub fn committed(&self, account: &AccountId, from: Option<DeviceId>, head: Seq) {
        let st = self.clone();
        let account = account.clone();
        tokio::spawn(async move {
            let r = query::<Postgres>("SELECT pg_notify($1, $2)").bind(CHANNEL).bind(&account.0).execute(&st.inner.store.pool).await;
            if let Err(e) = r {
                tracing::warn!("NOTIFY failed: {e}");
                st.inner.hub.publish(&account.0);
            }
            let targets = match st.inner.store.push_targets(&account).await {
                Ok(t) => t,
                Err(e) => {
                    tracing::warn!("push targets: {e}");
                    return;
                }
            };
            for (device, platform, token) in targets {
                let Some(platform) = Platform::parse(&platform) else { continue };
                if Some(device) == from {
                    continue;
                }
                let msg = PushMessage { account: account.clone(), device, platform, token, head };
                match st.inner.push.send(&msg).await {
                    Ok(()) => {}
                    Err(PushError::Unregistered) => {
                        if let Err(e) = st.inner.store.set_push_target(&account, &device, None).await {
                            tracing::warn!("clear push token: {e}");
                        }
                    }
                    Err(PushError::Other(e)) => tracing::warn!(device = %device, "push failed: {e}"),
                }
            }
        });
    }
}

// ---- wire helpers ----

/// A response with a §12 body.
pub fn cbor_response<M: Message>(m: &M) -> Response {
    let b = wire::encode(m);
    ([(CONTENT_TYPE, b.content_type)], b.bytes).into_response()
}

fn error_response(e: ServerError) -> Response {
    match e {
        ServerError::TooManyRequests { retry_after_ms } => {
            let secs = retry_after_ms.div_ceil(1000).max(1);
            (StatusCode::TOO_MANY_REQUESTS, [(RETRY_AFTER, secs.to_string())], "too many requests").into_response()
        }
        ServerError::UpgradeRequired => (StatusCode::UPGRADE_REQUIRED, "Update Inza").into_response(),
        ServerError::PayloadTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "payload too large").into_response(),
        ServerError::BadRequest(m) => (StatusCode::BAD_REQUEST, m).into_response(),
        ServerError::NotFound => StatusCode::NOT_FOUND.into_response(),
        ServerError::Internal(e) => {
            tracing::error!("internal error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Decodes a §12 request body.
#[allow(clippy::result_large_err)]
pub fn decode_body<M: Message>(headers: &HeaderMap, body: &[u8]) -> Result<M, Response> {
    let ct = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let ct = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if ct != CONTENT_TYPE_CBOR && ct != CONTENT_TYPE_CBOR_ZSTD {
        return Err((StatusCode::UNSUPPORTED_MEDIA_TYPE, format!("expected {CONTENT_TYPE_CBOR}[+zstd]")).into_response());
    }
    match wire::decode::<M>(&ct, body) {
        Ok(m) => Ok(m),
        Err(Error::Invalid(m)) => Err((StatusCode::PAYLOAD_TOO_LARGE, m).into_response()),
        Err(e) => Err((StatusCode::BAD_REQUEST, e.to_string()).into_response()),
    }
}

macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(r) => return r,
        }
    };
}

macro_rules! srv {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return error_response(e),
        }
    };
}

// ---- sync ----

async fn sync(State(st): State<AppState>, Authed(c): Authed, headers: HeaderMap, body: Bytes) -> Response {
    let req: SyncRequest = tri!(decode_body(&headers, &body));
    let resp = srv!(st.sync(&c.account, req).await);
    cbor_response(&resp)
}

async fn bucket_digests(State(st): State<AppState>, Authed(c): Authed) -> Response {
    let r = srv!(st.blocking(move |mut s| s.bucket_digests(&c.account)).await);
    cbor_response(&r)
}

/// Body of `POST /v1/sync/buckets`.
struct BucketList(Vec<u8>);

impl Message for BucketList {
    fn to_value(&self) -> Value {
        MapW::new().v(0, Value::Array(self.0.iter().map(|b| uint(*b as u64)).collect())).build()
    }

    fn from_value(v: Value) -> inza_sync::Result<Self> {
        let mut m = MapR::new(v)?;
        let b = as_array(m.req(0)?)?
            .iter()
            .map(|b| u8::try_from(cbor::as_u64(b)?).map_err(|_| Error::Decode("bucket".into())))
            .collect::<inza_sync::Result<_>>()?;
        Ok(BucketList(b))
    }
}

async fn bucket_items(State(st): State<AppState>, Authed(c): Authed, headers: HeaderMap, body: Bytes) -> Response {
    let BucketList(buckets) = tri!(decode_body(&headers, &body));
    if buckets.len() > 256 {
        return (StatusCode::BAD_REQUEST, "too many buckets").into_response();
    }
    let r = srv!(st.blocking(move |mut s| s.bucket_items(&c.account, &buckets)).await);
    cbor_response(&r)
}

async fn repair(Authed(c): Authed, headers: HeaderMap, body: Bytes) -> Response {
    let r: RepairReport = tri!(decode_body(&headers, &body));
    // Each repair is a bug (§9.1).
    tracing::error!(account = %c.account.0, device = %r.device_id, head = r.head, buckets = ?r.buckets, "device reported a digest repair");
    StatusCode::NO_CONTENT.into_response()
}

// ---- snapshots ----

async fn snapshot_info(State(st): State<AppState>, Authed(c): Authed) -> Response {
    let st2 = st.clone();
    let a = c.account.clone();
    let info = srv!(
        tokio::task::spawn_blocking(move || st2.inner.snapshots.lock().unwrap().snapshot_info(&a, now_ms()))
            .await
            .unwrap_or_else(|e| Err(ServerError::Internal(Error::Storage(e.to_string()))))
    );
    st.inner.snapshot_sizes.lock().unwrap().insert((c.account, info.hash), info.size);
    cbor_response(&info)
}

/// Parses a single `Range: bytes=…` against `size`. `Ok(None)`: no range.
/// `Err(())`: unsatisfiable or unsupported.
#[allow(clippy::result_unit_err)]
pub fn parse_range(h: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let spec = h.trim().strip_prefix("bytes=").ok_or(())?;
    if spec.contains(',') {
        return Err(());
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (a, b) = (a.trim(), b.trim());
    let (lo, hi) = if a.is_empty() {
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        (size.saturating_sub(n), size.checked_sub(1).ok_or(())?)
    } else {
        let lo: u64 = a.parse().map_err(|_| ())?;
        let hi: u64 = if b.is_empty() { size.saturating_sub(1) } else { b.parse::<u64>().map_err(|_| ())?.min(size.saturating_sub(1)) };
        (lo, hi)
    };
    if lo >= size || lo > hi {
        return Err(());
    }
    Ok(Some((lo, hi)))
}

async fn snapshot_file(State(st): State<AppState>, Authed(c): Authed, Path(hash): Path<String>, headers: HeaderMap) -> Response {
    let Some(h) = parse_hash(&hash) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(size) = st.inner.snapshot_sizes.lock().unwrap().get(&(c.account.clone(), h)).copied() else {
        return (StatusCode::NOT_FOUND, "unknown snapshot; GET /v1/snapshot first").into_response();
    };
    let range = match headers.get(RANGE).and_then(|v| v.to_str().ok()) {
        None => None,
        Some(r) => match parse_range(r, size) {
            Ok(r) => r,
            Err(()) => {
                return (StatusCode::RANGE_NOT_SATISFIABLE, [(CONTENT_RANGE, format!("bytes */{size}"))]).into_response();
            }
        },
    };
    let (lo, hi) = range.unwrap_or((0, size.saturating_sub(1)));
    let len = if size == 0 { 0 } else { hi - lo + 1 };
    let st2 = st.clone();
    let a = c.account.clone();
    let bytes = srv!(
        tokio::task::spawn_blocking(move || st2.inner.snapshots.lock().unwrap().snapshot_range(&a, &h, lo, len))
            .await
            .unwrap_or_else(|e| Err(ServerError::Internal(Error::Storage(e.to_string()))))
    );
    let mut r = bytes.into_response();
    let hd = r.headers_mut();
    hd.insert(CONTENT_TYPE, HeaderValue::from_static("application/vnd.sqlite3"));
    hd.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(v) = HeaderValue::from_str(&format!("\"{}\"", hex(&h))) {
        hd.insert(ETAG, v);
    }
    if range.is_some() {
        *r.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {lo}-{hi}/{size}")) {
            r.headers_mut().insert(CONTENT_RANGE, v);
        }
    }
    r
}

// ---- media ----

fn parse_hash(s: &str) -> Option<Hash> {
    if s.len() != 64 {
        return None;
    }
    let mut h = [0u8; 32];
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(h)
}

fn storage<T>(r: inza_sync::Result<T>) -> Result<T, ServerError> {
    r.map_err(ServerError::Internal)
}

async fn media_missing(State(st): State<AppState>, Authed(c): Authed, headers: HeaderMap, body: Bytes) -> Response {
    let req: MissingRequest = tri!(decode_body(&headers, &body));
    if req.items.len() > 10_000 {
        return (StatusCode::PAYLOAD_TOO_LARGE, "too many items").into_response();
    }
    let (mut idx, mut obj) = (st.inner.store.media(), st.inner.objects.clone());
    let r = srv!(
        st.blocking(move |_| {
            let mut uuid = || *uuid::Uuid::new_v4().as_bytes();
            // "Present" only for blobs this account uploaded (§10 access).
            let mut view = AccountMediaView { idx: &mut idx, account: c.account.clone() };
            storage(media::missing(&mut view, &mut obj, &c.account, &req, now_ms(), &mut uuid))
        })
        .await
    );
    cbor_response(&r)
}

async fn media_commit(State(st): State<AppState>, Authed(c): Authed, headers: HeaderMap, body: Bytes) -> Response {
    let req: CommitRequest = tri!(decode_body(&headers, &body));
    if req.staging_keys.len() > 1000 {
        return (StatusCode::PAYLOAD_TOO_LARGE, "too many items").into_response();
    }
    let (mut idx, mut obj) = (st.inner.store.media(), st.inner.objects.clone());
    let r = srv!(
        st.blocking(move |_| {
            // A device cannot sign CompleteMultipartUpload; the server
            // completes multipart uploads before the check.
            let mut shas = HashMap::new();
            for key in &req.staging_keys {
                if let Some(up) = storage(idx.upload(&c.account, key))? {
                    if let Some(id) = &up.multipart_id {
                        obj.finish_multipart(key, id);
                    }
                    shas.insert(key.clone(), up.sha256);
                }
            }
            let r = storage(media::commit(&mut idx, &mut obj, &c.account, &req, now_ms()))?;
            // The account showed it has these bytes: it may read the blob.
            for (key, res) in &r.results {
                if *res == CommitResult::Stored
                    && let Some(sha) = shas.get(key)
                {
                    storage(idx.mark_uploaded(&c.account, sha))?;
                }
            }
            Ok(r)
        })
        .await
    );
    cbor_response(&r)
}

/// Presigned GET URLs, only for blobs that the account may read: it
/// references them and uploaded them (`0003_account_media.sql`). Any other
/// hash gets `null`, the same answer as for a blob that does not exist, so
/// the response does not tell whether another account has the blob.
fn readable_urls(idx: &mut PgMediaIndex, obj: &mut S3Store, account: &AccountId, hashes: Vec<Hash>) -> Result<Vec<(Hash, Option<String>)>, ServerError> {
    let ok = storage(idx.readable_by(account, &hashes))?;
    let mut out = Vec::with_capacity(hashes.len());
    for h in hashes {
        let url = if ok.contains(&h) { storage(media::download_url(idx, obj, &h))? } else { None };
        out.push((h, url));
    }
    Ok(out)
}

async fn media_urls(State(st): State<AppState>, Authed(c): Authed, headers: HeaderMap, body: Bytes) -> Response {
    let UrlsRequest(hashes) = tri!(decode_body(&headers, &body));
    if hashes.len() > 1000 {
        return (StatusCode::PAYLOAD_TOO_LARGE, "too many items").into_response();
    }
    let (mut idx, mut obj) = (st.inner.store.media(), st.inner.objects.clone());
    let r = srv!(st.blocking(move |_| Ok(UrlsResponse(readable_urls(&mut idx, &mut obj, &c.account, hashes)?))).await);
    cbor_response(&r)
}

async fn media_get(State(st): State<AppState>, Authed(c): Authed, Path(sha): Path<String>) -> Response {
    let Some(h) = parse_hash(&sha) else { return StatusCode::NOT_FOUND.into_response() };
    let (mut idx, mut obj) = (st.inner.store.media(), st.inner.objects.clone());
    let url = srv!(
        st.blocking(move |_| Ok(readable_urls(&mut idx, &mut obj, &c.account, vec![h])?.pop().and_then(|(_, u)| u))).await
    );
    match url {
        Some(u) => (StatusCode::FOUND, [(LOCATION, u)]).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ---- push ----

#[derive(Deserialize)]
struct PushRegister {
    /// The device ID (UUID, as in sync).
    device_id: String,
    /// `"apns"` or `"fcm"`; `null` with `token: null` clears the target.
    platform: Option<String>,
    token: Option<String>,
}

async fn push_register(State(st): State<AppState>, Authed(c): Authed, Json(r): Json<PushRegister>) -> Response {
    let Ok(u) = uuid::Uuid::parse_str(&r.device_id) else {
        return (StatusCode::BAD_REQUEST, "device_id must be a UUID").into_response();
    };
    let device = DeviceId(*u.as_bytes());
    let target = match (r.platform.as_deref(), r.token.as_deref()) {
        (Some(p), Some(t)) if Platform::parse(p).is_some() && !t.is_empty() && t.len() <= 4096 => Some((p, t)),
        (None, None) => None,
        _ => return (StatusCode::BAD_REQUEST, "platform must be \"apns\" or \"fcm\" with a token, or both null").into_response(),
    };
    match st.inner.store.set_push_target(&c.account, &device, target).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(ServerError::Internal(Error::Storage(e.to_string()))),
    }
}

// ---- health ----

async fn healthz(State(st): State<AppState>) -> Response {
    match query::<Postgres>("SELECT 1").execute(&st.inner.store.pool).await {
        Ok(_) => "ok".into_response(),
        Err(e) => {
            tracing::warn!("health check: {e}");
            (StatusCode::SERVICE_UNAVAILABLE, "database unavailable").into_response()
        }
    }
}

/// The router: sync, media, push, health, resource metadata, the entry
/// points, and the web app.
pub fn router(st: AppState, entry_points: &[Box<dyn EntryPoint>], web_dir: Option<&std::path::Path>) -> Router {
    let limit = DefaultBodyLimit::max(MAX_DECOMPRESSED_BYTES + 64 * 1024);
    let v1 = Router::new()
        .route("/v1/sync", post(sync))
        .route("/v1/sync/live", get(live::live))
        .route("/v1/sync/buckets", get(bucket_digests).post(bucket_items))
        .route("/v1/sync/repair", post(repair))
        .route("/v1/snapshot", get(snapshot_info))
        .route("/v1/snapshot/{hash}", get(snapshot_file))
        .route("/v1/media/missing", post(media_missing))
        .route("/v1/media/commit", post(media_commit))
        .route("/v1/media/urls", post(media_urls))
        .route("/v1/media/{sha256}", get(media_get))
        .route("/v1/push/register", post(push_register))
        .route("/v1/{*rest}", axum::routing::any(|| async { StatusCode::NOT_FOUND }))
        .route("/healthz", get(healthz))
        .layer(limit)
        .with_state(st.clone());
    let wk = Router::new()
        .route(auth::PRM_PATH, get(auth::resource_metadata))
        .route(&format!("{}{}", auth::PRM_PATH, auth::MCP_PATH), get(auth::mcp_resource_metadata))
        .with_state(st.inner.auth.clone());
    let mut app = v1.merge(wk);
    for e in entry_points {
        tracing::info!("entry point: {}", e.name());
        app = app.merge(e.routes(st.clone()));
    }
    if let Some(dir) = web_dir {
        let index = dir.join("index.html");
        app = app.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)));
    }
    app.layer(TraceLayer::new_for_http())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-9", 100), Ok(Some((0, 9))));
        assert_eq!(parse_range("bytes=90-", 100), Ok(Some((90, 99))));
        assert_eq!(parse_range("bytes=-10", 100), Ok(Some((90, 99))));
        assert_eq!(parse_range("bytes=95-200", 100), Ok(Some((95, 99))));
        assert_eq!(parse_range("bytes=100-", 100), Err(()));
        assert_eq!(parse_range("bytes=5-1", 100), Err(()));
        assert_eq!(parse_range("bytes=0-1,5-6", 100), Err(()));
        assert_eq!(parse_range("items=0-1", 100), Err(()));
    }

    #[test]
    fn hashes() {
        let h = [0xabu8; 32];
        assert_eq!(parse_hash(&hex(&h)), Some(h));
        assert_eq!(parse_hash("zz"), None);
    }
}
