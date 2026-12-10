//! Auth guard (ABOUT.md, Auth): verifies JWTs from the configured OIDC
//! issuer through its JWKS, and serves the MCP protected resource metadata
//! (RFC 9728, MCP authorization spec 2026-07-28).
//!
//! The account ID is the token's `sub`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{FromRef, FromRequestParts, State};
use axum::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use inza_sync::types::AccountId;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::config::AuthConfig;

/// Path prefix of the dev issuer.
pub const DEV_ISSUER_PATH: &str = "/dev-issuer";
/// Path of the MCP endpoint (its handler is added by the MCP entry point).
pub const MCP_PATH: &str = "/mcp";
/// The protected resource metadata (root form).
pub const PRM_PATH: &str = "/.well-known/oauth-protected-resource";

const JWKS_TTL: Duration = Duration::from_secs(600);
/// A token with an unknown `kid` refetches the JWKS at most this often.
const JWKS_MIN_REFRESH: Duration = Duration::from_secs(30);
const LEEWAY_S: u64 = 30;

/// A verified token.
#[derive(Clone, Debug)]
pub struct Claims {
    pub account: AccountId,
    /// Expiry, unix seconds.
    pub exp: u64,
    pub scopes: Vec<String>,
}

#[derive(Deserialize)]
struct RawClaims {
    sub: String,
    exp: u64,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug)]
pub enum AuthError {
    /// No token, or a token that does not verify: HTTP 401.
    Invalid(String),
    /// The JWKS could not be fetched: HTTP 503.
    Unavailable(String),
}

struct Keys {
    set: Arc<JwkSet>,
    fetched: Instant,
}

/// Verifies access tokens. Cheap to clone.
#[derive(Clone)]
pub struct Verifier {
    inner: Arc<VerifierInner>,
}

struct VerifierInner {
    cfg: AuthConfig,
    http: reqwest::Client,
    /// Fixed JWKS URL, or discovered on first use.
    jwks_url: RwLock<Option<String>>,
    keys: RwLock<Option<Keys>>,
    /// Serializes fetches.
    fetch: tokio::sync::Mutex<()>,
}

#[derive(Deserialize)]
struct Discovery {
    jwks_uri: String,
}

impl Verifier {
    pub fn new(cfg: AuthConfig) -> Verifier {
        let fixed = cfg
            .jwks_url
            .clone()
            .or_else(|| crate::workos::jwks_url(&cfg));
        Verifier {
            inner: Arc::new(VerifierInner {
                cfg,
                http: reqwest::Client::builder()
                    .timeout(Duration::from_secs(10))
                    .build()
                    .expect("http client"),
                jwks_url: RwLock::new(fixed),
                keys: RwLock::new(None),
                fetch: tokio::sync::Mutex::new(()),
            }),
        }
    }

    pub fn config(&self) -> &AuthConfig {
        &self.inner.cfg
    }

    async fn jwks_url(&self) -> Result<String, AuthError> {
        if let Some(u) = self.inner.jwks_url.read().await.clone() {
            return Ok(u);
        }
        // OpenID Connect discovery, then OAuth 2.0 authorization server
        // metadata (RFC 8414).
        let iss = &self.inner.cfg.issuer;
        let mut last = String::new();
        for path in [
            "/.well-known/openid-configuration",
            "/.well-known/oauth-authorization-server",
        ] {
            match self
                .inner
                .http
                .get(format!("{iss}{path}"))
                .send()
                .await
                .and_then(|r| r.error_for_status())
            {
                Ok(r) => match r.json::<Discovery>().await {
                    Ok(d) => {
                        *self.inner.jwks_url.write().await = Some(d.jwks_uri.clone());
                        return Ok(d.jwks_uri);
                    }
                    Err(e) => last = e.to_string(),
                },
                Err(e) => last = e.to_string(),
            }
        }
        Err(AuthError::Unavailable(format!(
            "issuer discovery failed: {last}"
        )))
    }

    /// The cached key set; refetched when stale, or when `force` and the
    /// last fetch is older than [`JWKS_MIN_REFRESH`].
    async fn keys(&self, force: bool) -> Result<Arc<JwkSet>, AuthError> {
        let fresh = |k: &Keys| {
            let age = k.fetched.elapsed();
            if force {
                age < JWKS_MIN_REFRESH
            } else {
                age < JWKS_TTL
            }
        };
        if let Some(k) = self.inner.keys.read().await.as_ref()
            && fresh(k)
        {
            return Ok(k.set.clone());
        }
        let _g = self.inner.fetch.lock().await;
        if let Some(k) = self.inner.keys.read().await.as_ref()
            && fresh(k)
        {
            return Ok(k.set.clone());
        }
        let url = self.jwks_url().await?;
        let fetched = async {
            self.inner
                .http
                .get(&url)
                .send()
                .await?
                .error_for_status()?
                .json::<JwkSet>()
                .await
        }
        .await;
        match fetched {
            Ok(set) => {
                let set = Arc::new(set);
                *self.inner.keys.write().await = Some(Keys {
                    set: set.clone(),
                    fetched: Instant::now(),
                });
                Ok(set)
            }
            // Keep using stale keys if the issuer is down.
            Err(e) => match self.inner.keys.read().await.as_ref() {
                Some(k) => {
                    tracing::warn!("JWKS refresh failed, using cached keys: {e}");
                    Ok(k.set.clone())
                }
                None => Err(AuthError::Unavailable(format!("JWKS fetch failed: {e}"))),
            },
        }
    }

    /// Verifies a bearer token: signature (JWKS), `iss`, `aud`, `exp`,
    /// `nbf`.
    pub async fn verify(&self, token: &str) -> Result<Claims, AuthError> {
        let header = jsonwebtoken::decode_header(token)
            .map_err(|e| AuthError::Invalid(format!("malformed token: {e}")))?;
        let alg = header.alg;
        if !matches!(
            alg,
            Algorithm::RS256
                | Algorithm::RS384
                | Algorithm::RS512
                | Algorithm::PS256
                | Algorithm::PS384
                | Algorithm::PS512
                | Algorithm::ES256
                | Algorithm::ES384
                | Algorithm::EdDSA
        ) {
            return Err(AuthError::Invalid(format!(
                "algorithm {alg:?} not accepted"
            )));
        }
        let mut set = self.keys(false).await?;
        let find = |set: &JwkSet| match &header.kid {
            Some(kid) => set.find(kid).cloned(),
            None if set.keys.len() == 1 => set.keys.first().cloned(),
            None => None,
        };
        let jwk = match find(&set) {
            Some(k) => k,
            None => {
                // Key rotation: refetch once.
                set = self.keys(true).await?;
                find(&set).ok_or_else(|| AuthError::Invalid("unknown signing key".into()))?
            }
        };
        let key =
            DecodingKey::from_jwk(&jwk).map_err(|e| AuthError::Invalid(format!("bad key: {e}")))?;
        let mut v = Validation::new(alg);
        v.leeway = LEEWAY_S;
        v.validate_nbf = true;
        v.set_issuer(&[&self.inner.cfg.issuer]);
        v.set_audience(&self.inner.cfg.audiences);
        v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let data = jsonwebtoken::decode::<RawClaims>(token, &key, &v)
            .map_err(|e| AuthError::Invalid(e.to_string()))?;
        let c = data.claims;
        if c.sub.is_empty() {
            return Err(AuthError::Invalid("empty sub".into()));
        }
        Ok(Claims {
            account: AccountId(c.sub),
            exp: c.exp,
            scopes: c
                .scope
                .map(|s| {
                    s.split(' ')
                        .filter(|x| !x.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// What the routes need to authenticate a request.
#[derive(Clone)]
pub struct AuthContext {
    pub verifier: Verifier,
    pub public_url: String,
}

/// Where the bearer token may be.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TokenFrom {
    /// The `Authorization` header only.
    Header,
    /// The header, or the `access_token` query parameter: only for the
    /// WebSocket, because browsers cannot set headers on one. A query
    /// parameter ends up in access logs, so no other route accepts it.
    HeaderOrQuery,
}

impl AuthContext {
    /// The protected resource metadata URL of the server root.
    pub fn metadata_url(&self) -> String {
        format!("{}{PRM_PATH}", self.public_url)
    }

    /// HTTP 401 with `WWW-Authenticate` (RFC 6750 §3, RFC 9728 §5.1)
    /// naming `metadata_url` and the scopes to request (MCP authorization,
    /// Scope Selection Strategy), or 503 when the keys are unavailable.
    pub fn reject(&self, metadata_url: &str, err: Option<&AuthError>) -> Response {
        let mut v = format!("Bearer resource_metadata=\"{metadata_url}\"");
        let scopes = &self.verifier.config().scopes_supported;
        if !scopes.is_empty() {
            v.push_str(&format!(", scope=\"{}\"", scopes.join(" ")));
        }
        match err {
            None => {}
            Some(AuthError::Invalid(reason)) => {
                let desc = reason.replace(['"', '\\'], "'");
                v.push_str(&format!(
                    ", error=\"invalid_token\", error_description=\"{desc}\""
                ));
            }
            Some(AuthError::Unavailable(reason)) => {
                tracing::error!("auth unavailable: {reason}");
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "token verification unavailable",
                )
                    .into_response();
            }
        }
        let mut r = (StatusCode::UNAUTHORIZED, "invalid or missing access token").into_response();
        if let Ok(h) = HeaderValue::from_str(&v) {
            r.headers_mut().insert(WWW_AUTHENTICATE, h);
        }
        r
    }

    /// The bearer token of a request.
    pub fn token(parts: &Parts, from: TokenFrom) -> Option<String> {
        if let Some(h) = parts.headers.get(AUTHORIZATION) {
            let (scheme, t) = h.to_str().ok()?.split_once(' ')?;
            return (scheme.eq_ignore_ascii_case("bearer") && !t.trim().is_empty())
                .then(|| t.trim().to_string());
        }
        if from == TokenFrom::Header {
            return None;
        }
        parts
            .uri
            .query()?
            .split('&')
            .find_map(|kv| kv.strip_prefix("access_token="))
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    }

    /// Verifies the request's token. The rejection names `metadata_url`.
    #[allow(clippy::result_large_err)]
    pub async fn authenticate(
        &self,
        parts: &Parts,
        from: TokenFrom,
        metadata_url: &str,
    ) -> Result<Claims, Response> {
        let Some(token) = Self::token(parts, from) else {
            return Err(self.reject(metadata_url, None));
        };
        self.verifier
            .verify(&token)
            .await
            .map_err(|e| self.reject(metadata_url, Some(&e)))
    }
}

/// Extractor: the authenticated account, from the `Authorization` header.
pub struct Authed(pub Claims);

impl<S> FromRequestParts<S> for Authed
where
    AuthContext: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let ctx = AuthContext::from_ref(state);
        ctx.authenticate(parts, TokenFrom::Header, &ctx.metadata_url())
            .await
            .map(Authed)
    }
}

/// Extractor for the WebSocket: like [`Authed`], and also accepts the
/// `access_token` query parameter.
pub struct AuthedSocket(pub Claims);

impl<S> FromRequestParts<S> for AuthedSocket
where
    AuthContext: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let ctx = AuthContext::from_ref(state);
        ctx.authenticate(parts, TokenFrom::HeaderOrQuery, &ctx.metadata_url())
            .await
            .map(AuthedSocket)
    }
}

/// The protected resource metadata (RFC 9728) for a resource URL.
fn metadata(ctx: &AuthContext, resource: String) -> serde_json::Value {
    let cfg = ctx.verifier.config();
    let mut m = serde_json::json!({
        "resource": resource,
        "authorization_servers": [cfg.issuer],
        "bearer_methods_supported": ["header"],
        "resource_name": "Inza",
    });
    if !cfg.scopes_supported.is_empty() {
        m["scopes_supported"] = serde_json::json!(cfg.scopes_supported);
    }
    m
}

/// `GET /.well-known/oauth-protected-resource`: the server root.
pub async fn resource_metadata(State(ctx): State<AuthContext>) -> Json<serde_json::Value> {
    let r = ctx.public_url.clone();
    Json(metadata(&ctx, r))
}

/// `GET /.well-known/oauth-protected-resource/mcp`: the MCP endpoint (the
/// path-suffixed form that MCP clients try first).
pub async fn mcp_resource_metadata(State(ctx): State<AuthContext>) -> Json<serde_json::Value> {
    let r = format!("{}{MCP_PATH}", ctx.public_url);
    Json(metadata(&ctx, r))
}
