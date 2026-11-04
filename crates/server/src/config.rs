//! Configuration from environment variables. See [`Config::from_env`].

use std::path::PathBuf;
use std::time::Duration;

/// Limits on slow and silent clients. Fixed in production
/// ([`Timeouts::default`]); tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// A connection that sends nothing, or is idle between requests, for
    /// this time closes; a client must send a request's headers within it.
    pub header_read: Duration,
    /// A request body must send data at least this often...
    pub body_idle: Duration,
    /// ...and arrive whole within this time (an API package of 64 MiB on a
    /// slow link included).
    pub body_deadline: Duration,
    /// The server pings each live socket this often. A socket that sends
    /// nothing, not even a pong, for three intervals is closed (a
    /// half-open connection: the device went away without a close).
    pub ws_ping: Duration,
    /// A live message that the client does not take within this time
    /// closes the socket (the client stopped reading).
    pub ws_send: Duration,
    /// How long one Postgres statement may take.
    pub db_query: Duration,
    /// How long one S3 request may take (a commit reads up to 100 MiB).
    pub s3_request: Duration,
    /// An idempotency claim that its write did not renew for this long
    /// belongs to a dead instance and is taken over ([`crate::ops::CoreOps::once`]).
    pub idempotency_claim: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            header_read: Duration::from_secs(30),
            body_idle: Duration::from_secs(30),
            body_deadline: Duration::from_secs(600),
            ws_ping: Duration::from_secs(30),
            ws_send: Duration::from_secs(30),
            db_query: crate::db::DEFAULT_QUERY_TIMEOUT,
            s3_request: Duration::from_secs(300),
            idempotency_claim: Duration::from_millis(crate::ops::CLAIM_STALE_MS as u64),
        }
    }
}

/// S3-compatible object storage (Railway Bucket, MinIO, AWS S3, ...).
#[derive(Clone, Debug)]
pub struct S3Config {
    /// Endpoint for the server's own calls. `None`: AWS S3 for `region`.
    pub endpoint: Option<String>,
    /// Endpoint that presigned URLs for devices name. Defaults to `endpoint`.
    pub public_endpoint: Option<String>,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub region: String,
    pub force_path_style: bool,
    /// Create the bucket at startup if it does not exist (local MinIO).
    pub create_bucket: bool,
}

/// Token verification (ABOUT.md, Auth).
#[derive(Clone, Debug)]
pub struct AuthConfig {
    /// The OIDC issuer (`iss`). For WorkOS AuthKit: the AuthKit domain,
    /// for example `https://example.authkit.app`.
    pub issuer: String,
    /// Accepted `aud` values. At least one is required.
    pub audiences: Vec<String>,
    /// JWKS URL override. Default: `jwks_uri` from the issuer's discovery
    /// document (see [`crate::workos`] for WorkOS session tokens).
    pub jwks_url: Option<String>,
    /// WorkOS client ID; only used to build the JWKS URL of WorkOS session
    /// tokens (issuer `https://api.workos.com`).
    pub workos_client_id: Option<String>,
    /// Scopes listed in the protected resource metadata.
    pub scopes_supported: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: String,
    pub port: u16,
    /// The external base URL of this server, without trailing slash.
    pub public_url: String,
    pub database_url: String,
    pub database_max_connections: u32,
    pub s3: S3Config,
    pub auth: AuthConfig,
    /// The web app's static files. `None`: no web app.
    pub web_dir: Option<PathBuf>,
    /// Run the local OIDC issuer (needs the `dev-issuer` feature).
    pub dev_issuer: bool,
    /// Requests per second and burst per account (§9.7).
    pub rate_per_second: f64,
    pub rate_burst: f64,
    pub timeouts: Timeouts,
    /// Memory budget of the API and MCP requests with a large body, in
    /// bytes of body ([`crate::api::large_bodies`]).
    pub large_body_budget: usize,
}

fn var(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.trim().is_empty()))
}

fn req(names: &[&str]) -> Result<String, String> {
    var(names).ok_or_else(|| format!("missing environment variable {}", names.join(" or ")))
}

fn flag(names: &[&str], default: bool) -> bool {
    var(names).map_or(default, |v| {
        matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
    })
}

/// A number from the environment, or `default` when unset. A value that
/// is not a number is an error, not the default.
fn number<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    var(&[name]).map_or(Ok(default), |v| {
        v.trim()
            .parse()
            .map_err(|_| format!("{name} must be a number, not `{v}`"))
    })
}

fn list(v: Option<String>) -> Vec<String> {
    v.map(|v| {
        v.split([',', ' '])
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

fn https_url(v: String) -> String {
    let v = v.trim_end_matches('/').to_string();
    if v.starts_with("http://") || v.starts_with("https://") {
        v
    } else {
        format!("https://{v}")
    }
}

impl Config {
    /// Reads the configuration.
    ///
    /// | Variable | Meaning |
    /// |---|---|
    /// | `PORT` | Listen port (default 8080). `BIND`: listen address (default `0.0.0.0`). |
    /// | `PUBLIC_URL` | External base URL (default `http://localhost:$PORT`; on Railway `https://$RAILWAY_PUBLIC_DOMAIN`). |
    /// | `DATABASE_URL` | Postgres URL (required). `DATABASE_MAX_CONNECTIONS`: connections for requests (default 20; one more for the live channel). |
    /// | `S3_ENDPOINT` | S3 endpoint for server calls (Railway: `ENDPOINT`; unset: AWS). |
    /// | `S3_PUBLIC_ENDPOINT` | Endpoint in presigned URLs (default `S3_ENDPOINT`). |
    /// | `S3_BUCKET` | Bucket (Railway: `BUCKET`). |
    /// | `S3_ACCESS_KEY_ID`, `S3_SECRET_ACCESS_KEY` | Keys (Railway: `ACCESS_KEY_ID`, `SECRET_ACCESS_KEY`). |
    /// | `S3_REGION` | Region (Railway: `REGION`; default `us-east-1`). |
    /// | `S3_FORCE_PATH_STYLE` | Path-style URLs (default true when an endpoint is set). |
    /// | `S3_CREATE_BUCKET` | Create the bucket at startup (default false). |
    /// | `ISSUER_URL` | OIDC issuer (WorkOS AuthKit domain). Required unless `DEV_ISSUER=1`. |
    /// | `AUDIENCE` | Accepted `aud` values, comma separated. Required unless `DEV_ISSUER=1`. |
    /// | `JWKS_URL` | JWKS override. `WORKOS_CLIENT_ID`: for WorkOS session tokens. |
    /// | `SCOPES_SUPPORTED` | Scopes in the protected resource metadata. |
    /// | `WEB_DIR` | Web app directory (SPA; falls back to `index.html`). |
    /// | `DEV_ISSUER` | `1`: run the local dev OIDC issuer (binary built with `dev-issuer`). |
    /// | `RATE_PER_SECOND`, `RATE_BURST` | Per-account request rate (default 20/s, burst 100). |
    pub fn from_env() -> Result<Config, String> {
        let port: u16 = number("PORT", 8080)?;
        let public_url = var(&["PUBLIC_URL"])
            .map(https_url)
            .or_else(|| var(&["RAILWAY_PUBLIC_DOMAIN"]).map(https_url))
            .unwrap_or_else(|| format!("http://localhost:{port}"));
        let dev_issuer = flag(&["DEV_ISSUER"], false);
        if dev_issuer && !cfg!(feature = "dev-issuer") {
            return Err("DEV_ISSUER=1 needs a binary built with the `dev-issuer` feature".into());
        }
        let endpoint = var(&[
            "S3_ENDPOINT",
            "ENDPOINT",
            "AWS_ENDPOINT_URL_S3",
            "AWS_ENDPOINT_URL",
        ]);
        let s3 = S3Config {
            force_path_style: flag(&["S3_FORCE_PATH_STYLE"], endpoint.is_some()),
            public_endpoint: var(&["S3_PUBLIC_ENDPOINT"]),
            endpoint,
            bucket: req(&["S3_BUCKET", "BUCKET"])?,
            access_key_id: req(&["S3_ACCESS_KEY_ID", "ACCESS_KEY_ID", "AWS_ACCESS_KEY_ID"])?,
            secret_access_key: req(&[
                "S3_SECRET_ACCESS_KEY",
                "SECRET_ACCESS_KEY",
                "AWS_SECRET_ACCESS_KEY",
            ])?,
            region: var(&["S3_REGION", "REGION", "AWS_REGION"])
                .unwrap_or_else(|| "us-east-1".into()),
            create_bucket: flag(&["S3_CREATE_BUCKET"], false),
        };
        let issuer = match var(&["ISSUER_URL"]) {
            Some(i) => i.trim_end_matches('/').to_string(),
            None if dev_issuer => format!("{public_url}{}", crate::auth::DEV_ISSUER_PATH),
            None => return Err("missing environment variable ISSUER_URL".into()),
        };
        let mut audiences = list(var(&["AUDIENCE"]));
        if audiences.is_empty() {
            if !dev_issuer {
                return Err("missing environment variable AUDIENCE".into());
            }
            audiences.push(public_url.clone());
            // Resource-bound tokens for the MCP endpoint.
            audiences.push(format!("{public_url}{}", crate::auth::MCP_PATH));
        }
        let auth = AuthConfig {
            issuer,
            audiences,
            jwks_url: var(&["JWKS_URL"]),
            workos_client_id: var(&["WORKOS_CLIENT_ID"]),
            scopes_supported: list(var(&["SCOPES_SUPPORTED"])),
        };
        let web_dir = var(&["WEB_DIR"]).map(PathBuf::from);
        Ok(Config {
            bind: var(&["BIND"]).unwrap_or_else(|| "0.0.0.0".into()),
            port,
            public_url,
            database_url: req(&["DATABASE_URL"])?,
            database_max_connections: number("DATABASE_MAX_CONNECTIONS", 20)?,
            s3,
            auth,
            web_dir,
            dev_issuer,
            rate_per_second: number("RATE_PER_SECOND", 20.0)?,
            rate_burst: number("RATE_BURST", 100.0)?,
            timeouts: Timeouts::default(),
            large_body_budget: crate::api::LARGE_BODY_BUDGET,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::number;

    /// Before, a value that was not a number silently became the default
    /// (`RATE_PER_SECOND=fast` was 20 per second).
    #[test]
    fn a_number_that_does_not_parse_is_an_error() {
        // SAFETY: no other test of this binary reads this variable.
        unsafe { std::env::set_var("INZA_TEST_NUMBER", "fast") };
        let e = number("INZA_TEST_NUMBER", 20.0).unwrap_err();
        assert!(e.contains("INZA_TEST_NUMBER") && e.contains("fast"), "{e}");
        unsafe { std::env::set_var("INZA_TEST_NUMBER", " 7 ") };
        assert_eq!(number("INZA_TEST_NUMBER", 20u32), Ok(7));
        assert_eq!(number("INZA_TEST_NUMBER_UNSET", 20u32), Ok(20));
    }
}
