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
//! - [`web`]: the web app's static files. [`serve`]: the accept loop.
//!   [`maintenance`]: the hourly media GC and log pruning.

pub mod api;
pub mod app;
pub mod auth;
pub mod config;
pub mod db;
#[cfg(feature = "dev-issuer")]
pub mod dev_issuer;
pub mod domain;
pub mod live;
pub mod maintenance;
pub mod mcp;
pub mod media;
pub mod ops;
pub mod push;
pub mod s3;
pub mod serve;
pub mod snapshot;
pub mod tools;
pub mod web;
pub mod workos;

use std::sync::Arc;

use axum::Router;
use inza_sync::server::{Server, ServerConfig, ServerError, ServerStore};

pub use crate::maintenance::run_maintenance;
pub use crate::serve::serve;

use crate::app::{AppState, StateParts};
use crate::auth::{AuthContext, Verifier};
use crate::config::Config;
use crate::db::PgStore;
use crate::push::PushSender;
use crate::s3::S3Store;

/// The current time, Unix milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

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
                auth::DEV_ISSUER_PATH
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
        large_body_budget: cfg.large_body_budget,
    });
    st.blocking(|mut s| epoch_jump(&mut s).map_err(ServerError::Internal))
        .await
        .map_err(|e| format!("epoch check: {e:?}"))?;
    tokio::spawn(live::listen(pool, st.hub().clone()));
    tokio::spawn(maintenance::run_forever(st.clone()));
    let router = app::router(st.clone(), cfg.web_dir.as_deref());
    #[cfg(feature = "dev-issuer")]
    let router = match dev {
        Some(d) => router.nest(auth::DEV_ISSUER_PATH, d.router()),
        None => router,
    };
    Ok((router, st))
}

/// §9.2: at the first start on a new epoch, moves `head_seq` of every
/// account written on an older epoch up by 2^40. (The sync logic also
/// does it at an account's first write; doing it at startup makes it
/// independent of traffic.)
fn epoch_jump(s: &mut Server<PgStore>) -> inza_sync::Result<()> {
    let epoch = s.store.current_epoch()?;
    let accounts = tokio::runtime::Handle::current()
        .block_on(s.store.accounts_on_other_epoch(&epoch))
        .map_err(db::pg)?;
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
