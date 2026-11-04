//! The HTTP layer: shared state, the router, and the sync handlers.
//!
//! | Route | Use |
//! |---|---|
//! | `POST /v1/sync` | Push and pull (§8.2). Body: `SyncRequest`, response: `SyncResponse`. |
//! | `GET /v1/sync/live` | WebSocket (§8.7), see [`crate::live`]. |
//! | `GET /v1/sync/buckets` | The 256 bucket digests (§9.1). |
//! | `POST /v1/sync/buckets` | Items of some buckets. Body: CBOR `{0: [bucket, ...]}`. |
//! | `POST /v1/sync/repair` | A device reports a digest repair (§9.1). Body: `RepairReport`. |
//! | `GET /v1/snapshot`, `GET /v1/snapshot/{hash}` | Snapshots (§11), see [`crate::snapshot`]. |
//! | `POST /v1/media/…`, `GET /v1/media/{sha256}` | Media (§10), see [`crate::media`]. |
//! | `POST /v1/push/register` | Sets or clears a device's APNs or FCM token, see [`crate::push`]. JSON. |
//! | `/v1/api/…` | The API for web and CLI, see [`crate::api`]. |
//! | `/mcp` | The remote MCP server, see [`crate::mcp`]. |
//! | `GET /healthz` | Health check (database reachable). |
//! | `GET /.well-known/oauth-protected-resource[/mcp]` | Protected resource metadata (RFC 9728). |
//! | everything else | The web app's static files, SPA fallback to `index.html`. |
//!
//! Sync, snapshot and media bodies use the wire format of §12:
//! `Content-Type: application/vnd.inza.sync+cbor` or `…+cbor+zstd`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRef, State};
use axum::http::header::{CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use ciborium::value::Value;
use inza_sync::cbor::{self, MapR, MapW, as_array, uint};
use inza_sync::error::Error;
use inza_sync::event::Body as EventBody;
use inza_sync::hooks::Hooks;
use inza_sync::outcome::Outcome;
use inza_sync::protocol::{EventResult, Message, RepairReport, SyncRequest, SyncResponse};
use inza_sync::server::live::end_cursor;
use inza_sync::server::{Server, ServerConfig, ServerError, ServerTx, Written};
use inza_sync::types::{AccountId, DeviceId, EventId, Hash, Seq};
use inza_sync::wire::{self, CONTENT_TYPE_CBOR, CONTENT_TYPE_CBOR_ZSTD};
use serde::Deserialize;
use sqlx_core::query::query;
use sqlx_postgres::Postgres;
use tower_http::trace::TraceLayer;

use crate::auth::{self, AuthContext, Authed};
use crate::db::{PgStore, PgTx, Timing};
use crate::live::{self, CHANNEL, Hub};
use crate::now_ms;
use crate::ops::CoreOps;
use crate::push::{Platform, PushError, PushMessage, PushSender};
use crate::s3::S3Store;
use crate::{api, mcp, media, snapshot};

/// Parses a lowercase or uppercase hex SHA-256 or BLAKE3 hash.
pub fn parse_hash(s: &str) -> Option<Hash> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut h = [0u8; 32];
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(h)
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
    limiter: RateLimiter,
    snapshot_builds: snapshot::Builds,
    timeouts: crate::config::Timeouts,
    /// Live messages being read at once ([`AppState::live_message`]).
    live_reads: tokio::sync::Semaphore,
    /// MiB of large API and MCP bodies being handled ([`api::large_bodies`]).
    large_bodies: Arc<api::BodyBudget>,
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
    /// Sync requests per second and burst per account (§9.7). A rate of 0
    /// turns the limit off.
    pub rate: (f64, f64),
    pub timeouts: crate::config::Timeouts,
    /// Bytes of large API and MCP bodies handled at once.
    pub large_body_budget: usize,
}

impl AppState {
    pub fn new(p: StateParts) -> AppState {
        let live_reads = p.store.pool.options().get_max_connections() as usize;
        AppState {
            inner: Arc::new(Inner {
                store: p.store,
                objects: p.objects,
                hooks: p.hooks,
                sync_cfg: p.sync_cfg,
                auth: p.auth,
                hub: Arc::new(Hub::default()),
                push: p.push,
                limiter: RateLimiter::new(p.rate.0, p.rate.1),
                snapshot_builds: snapshot::Builds::default(),
                timeouts: p.timeouts,
                live_reads: tokio::sync::Semaphore::new(live_reads),
                large_bodies: Arc::new(api::BodyBudget::new(p.large_body_budget)),
            }),
        }
    }

    pub fn store(&self) -> &PgStore {
        &self.inner.store
    }

    pub fn objects(&self) -> &S3Store {
        &self.inner.objects
    }

    pub fn hooks(&self) -> &Hooks {
        &self.inner.hooks
    }

    pub fn sync_config(&self) -> &ServerConfig {
        &self.inner.sync_cfg
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.inner.hub
    }

    pub fn auth(&self) -> &AuthContext {
        &self.inner.auth
    }

    pub fn timeouts(&self) -> crate::config::Timeouts {
        self.inner.timeouts
    }

    pub(crate) fn large_bodies(&self) -> &Arc<api::BodyBudget> {
        &self.inner.large_bodies
    }

    pub(crate) fn snapshot_builds(&self) -> &snapshot::Builds {
        &self.inner.snapshot_builds
    }

    /// A sync server over the Postgres store. It is cheap: the store is a
    /// pool handle. Each request uses its own; the account lock in Postgres
    /// orders the requests of one account, on every instance.
    pub fn server(&self) -> Server<PgStore> {
        Server::new(
            self.inner.store.clone(),
            self.inner.hooks.clone(),
            self.inner.sync_cfg.clone(),
        )
    }

    /// Runs synchronous server logic on a blocking thread.
    pub async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(Server<PgStore>) -> Result<T, ServerError> + Send + 'static,
    ) -> Result<T, ServerError> {
        let s = self.server();
        tokio::task::spawn_blocking(move || f(s))
            .await
            .unwrap_or_else(|e| Err(task_failed(e)))
    }

    /// The live message of one socket (§8.7): the events after `from`.
    ///
    /// A commit wakes every socket of the account at once, and 1000 sockets
    /// would start 1000 blocking threads that all wait for one of the
    /// pool's connections (each thread costs memory that stays after). At
    /// most as many reads as the pool has connections run at once; the
    /// others wait here, as tasks.
    pub async fn live_message(
        &self,
        account: AccountId,
        device: DeviceId,
        from: Seq,
    ) -> Result<Option<inza_sync::protocol::SyncOk>, ServerError> {
        let _permit = self.inner.live_reads.acquire().await;
        self.blocking(move |mut s| s.live_message(&account, device, from))
            .await
    }

    /// Writes events as the server device (MCP, CLI, API; §3) and wakes the
    /// account's devices. `group`: the bodies apply together (§5.3).
    /// `finish` runs in the write's transaction before it commits
    /// ([`Server::write_with`]); its `Err(r)` rolls the write back.
    pub async fn write<T: Send + 'static, R: Send + 'static>(
        &self,
        account: AccountId,
        bodies: Vec<EventBody>,
        group: bool,
        finish: impl FnOnce(&mut PgTx, &[(EventId, Outcome)]) -> Result<Result<T, R>, ServerError>
        + Send
        + 'static,
    ) -> Result<Result<(Written, T), R>, ServerError> {
        // In a task of its own, as for `sync`.
        let st = self.clone();
        detached(async move {
            let a = account.clone();
            let card_type = st.inner.hooks.card_type();
            let done = st
                .blocking(move |mut s| {
                    let mut keys = Vec::new();
                    for b in &bodies {
                        crate::db::body_keys(b, card_type, &mut keys);
                    }
                    s.store.prefetch(keys);
                    s.write_with(&a, bodies, group, now_ms(), |tx, out| {
                        let head = tx.account()?.head_seq;
                        Ok(finish(tx, out)?.map(|t| (t, head)))
                    })
                })
                .await?;
            Ok(done.map(|(out, (t, head))| {
                if !out.is_empty() {
                    st.committed(&account, None, head);
                }
                (out, t)
            }))
        })
        .await
    }

    /// One sync request (§8.3), for `POST /v1/sync` and the live socket.
    /// `timing`: counts the request's database time.
    pub async fn sync(
        &self,
        account: &AccountId,
        req: SyncRequest,
        timing: Option<Arc<Timing>>,
    ) -> Result<SyncResponse, ServerError> {
        self.inner.limiter.check(account)?;
        // In a task of its own: when the client goes away during the
        // request, axum drops the handler, but the commit in the blocking
        // task happens anyway, and the other devices must still hear of it.
        let st = self.clone();
        let account = account.clone();
        detached(async move {
            let a = account.clone();
            let device = req.device_id;
            let cursor = req.cursor;
            let card_type = st.inner.hooks.card_type();
            let resp = st
                .blocking(move |mut s| {
                    if let Some(t) = timing {
                        s.store.set_timing(t);
                    }
                    s.store
                        .prefetch(crate::db::batch_keys(&req.batch, card_type));
                    s.handle_sync(&a, &req, now_ms())
                })
                .await?;
            if let SyncResponse::Ok(ok) = &resp {
                st.inner.hub.synced(&account, device, end_cursor(ok));
                let stored = ok
                    .results
                    .iter()
                    .any(|(_, r)| matches!(r, EventResult::Stored { seq, .. } if *seq > cursor));
                if stored {
                    st.committed(&account, Some(device), ok.head);
                }
            }
            Ok(resp)
        })
        .await
    }

    /// After a commit with new events (§8.3 step 7): wakes the live sockets
    /// of the account on every instance, and sends silent pushes to the
    /// account's devices other than `from`.
    pub fn committed(&self, account: &AccountId, from: Option<DeviceId>, head: Seq) {
        let st = self.clone();
        let account = account.clone();
        tokio::spawn(async move {
            let key = live::channel_key(&account);
            let mut wait = std::time::Duration::from_millis(100);
            for attempt in 1.. {
                let store = &st.inner.store;
                let r = store
                    .bounded(
                        query::<Postgres>("SELECT pg_notify($1, $2)")
                            .bind(CHANNEL)
                            .bind(&key)
                            .execute(&store.pool),
                    )
                    .await;
                match r {
                    Ok(_) => break,
                    Err(e) if attempt < NOTIFY_ATTEMPTS => {
                        tracing::debug!("NOTIFY failed, trying again: {e}");
                        tokio::time::sleep(wait).await;
                        wait *= 4;
                    }
                    Err(e) => {
                        // The sockets of this instance still get the
                        // change; those of other instances get it with
                        // their device's next sync.
                        tracing::warn!("NOTIFY failed: {e}");
                        st.inner.hub.publish(&key);
                        break;
                    }
                }
            }
            let targets = match st.inner.store.push_targets(&account).await {
                Ok(t) => t,
                Err(e) => {
                    tracing::warn!("push targets: {e}");
                    return;
                }
            };
            for (device, platform, token) in targets {
                if Some(device) == from {
                    continue;
                }
                let msg = PushMessage {
                    account: account.clone(),
                    device,
                    platform,
                    token,
                    head,
                };
                match st.inner.push.send(&msg).await {
                    Ok(()) => {}
                    Err(PushError::Unregistered) => {
                        if let Err(e) = st
                            .inner
                            .store
                            .set_push_target(&account, &device, None)
                            .await
                        {
                            tracing::warn!("clear push token: {e}");
                        }
                    }
                    Err(PushError::Other(e)) => {
                        tracing::warn!(device = %device, "push failed: {e}")
                    }
                }
            }
        });
    }
}

/// `NOTIFY` attempts after a commit (100 ms, then 400 ms apart).
const NOTIFY_ATTEMPTS: u32 = 3;

/// Runs `f` in a task of its own, so dropping the caller does not cancel
/// it.
async fn detached<T: Send + 'static>(
    f: impl std::future::Future<Output = Result<T, ServerError>> + Send + 'static,
) -> Result<T, ServerError> {
    tokio::spawn(f)
        .await
        .unwrap_or_else(|e| Err(task_failed(e)))
}

/// A task that panicked or was cancelled.
pub(crate) fn task_failed(e: tokio::task::JoinError) -> ServerError {
    ServerError::Internal(Error::Storage(format!("task failed: {e}")))
}

/// A token bucket per account for sync requests (§9.7). The sync logic
/// has its own limiter, but each request here uses a new
/// [`Server`], so the buckets live here.
struct RateLimiter {
    per_second: f64,
    burst: f64,
    /// `(tokens, last refill)` per account.
    buckets: Mutex<HashMap<AccountId, (f64, Instant)>>,
}

impl RateLimiter {
    /// Buckets that are full again carry no state; above this many
    /// accounts they are dropped.
    const MAX_ACCOUNTS: usize = 100_000;

    fn new(per_second: f64, burst: f64) -> RateLimiter {
        RateLimiter {
            per_second,
            burst: burst.max(1.0),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn check(&self, account: &AccountId) -> Result<(), ServerError> {
        if self.per_second <= 0.0 {
            return Ok(());
        }
        let now = Instant::now();
        let refill = |tokens: f64, last: Instant| {
            (tokens + now.duration_since(last).as_secs_f64() * self.per_second).min(self.burst)
        };
        let mut b = self.buckets.lock().unwrap();
        if b.len() >= Self::MAX_ACCOUNTS {
            b.retain(|_, (t, at)| refill(*t, *at) < self.burst);
        }
        let (tokens, last) = b.entry(account.clone()).or_insert((self.burst, now));
        *tokens = refill(*tokens, *last);
        *last = now;
        if *tokens < 1.0 {
            let wait = ((1.0 - *tokens) / self.per_second * 1000.0).ceil() as u64;
            return Err(ServerError::TooManyRequests {
                retry_after_ms: wait,
            });
        }
        *tokens -= 1.0;
        Ok(())
    }
}

// ---- wire helpers ----

/// A response with a §12 body.
pub fn cbor_response<M: Message>(m: &M) -> Response {
    let b = wire::encode(m);
    ([(CONTENT_TYPE, b.content_type)], b.bytes).into_response()
}

/// The HTTP response of a request-level error.
pub fn error_response(e: ServerError) -> Response {
    match e {
        ServerError::TooManyRequests { retry_after_ms } => {
            let secs = retry_after_ms.div_ceil(1000).max(1);
            (
                StatusCode::TOO_MANY_REQUESTS,
                [(RETRY_AFTER, secs.to_string())],
                "too many requests",
            )
                .into_response()
        }
        ServerError::UpgradeRequired => {
            (StatusCode::UPGRADE_REQUIRED, "Update Inza").into_response()
        }
        ServerError::PayloadTooLarge => {
            (StatusCode::PAYLOAD_TOO_LARGE, "payload too large").into_response()
        }
        ServerError::BadRequest(m) => (StatusCode::BAD_REQUEST, m).into_response(),
        ServerError::NotFound => StatusCode::NOT_FOUND.into_response(),
        ServerError::Internal(e) => {
            tracing::error!("internal error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// The answer to a request with more items than its route takes.
pub fn too_many() -> Response {
    (StatusCode::PAYLOAD_TOO_LARGE, "too many items").into_response()
}

/// Decodes a §12 request body.
#[allow(clippy::result_large_err)]
pub fn decode_body<M: Message>(headers: &HeaderMap, body: &[u8]) -> Result<M, Response> {
    let ct = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let ct = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if ct != CONTENT_TYPE_CBOR && ct != CONTENT_TYPE_CBOR_ZSTD {
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!("expected {CONTENT_TYPE_CBOR}[+zstd]"),
        )
            .into_response());
    }
    match wire::decode::<M>(&ct, body) {
        Ok(m) => Ok(m),
        // The decompression limit (§8.6).
        Err(Error::Invalid(m)) => Err((StatusCode::PAYLOAD_TOO_LARGE, m).into_response()),
        Err(e) => Err((StatusCode::BAD_REQUEST, e.to_string()).into_response()),
    }
}

/// A handler's early return: the `Err` response of a `Result<_, Response>`.
macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(r) => return r,
        }
    };
}

/// A handler's early return on a [`ServerError`].
macro_rules! srv {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return $crate::app::error_response(e),
        }
    };
}

pub(crate) use {srv, tri};

// ---- sync ----

async fn sync(
    State(st): State<AppState>,
    Authed(c): Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let t0 = Instant::now();
    let req: SyncRequest = tri!(decode_body(&headers, &body));
    let timing = Arc::new(Timing::default());
    let resp = srv!(st.sync(&c.account, req, Some(timing.clone())).await);
    let mut r = cbor_response(&resp);
    if let Ok(v) = server_timing(&timing, t0.elapsed()).parse() {
        r.headers_mut().insert("server-timing", v);
    }
    r
}

/// The `Server-Timing` value of a sync request, in milliseconds: `pool`
/// (waiting for a connection), `lock` (waiting for the account lock), `db`
/// (the other database calls), `app` (the rest: decoding, checks, encoding,
/// scheduling) and `total`.
fn server_timing(t: &Timing, total: std::time::Duration) -> String {
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
    let db = t.db().saturating_sub(t.pool() + t.lock());
    let app = total.saturating_sub(t.db());
    format!(
        "pool;dur={:.2}, lock;dur={:.2}, db;dur={:.2}, app;dur={:.2}, total;dur={:.2}",
        ms(t.pool()),
        ms(t.lock()),
        ms(db),
        ms(app),
        ms(total)
    )
}

async fn bucket_digests(State(st): State<AppState>, Authed(c): Authed) -> Response {
    let r = srv!(st.blocking(move |mut s| s.bucket_digests(&c.account)).await);
    cbor_response(&r)
}

/// Body of `POST /v1/sync/buckets`.
struct BucketList(Vec<u8>);

impl Message for BucketList {
    fn to_value(&self) -> Value {
        MapW::new()
            .v(
                0,
                Value::Array(self.0.iter().map(|b| uint(*b as u64)).collect()),
            )
            .build()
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

async fn bucket_items(
    State(st): State<AppState>,
    Authed(c): Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let BucketList(buckets) = tri!(decode_body(&headers, &body));
    if buckets.len() > 256 {
        return too_many();
    }
    let r = srv!(
        st.blocking(move |mut s| s.bucket_items(&c.account, &buckets))
            .await
    );
    cbor_response(&r)
}

async fn repair(Authed(c): Authed, headers: HeaderMap, body: Bytes) -> Response {
    let r: RepairReport = tri!(decode_body(&headers, &body));
    // Each repair is a bug (§9.1).
    tracing::error!(account = %c.account.0, device = %r.device_id, head = r.head, buckets = ?r.buckets, "device reported a digest repair");
    StatusCode::NO_CONTENT.into_response()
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

async fn push_register(
    State(st): State<AppState>,
    Authed(c): Authed,
    Json(r): Json<PushRegister>,
) -> Response {
    let Ok(u) = uuid::Uuid::parse_str(&r.device_id) else {
        return (StatusCode::BAD_REQUEST, "device_id must be a UUID").into_response();
    };
    let device = DeviceId(*u.as_bytes());
    let target = match (
        r.platform.as_deref().map(Platform::parse),
        r.token.as_deref(),
    ) {
        (Some(Some(p)), Some(t)) if !t.is_empty() && t.len() <= 4096 => Some((p, t)),
        (None, None) => None,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                "platform must be \"apns\" or \"fcm\" with a token, or both null",
            )
                .into_response();
        }
    };
    match st
        .inner
        .store
        .set_push_target(&c.account, &device, target)
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(ServerError::Internal(e)),
    }
}

// ---- health ----

async fn healthz(State(st): State<AppState>) -> Response {
    let check = query::<Postgres>("SELECT 1").execute(&st.inner.store.pool);
    match tokio::time::timeout(std::time::Duration::from_secs(5), check)
        .await
        .unwrap_or(Err(sqlx_core::Error::PoolTimedOut))
    {
        Ok(_) => "ok".into_response(),
        Err(e) => {
            tracing::warn!("health check: {e}");
            (StatusCode::SERVICE_UNAVAILABLE, "database unavailable").into_response()
        }
    }
}

/// The largest body of a sync, media or push request, and of a live
/// message. A batch and the events of a response are at most 1 MiB, and a
/// body of 256 bytes or more is zstd (§8.6, §12), so a valid body is far
/// smaller. The 16 MiB decompression limit applies after this one.
pub const MAX_SYNC_BODY_BYTES: usize = 4 * 1024 * 1024;

/// The router: sync, snapshots, media, push, health, resource metadata,
/// the API, MCP, and the web app.
pub fn router(st: AppState, web_dir: Option<&std::path::Path>) -> Router {
    let limit = DefaultBodyLimit::max(MAX_SYNC_BODY_BYTES);
    let sync_routes = Router::new()
        .route("/v1/sync", post(sync))
        .route("/v1/sync/live", get(live::live))
        .route("/v1/sync/buckets", get(bucket_digests).post(bucket_items))
        .route("/v1/sync/repair", post(repair))
        .route("/v1/snapshot", get(snapshot::info_handler))
        .route("/v1/snapshot/{hash}", get(snapshot::file_handler))
        .route("/v1/media/missing", post(media::missing))
        .route("/v1/media/commit", post(media::commit))
        .route("/v1/media/urls", post(media::urls))
        .route("/v1/media/{sha256}", get(media::get))
        .route("/v1/push/register", post(push_register))
        .route("/v1/{*rest}", any(|| async { StatusCode::NOT_FOUND }))
        .route("/healthz", get(healthz))
        .layer(limit)
        .with_state(st.clone());
    let metadata = Router::new()
        .route(auth::PRM_PATH, get(auth::resource_metadata))
        .route(
            &format!("{}{}", auth::PRM_PATH, auth::MCP_PATH),
            get(auth::mcp_resource_metadata),
        )
        .with_state(st.inner.auth.clone());
    // The API and MCP share one working store cache and write lock.
    let ops = CoreOps::new(st.clone());
    let mut app = sync_routes
        .merge(metadata)
        .merge(api::routes(ops.clone()))
        .merge(mcp::routes(ops));
    if let Some(dir) = web_dir {
        app = app.fallback_service(crate::web::routes(dir));
    }
    // A slow body cannot hold a request open (Timeouts).
    let t = st.timeouts();
    app.layer(tower_http::timeout::RequestBodyTimeoutLayer::new(
        t.body_idle,
    ))
    .layer(tower_http::timeout::RequestBodyDeadlineLayer::new(
        t.body_deadline,
    ))
    .layer(TraceLayer::new_for_http())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inza_sync::types::hex;

    #[test]
    fn hashes() {
        let h = [0xabu8; 32];
        assert_eq!(parse_hash(&hex(&h)), Some(h));
        assert_eq!(parse_hash(&hex(&h).to_uppercase()), Some(h));
        assert_eq!(parse_hash("zz"), None);
        // 64 bytes, but not 64 ASCII characters.
        assert_eq!(parse_hash(&"é".repeat(32)), None);
    }

    #[test]
    fn rate_limit_refills_and_keeps_accounts_apart() {
        let l = RateLimiter::new(1000.0, 2.0);
        let (a, b) = (AccountId("a".into()), AccountId("b".into()));
        assert!(l.check(&a).is_ok() && l.check(&a).is_ok());
        assert!(matches!(
            l.check(&a),
            Err(ServerError::TooManyRequests { .. })
        ));
        assert!(l.check(&b).is_ok());
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(l.check(&a).is_ok());
        assert!(RateLimiter::new(0.0, 0.0).check(&a).is_ok());
    }
}
