//! A tiny local OIDC issuer for development and tests (`dev-issuer`
//! feature, enabled at run time with `DEV_ISSUER=1`). It signs ES256 access
//! tokens with one P-256 key and serves:
//!
//! - `GET  /dev-issuer/.well-known/openid-configuration`
//! - `GET  /dev-issuer/jwks`
//! - `POST /dev-issuer/token` with JSON `{"sub": "...", "ttl_s": 3600,
//!   "aud": "...", "scope": "..."}` (all but `sub` optional), answering
//!   `{"access_token": "...", "token_type": "Bearer", "expires_in": ...}`.
//!
//! The key is kept in the database (table `dev_issuer_key`, created only
//! when the dev issuer runs), so tokens stay valid across restarts and
//! devices do not have to sign in again.
//!
//! Anyone who can reach these endpoints can mint tokens for any account.
//! Never enable it on a public deployment.

use std::sync::Arc;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct DevIssuer {
    inner: Arc<Inner>,
}

struct Inner {
    issuer: String,
    audience: String,
    kid: String,
    key: EncodingKey,
    jwks: serde_json::Value,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    sub: &'a str,
    aud: &'a str,
    iat: u64,
    nbf: u64,
    exp: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'a str>,
}

#[derive(Deserialize)]
pub struct TokenRequest {
    pub sub: String,
    #[serde(default)]
    pub ttl_s: Option<i64>,
    #[serde(default)]
    pub aud: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

fn new_key() -> Vec<u8> {
    EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .expect("generate key")
        .as_ref()
        .to_vec()
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl DevIssuer {
    /// A new issuer with a fresh P-256 key. `issuer` is the `iss` value;
    /// `audience` the default `aud`.
    pub fn new(issuer: String, audience: String) -> DevIssuer {
        DevIssuer::with_key(issuer, audience, &new_key()).expect("fresh key")
    }

    /// An issuer that signs with `pkcs8` (a P-256 key, PKCS#8 DER).
    pub fn with_key(issuer: String, audience: String, pkcs8: &[u8]) -> Result<DevIssuer, String> {
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8)
            .map_err(|e| format!("dev issuer key: {e}"))?;
        // Uncompressed point: 0x04 || x || y.
        let pt = pair.public_key().as_ref();
        let (x, y) = (&pt[1..33], &pt[33..65]);
        let kid = format!("dev-{}", URL_SAFE_NO_PAD.encode(&x[..9]));
        let jwks = serde_json::json!({ "keys": [{
            "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": kid,
            "x": URL_SAFE_NO_PAD.encode(x), "y": URL_SAFE_NO_PAD.encode(y),
        }]});
        Ok(DevIssuer {
            inner: Arc::new(Inner {
                issuer,
                audience,
                kid,
                key: EncodingKey::from_ec_der(pkcs8),
                jwks,
            }),
        })
    }

    /// The issuer with the key stored in the database; the first start
    /// makes the key and stores it.
    pub async fn load(
        pool: &sqlx_postgres::PgPool,
        issuer: String,
        audience: String,
    ) -> Result<DevIssuer, String> {
        use sqlx_core::query::query;
        use sqlx_core::query_scalar::query_scalar;
        let e = |e: sqlx_core::Error| format!("dev issuer key: {e}");
        // Two instances starting at once on a new database: while one
        // creates the table, the other's CREATE waits, and fails with a
        // unique violation in the catalog when the first commits. The
        // table exists then, so a second try succeeds.
        for attempt in 0.. {
            let r = query::<sqlx_postgres::Postgres>(
                "CREATE TABLE IF NOT EXISTS dev_issuer_key (id int PRIMARY KEY CHECK (id = 1), pkcs8 bytea NOT NULL)",
            )
            .execute(pool)
            .await;
            match r {
                Ok(_) => break,
                Err(x)
                    if attempt == 0
                        && x.as_database_error()
                            .and_then(|d| d.code())
                            .is_some_and(|c| c == "23505" || c == "42P07") => {}
                Err(x) => return Err(e(x)),
            }
        }
        // Two instances starting at once: one insert wins, both read it.
        query::<sqlx_postgres::Postgres>(
            "INSERT INTO dev_issuer_key (id, pkcs8) VALUES (1, $1) ON CONFLICT DO NOTHING",
        )
        .bind(new_key())
        .execute(pool)
        .await
        .map_err(e)?;
        let key: Vec<u8> = query_scalar::<sqlx_postgres::Postgres, Vec<u8>>(
            "SELECT pkcs8 FROM dev_issuer_key WHERE id = 1",
        )
        .fetch_one(pool)
        .await
        .map_err(e)?;
        DevIssuer::with_key(issuer, audience, &key)
    }

    pub fn issuer(&self) -> &str {
        &self.inner.issuer
    }

    /// Mints an access token. A negative `ttl_s` gives an expired token.
    pub fn mint(&self, sub: &str, ttl_s: i64, aud: Option<&str>, scope: Option<&str>) -> String {
        let now = now_s();
        let exp = (now as i64 + ttl_s).max(0) as u64;
        let mut h = Header::new(Algorithm::ES256);
        h.kid = Some(self.inner.kid.clone());
        let c = Claims {
            iss: &self.inner.issuer,
            sub,
            aud: aud.unwrap_or(&self.inner.audience),
            iat: now,
            nbf: now.saturating_sub(5),
            exp,
            scope,
        };
        jsonwebtoken::encode(&h, &c, &self.inner.key).expect("sign token")
    }

    /// The routes, to be nested at [`crate::auth::DEV_ISSUER_PATH`].
    pub fn router(&self) -> Router {
        Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/token", post(token))
            .with_state(self.clone())
    }
}

async fn discovery(State(d): State<DevIssuer>) -> Json<serde_json::Value> {
    let iss = d.issuer();
    Json(serde_json::json!({
        "issuer": iss,
        "jwks_uri": format!("{iss}/jwks"),
        "token_endpoint": format!("{iss}/token"),
        "id_token_signing_alg_values_supported": ["ES256"],
        "response_types_supported": ["token"],
        "subject_types_supported": ["public"],
        "code_challenge_methods_supported": ["S256"],
    }))
}

async fn jwks(State(d): State<DevIssuer>) -> Json<serde_json::Value> {
    Json(d.inner.jwks.clone())
}

async fn token(State(d): State<DevIssuer>, Json(r): Json<TokenRequest>) -> Json<serde_json::Value> {
    let ttl = r.ttl_s.unwrap_or(3600);
    let t = d.mint(&r.sub, ttl, r.aud.as_deref(), r.scope.as_deref());
    Json(serde_json::json!({ "access_token": t, "token_type": "Bearer", "expires_in": ttl }))
}
