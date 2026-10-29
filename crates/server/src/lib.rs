//! The Inza server (ABOUT.md, Server and Deployment): one binary that
//! serves sync, media, push registration, the protected resource metadata,
//! and the web app's static files, over Postgres and S3-compatible storage.
//! The three entry points (sync, the API for web and CLI, MCP) call the same
//! core operations: [`api`] and [`mcp`] share the tool table [`tools`] and
//! the core operations on the server replica [`ops`].
//!
//! - [`app`]: state, router, sync handlers. [`live`]: the WebSocket
//!   channel. [`snapshot`]: §11 snapshots. [`media`]: §10 media routes.
//! - [`db`]: the Postgres [`inza_sync::server::ServerStore`] and media tables.
//! - [`s3`]: the S3 [`inza_sync::media::ObjectStore`].
//! - [`auth`]: JWT verification through JWKS; [`workos`]: WorkOS specifics;
//!   [`dev_issuer`]: a local OIDC issuer for development (feature
//!   `dev-issuer`).
//! - [`push`]: APNs/FCM sender trait. [`domain`]: the seam to the core.

pub mod api;
pub mod app;
pub mod auth;
pub mod config;
pub mod db;
#[cfg(feature = "dev-issuer")]
pub mod dev_issuer;
pub mod domain;
pub mod live;
pub mod mcp;
pub mod media;
pub mod ops;
pub mod push;
pub mod s3;
pub mod snapshot;
pub mod tools;
pub mod workos;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use inza_sync::media::{DELETE_DELAY_MS, MediaIndex, ObjectStore, STAGING_TTL_MS};
use inza_sync::server::{ServerConfig, ServerStore};

use crate::app::{AppState, StateParts, now_ms};
use crate::auth::{AuthContext, Verifier};
use crate::config::Config;
use crate::db::PgStore;
use crate::push::PushSender;
use crate::s3::S3Store;

/// How long [`serve`] waits for open connections at shutdown.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(20);

/// Serves `router` on `listener` until `shutdown` completes, then waits up
/// to [`SHUTDOWN_GRACE`] for open requests.
///
/// The same as `axum::serve`, with the limits that it leaves out: a
/// connection that sends nothing, or stays idle between requests, for
/// `idle` closes ([`IdleIo`]); a client must send a request's headers
/// within `idle` too. Without them, a client could hold any number of
/// connections for ever. Slow bodies: the router's body layers.
pub async fn serve(
    listener: tokio::net::TcpListener,
    router: Router,
    idle: Duration,
    shutdown: impl std::future::Future<Output = ()>,
) {
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    use hyper_util::server::conn::auto::Builder;
    use hyper_util::service::TowerToHyperService;

    let mut builder = Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(idle);
    builder
        .http2()
        .timer(TokioTimer::new())
        .enable_connect_protocol()
        .keep_alive_interval(Some(idle));
    let graceful = hyper_util::server::graceful::GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
        let stream = tokio::select! {
            r = listener.accept() => match r {
                Ok((s, _)) => s,
                Err(e) => {
                    // Out of file descriptors, for example: wait, do not spin.
                    tracing::warn!("accept: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            _ = &mut shutdown => break,
        };
        let _ = stream.set_nodelay(true);
        let state = Arc::new(ConnState::default());
        let io = IdleIo {
            io: stream,
            state: state.clone(),
            limit: idle,
            timer: Box::pin(tokio::time::sleep(idle)),
        };
        let svc = TowerToHyperService::new(router.clone());
        let svc = hyper::service::service_fn(move |req| {
            let busy = Busy::new(state.clone());
            let fut = hyper::service::Service::call(&svc, req);
            async move {
                let r = fut.await;
                if let Ok(r) = &r
                    && r.status() == axum::http::StatusCode::SWITCHING_PROTOCOLS
                {
                    // A WebSocket: it has its own pings and limits.
                    busy.0.upgraded.store(true, Ordering::SeqCst);
                }
                drop(busy);
                r
            }
        });
        let conn = builder
            .serve_connection_with_upgrades(TokioIo::new(io), svc)
            .into_owned();
        let conn = graceful.watch(conn);
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::debug!("connection: {e}");
            }
        });
    }
    drop(listener);
    tokio::select! {
        _ = graceful.shutdown() => {}
        _ = tokio::time::sleep(SHUTDOWN_GRACE) => tracing::warn!("shutdown: closing open connections"),
    }
}

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// What [`IdleIo`] needs to know about its connection.
#[derive(Default)]
struct ConnState {
    /// Requests in progress.
    busy: AtomicUsize,
    /// The connection became a WebSocket.
    upgraded: AtomicBool,
}

/// One request in progress, until dropped.
struct Busy(Arc<ConnState>);

impl Busy {
    fn new(s: Arc<ConnState>) -> Busy {
        s.busy.fetch_add(1, Ordering::SeqCst);
        Busy(s)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A connection that ends (reads EOF) when it moved no byte for `limit`
/// while no request was in progress: a client that connects and sends
/// nothing, or keeps an idle connection. hyper's header timeout starts
/// only at the first byte of a request.
struct IdleIo {
    io: tokio::net::TcpStream,
    state: Arc<ConnState>,
    limit: Duration,
    timer: std::pin::Pin<Box<tokio::time::Sleep>>,
}

impl IdleIo {
    fn moved(&mut self) {
        let at = tokio::time::Instant::now() + self.limit;
        self.timer.as_mut().reset(at);
    }
}

impl tokio::io::AsyncRead for IdleIo {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        use std::future::Future;
        use std::task::Poll;
        let before = buf.filled().len();
        match std::pin::Pin::new(&mut self.io).poll_read(cx, buf) {
            Poll::Ready(r) => {
                if buf.filled().len() > before {
                    self.moved();
                }
                Poll::Ready(r)
            }
            Poll::Pending => {
                while self.timer.as_mut().poll(cx).is_ready() {
                    let s = &self.state;
                    if s.busy.load(Ordering::SeqCst) == 0 && !s.upgraded.load(Ordering::SeqCst) {
                        return Poll::Ready(Ok(()));
                    }
                    self.moved();
                }
                Poll::Pending
            }
        }
    }
}

impl tokio::io::AsyncWrite for IdleIo {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let r = std::pin::Pin::new(&mut self.io).poll_write(cx, buf);
        if matches!(r, std::task::Poll::Ready(Ok(n)) if n > 0) {
            self.moved();
        }
        r
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let r = std::pin::Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        if matches!(r, std::task::Poll::Ready(Ok(n)) if n > 0) {
            self.moved();
        }
        r
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
}

/// How often the maintenance task runs (media GC, log pruning).
pub const MAINTENANCE_EVERY: Duration = Duration::from_secs(3600);

/// Builds the server: connects to Postgres (runs migrations) and S3, makes
/// the §9.2 head jump for accounts on an older epoch, and starts the
/// background tasks. Must run inside a multi-thread tokio runtime.
pub async fn build(cfg: &Config, push: Arc<dyn PushSender>) -> Result<(Router, AppState), String> {
    let pool = db::connect(&cfg.database_url, cfg.database_max_connections).await?;
    let hooks = domain::hooks();
    let store =
        PgStore::new(pool.clone(), hooks.card_type()).with_query_timeout(cfg.timeouts.db_query);
    let objects = S3Store::new(&cfg.s3, cfg.timeouts.s3_request);
    if cfg.s3.create_bucket {
        objects.ensure_bucket().await.map_err(|e| e.to_string())?;
    }
    #[cfg_attr(not(feature = "dev-issuer"), allow(unused_mut))]
    let mut auth_cfg = cfg.auth.clone();
    #[cfg(feature = "dev-issuer")]
    let dev = match cfg.dev_issuer {
        false => None,
        true => Some(
            dev_issuer::DevIssuer::load(
                &pool,
                auth_cfg.issuer.clone(),
                auth_cfg.audiences[0].clone(),
            )
            .await?,
        ),
    };
    #[cfg(feature = "dev-issuer")]
    if dev.is_some() {
        if auth_cfg.jwks_url.is_none() {
            // Fetch the keys from this process, not through PUBLIC_URL.
            auth_cfg.jwks_url = Some(format!(
                "http://127.0.0.1:{}{}/jwks",
                cfg.port,
                dev_issuer::PATH
            ));
        }
        tracing::warn!(issuer = %auth_cfg.issuer, "DEV ISSUER ENABLED: anyone can mint tokens. Never use in production.");
    }
    let auth = AuthContext {
        verifier: Verifier::new(auth_cfg),
        public_url: cfg.public_url.clone(),
    };
    let st = AppState::new(StateParts {
        store,
        objects,
        hooks,
        sync_cfg: ServerConfig::default(),
        auth,
        push,
        rate: (cfg.rate_per_second, cfg.rate_burst),
        timeouts: cfg.timeouts,
    });
    st.blocking(|mut s| epoch_jump(&mut s).map_err(inza_sync::server::ServerError::Internal))
        .await
        .map_err(|e| format!("epoch check: {e:?}"))?;
    tokio::spawn(live::listen(pool, st.hub().clone()));
    tokio::spawn(maintenance(st.clone()));
    let router = app::router(st.clone(), cfg.web_dir.as_deref());
    #[cfg(feature = "dev-issuer")]
    let router = match dev {
        Some(d) => router.nest(dev_issuer::PATH, d.router()),
        None => router,
    };
    Ok((router, st))
}

/// §9.2: at the first start on a new epoch, moves `head_seq` of every
/// account written on an older epoch up by 2^40. (The sync logic also
/// does it at an account's first write; doing it at startup makes it
/// independent of traffic.)
fn epoch_jump(s: &mut inza_sync::server::Server<PgStore>) -> inza_sync::Result<()> {
    let epoch = s.store.current_epoch()?;
    let rt = tokio::runtime::Handle::current();
    let accounts = rt
        .block_on(s.store.accounts_on_other_epoch(&epoch))
        .map_err(|e| inza_sync::Error::Storage(e.to_string()))?;
    if !accounts.is_empty() {
        tracing::warn!(
            n = accounts.len(),
            "new database epoch: moving account heads up by 2^40"
        );
    }
    for a in accounts {
        s.write(&a, Vec::new(), false, now_ms())
            .map_err(|e| inza_sync::Error::Storage(format!("{e:?}")))?;
    }
    Ok(())
}

/// Media GC (§10) and log pruning (§11), once per [`MAINTENANCE_EVERY`].
async fn maintenance(st: AppState) {
    let mut tick = tokio::time::interval(MAINTENANCE_EVERY);
    loop {
        tick.tick().await;
        let mut obj = st.objects().clone();
        let r = st
            .blocking(move |mut s| {
                run_maintenance(&mut s, &mut obj, now_ms())
                    .map_err(inza_sync::server::ServerError::Internal)
            })
            .await;
        if let Err(e) = r {
            tracing::warn!("maintenance failed: {e:?}");
        }
    }
}

/// One maintenance pass. Public for tests.
///
/// - Staged uploads older than 7 days: aborted (multipart) and deleted;
///   staged objects without an upload row: deleted.
/// - Blobs with no reference for 30 days: deleted (§10), one at a time
///   under a row lock, so a new reference cannot race with the delete.
/// - Snapshots replaced more than [`snapshot::KEEP_REPLACED_MS`] ago:
///   deleted with their media references.
/// - Event bodies older than the log retention: pruned (§11).
pub fn run_maintenance(
    s: &mut inza_sync::server::Server<PgStore>,
    obj: &mut S3Store,
    now: i64,
) -> inza_sync::Result<()> {
    let mut idx = s.store.media();
    let mut uploads = 0;
    for u in idx.uploads_before(now - STAGING_TTL_MS)? {
        // Stale multipart uploads hold parts that a plain delete leaves.
        if let Some(id) = &u.multipart_id
            && let Err(e) = obj.abort_multipart_blocking(&u.staging_key, id)
        {
            tracing::warn!("abort multipart: {e}");
        }
        obj.delete(&u.staging_key)?;
        idx.delete_upload(&u.account, &u.staging_key)?;
        uploads += 1;
    }
    // Staged objects without an upload row: a device PUT again after its
    // commit (the presigned URL stays valid for an hour). The objects are
    // listed before the rows are read, and a row exists before its URL, so
    // a listed object whose row is gone is never one that is still needed.
    let staged = obj.list("uploads/")?;
    let rows: std::collections::HashSet<String> = idx
        .uploads_before(i64::MAX)?
        .into_iter()
        .map(|u| u.staging_key)
        .collect();
    for key in staged.into_iter().filter(|k| !rows.contains(k)) {
        obj.delete(&key)?;
        uploads += 1;
    }
    let mut blobs = 0;
    for sha in idx.unreferenced_since(now - DELETE_DELAY_MS)? {
        if idx.collect_blob(&sha, now - DELETE_DELAY_MS, obj)? {
            blobs += 1;
        }
    }
    let snapshots = snapshot::prune(&mut s.store, obj, now - snapshot::KEEP_REPLACED_MS, now)?;
    if blobs + uploads + snapshots > 0 {
        tracing::info!(blobs, uploads, snapshots, "maintenance deleted");
    }
    let rt = tokio::runtime::Handle::current();
    let accounts = rt
        .block_on(
            s.store
                .accounts_with_events_before(now - s.cfg.log_retention_ms),
        )
        .map_err(|e| inza_sync::Error::Storage(e.to_string()))?;
    for a in accounts {
        s.prune_log(&a, now)
            .map_err(|e| inza_sync::Error::Storage(format!("{e:?}")))?;
    }
    Ok(())
}
