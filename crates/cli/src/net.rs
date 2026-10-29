//! Talking to the server: sign-in and sync.
//!
//! Sign-in (ABOUT.md, Auth): the server's protected resource metadata
//! (RFC 9728) names the issuer. With a device authorization endpoint in the
//! issuer's metadata, the CLI runs the device flow (RFC 8628) and keeps the
//! refresh token. The server's development issuer (local mode) has none; the
//! CLI asks it for a token directly. `--token` saves a given JWT.
//!
//! Sync: `inza_core::http::HttpTransport` over blocking reqwest, events
//! first (SYNC_DESIGN §8), then media (§10). Network failures, timeouts,
//! 429, and 5xx are retried with the §9.7 backoff until five fail in a row;
//! a refused token is refreshed once. One sync runs at a time per profile
//! (§8.5).

use std::io::Read;
use std::time::{Duration, Instant};

use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::sync::Error as SyncError;
use inza_core::sync::wire::Backoff;
use inza_core::{MediaDownload, MediaSyncOptions, MediaSyncReport, Store};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::profile::{Profile, Token};

/// The path of the server's development issuer (`DEV_ISSUER=1`).
const DEV_ISSUER_PATH: &str = "/dev-issuer";
/// Scopes asked for in the device flow; `offline_access` gives a refresh
/// token.
const SCOPES: &str = "openid profile offline_access";
/// A token this close to its expiry is refreshed first.
const EXPIRY_MARGIN_S: i64 = 60;
/// Sync attempts after a transient failure, so a command never hangs for
/// the full §9.7 cap.
const SYNC_RETRIES: u32 = 5;
/// A longer `Retry-After` ends the command instead of waiting.
const MAX_RETRY_AFTER_MS: u64 = 60_000;

/// A whole request to the server: a sync batch or snapshot range is at
/// most a few MiB, so a server that answers nothing for this long is
/// down or stuck.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// A whole media transfer (up to 100 MiB, SYNC_DESIGN §10).
const MEDIA_TIMEOUT: Duration = Duration::from_secs(600);

/// The largest answer to a server request.
const ANSWER_LIMIT: u64 = 64 << 20;
/// The largest media file, with room for a response's framing.
const MEDIA_LIMIT: u64 = 101 << 20;

fn http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(REQUEST_TIMEOUT)
        .user_agent(concat!("inza-cli/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("the TLS backend initializes")
}

/// A reqwest error with its causes ("connection refused"), without the
/// URL that reqwest repeats.
fn reason(e: &reqwest::Error) -> String {
    let mut parts = Vec::new();
    let mut cur: Option<&dyn std::error::Error> = std::error::Error::source(e);
    while let Some(c) = cur {
        parts.push(c.to_string());
        cur = c.source();
    }
    parts.dedup();
    match parts.last() {
        Some(root) => root.clone(),
        None => e.to_string(),
    }
}

fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Reads a JSON response; a non-2xx status is an error with the server's
/// message when it sent one.
fn json<T: DeserializeOwned>(
    what: &str,
    r: reqwest::Result<reqwest::blocking::Response>,
) -> Result<T> {
    let r = r.map_err(|e| Error::network(format!("{what}: {}", reason(&e))))?;
    let status = r.status();
    // Sign-in answers are small; a server that sends more is broken.
    let mut body = Vec::new();
    r.take(1 << 20)
        .read_to_end(&mut body)
        .map_err(|e| Error::network(format!("{what}: {e}")))?;
    if !status.is_success() {
        let detail = serde_json::from_slice::<OAuthError>(&body)
            .map(|e| e.to_string())
            .unwrap_or_else(|_| format!("HTTP {status}"));
        return Err(if status.as_u16() == 401 {
            Error::auth(format!("{what}: {detail}; run `inza login`"))
        } else {
            Error::network(format!("{what}: {detail}"))
        });
    }
    serde_json::from_slice(&body)
        .map_err(|e| Error::network(format!("{what}: unexpected answer: {e}")))
}

// ---- sign-in ----

#[derive(Deserialize)]
struct ResourceMetadata {
    #[serde(default)]
    resource: Option<String>,
    #[serde(default)]
    authorization_servers: Vec<String>,
}

#[derive(Deserialize)]
struct IssuerMetadata {
    token_endpoint: String,
    #[serde(default)]
    device_authorization_endpoint: Option<String>,
}

#[derive(Deserialize)]
struct DeviceAuthorization {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    expires_in: u64,
    #[serde(default)]
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

/// An OAuth error response (RFC 6749 §5.2), or the server's `{message}`.
#[derive(Deserialize)]
struct OAuthError {
    #[serde(default, alias = "message")]
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.error_description {
            Some(d) if !d.is_empty() => write!(f, "{} ({d})", self.error),
            _ => f.write_str(&self.error),
        }
    }
}

#[derive(Deserialize)]
struct Me {
    account: String,
}

/// How to sign in.
pub enum Login {
    /// Discover the issuer and sign in there. `client_id` is for the device
    /// flow; `account` for the development issuer.
    Discover {
        client_id: Option<String>,
        account: Option<String>,
    },
    /// Save this access token.
    Token(String),
}

#[derive(Serialize)]
pub struct SignedIn {
    pub server: String,
    pub account: String,
}

/// Signs in and saves the sign-in in the profile.
pub fn login(p: &mut Profile, how: Login) -> Result<SignedIn> {
    // Not while a sync on this profile uses the saved sign-in.
    let _lock = p.lock_sync()?;
    p.reload()?;
    let server = p.require_server()?;
    // The local store is a replica of one account on one server; sync
    // never crosses accounts (SYNC_DESIGN §3). The account is known only
    // after the sign-in; the server is known now.
    let saved_server = p
        .cfg
        .server
        .as_deref()
        .map(|s| crate::profile::normalize_server(s).unwrap_or_else(|_| s.to_string()));
    let other = |account: &str| match (&p.cfg.account, &saved_server) {
        (Some(old), Some(old_server)) if old != account || *old_server != server => {
            Err(Error::usage(format!(
                "this profile holds account {old} on {old_server}; sign in to {account} on {server} with another --profile"
            )))
        }
        _ => Ok(()),
    };
    if saved_server.as_deref().is_some_and(|s| s != server) {
        other("an account")?;
    }
    let c = http();
    let token = match how {
        Login::Token(t) => Token {
            access_token: t,
            refresh_token: None,
            expires_at: None,
            token_endpoint: None,
            client_id: None,
        },
        Login::Discover { client_id, account } => {
            discover_and_sign_in(&c, p, &server, client_id, account)?
        }
    };
    let me: Me = json(
        "checking the sign-in",
        c.get(format!("{server}/v1/api/me"))
            .bearer_auth(&token.access_token)
            .send(),
    )?;
    other(&me.account)?;
    p.sign_in(me.account.clone(), token)?;
    Ok(SignedIn {
        server,
        account: me.account,
    })
}

fn discover_and_sign_in(
    c: &reqwest::blocking::Client,
    p: &Profile,
    server: &str,
    client_id: Option<String>,
    account: Option<String>,
) -> Result<Token> {
    let prm: ResourceMetadata = json(
        "reading the server's sign-in metadata",
        c.get(format!("{server}/.well-known/oauth-protected-resource"))
            .send(),
    )?;
    let issuer = prm
        .authorization_servers
        .first()
        .ok_or_else(|| Error::network("the server names no authorization server"))?
        .trim_end_matches('/')
        .to_string();
    let meta = issuer_metadata(c, &issuer)?;
    if let Some(device_ep) = &meta.device_authorization_endpoint {
        if account.is_some() {
            return Err(Error::usage(
                "--account works only with a server's development issuer",
            ));
        }
        let client_id = client_id
            .or_else(|| p.cfg.token.as_ref().and_then(|t| t.client_id.clone()))
            .ok_or_else(|| {
                Error::usage(format!(
                    "the issuer {issuer} needs an OAuth client ID: pass --client-id or set INZA_CLIENT_ID"
                ))
            })?;
        let resource = prm.resource.as_deref().unwrap_or(server);
        device_flow(c, device_ep, &meta.token_endpoint, &client_id, resource)
    } else if issuer.ends_with(DEV_ISSUER_PATH) {
        let sub = account.unwrap_or_else(|| "local".into());
        eprintln!("Local mode: the server runs its development issuer. Signing in as `{sub}`.");
        let t: TokenResponse = json(
            "the development issuer",
            c.post(format!("{issuer}/token"))
                .json(&serde_json::json!({"sub": sub, "ttl_s": 30 * 24 * 3600}))
                .send(),
        )?;
        Ok(token_from(t, None, None, None))
    } else {
        Err(Error::usage(format!(
            "the issuer {issuer} offers no device authorization; sign in with a token: inza login --token JWT"
        )))
    }
}

/// OpenID discovery, else the RFC 8414 location (path after the
/// well-known segment).
fn issuer_metadata(c: &reqwest::blocking::Client, issuer: &str) -> Result<IssuerMetadata> {
    let oidc = format!("{issuer}/.well-known/openid-configuration");
    let first = json::<IssuerMetadata>("reading the issuer's metadata", c.get(&oidc).send());
    if first.is_ok() {
        return first;
    }
    let (origin, path) = match issuer
        .find("://")
        .and_then(|i| issuer[i + 3..].find('/').map(|j| i + 3 + j))
    {
        Some(k) => issuer.split_at(k),
        None => (issuer, ""),
    };
    json(
        "reading the issuer's metadata",
        c.get(format!(
            "{origin}/.well-known/oauth-authorization-server{path}"
        ))
        .send(),
    )
    .or(first)
}

fn device_flow(
    c: &reqwest::blocking::Client,
    device_ep: &str,
    token_ep: &str,
    client_id: &str,
    resource: &str,
) -> Result<Token> {
    let d: DeviceAuthorization = json(
        "device authorization",
        c.post(device_ep)
            .form(&[
                ("client_id", client_id),
                ("scope", SCOPES),
                ("resource", resource),
            ])
            .send(),
    )?;
    match &d.verification_uri_complete {
        Some(u) => eprintln!(
            "To sign in, open {u}\nand check that it shows the code {}.",
            d.user_code
        ),
        None => eprintln!(
            "To sign in, open {}\nand enter the code {}.",
            d.verification_uri, d.user_code
        ),
    }
    let deadline = Instant::now() + Duration::from_secs(d.expires_in);
    let mut interval = d.interval.unwrap_or(5).max(1);
    loop {
        std::thread::sleep(Duration::from_secs(interval));
        if Instant::now() > deadline {
            return Err(Error::auth(
                "the sign-in code expired: run `inza login` again",
            ));
        }
        let r = c
            .post(token_ep)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", d.device_code.as_str()),
                ("client_id", client_id),
            ])
            .send();
        // A transient failure does not end the sign-in: poll again later
        // (RFC 8628 §3.5), until the code expires.
        let (status, body) = match r.and_then(|r| Ok((r.status(), r.bytes()?))) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("sign-in: {}; trying again", reason(&e));
                interval = (interval * 2).min(60);
                continue;
            }
        };
        if status.is_server_error() {
            eprintln!("sign-in: the issuer answered HTTP {status}; trying again");
            interval = (interval * 2).min(60);
            continue;
        }
        let ok = status.is_success();
        if ok {
            let t: TokenResponse = serde_json::from_slice(&body)
                .map_err(|e| Error::network(format!("sign-in: unexpected answer: {e}")))?;
            return Ok(token_from(t, None, Some(token_ep), Some(client_id)));
        }
        let e: OAuthError = serde_json::from_slice(&body)
            .map_err(|_| Error::network(format!("sign-in: the issuer answered HTTP {status}")))?;
        match e.error.as_str() {
            "authorization_pending" => {}
            "slow_down" => interval += 5,
            "access_denied" => return Err(Error::auth("the sign-in was denied")),
            "expired_token" => {
                return Err(Error::auth(
                    "the sign-in code expired: run `inza login` again",
                ));
            }
            _ => return Err(Error::auth(format!("sign-in failed: {e}"))),
        }
    }
}

fn token_from(
    t: TokenResponse,
    previous_refresh: Option<String>,
    token_endpoint: Option<&str>,
    client_id: Option<&str>,
) -> Token {
    Token {
        access_token: t.access_token,
        refresh_token: t.refresh_token.or(previous_refresh),
        expires_at: t.expires_in.map(|s| now_s() + s),
        token_endpoint: token_endpoint.map(str::to_string),
        client_id: client_id.map(str::to_string),
    }
}

/// The access token, refreshed first when it is about to expire.
pub fn access_token(p: &mut Profile) -> Result<String> {
    let t = p
        .cfg
        .token
        .as_ref()
        .ok_or_else(|| Error::auth("not signed in: run `inza login`"))?;
    if t.expires_at.is_some_and(|e| e < now_s() + EXPIRY_MARGIN_S) {
        return refresh(p);
    }
    Ok(t.access_token.clone())
}

/// Redeems the refresh token and saves the new sign-in.
fn refresh(p: &mut Profile) -> Result<String> {
    let expired = || Error::auth("the sign-in expired: run `inza login`");
    let t = p.cfg.token.clone().ok_or_else(expired)?;
    let (Some(rt), Some(ep), Some(cid)) = (&t.refresh_token, &t.token_endpoint, &t.client_id)
    else {
        return Err(expired());
    };
    let r: TokenResponse = json(
        "refreshing the sign-in",
        http()
            .post(ep)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", rt.as_str()),
                ("client_id", cid.as_str()),
            ])
            .send(),
    )
    // A refused refresh token (401, or `invalid_grant`) means a new sign-in;
    // a network failure stays a network failure.
    .map_err(|e| {
        if e.kind == "auth" || e.message.contains("invalid_grant") {
            expired()
        } else {
            e
        }
    })?;
    let new = token_from(r, t.refresh_token.clone(), Some(ep), Some(cid));
    let access = new.access_token.clone();
    p.cfg.token = Some(new);
    p.save()?;
    Ok(access)
}

// ---- sync ----

/// The HTTP stack of the sync transport.
#[derive(Clone)]
struct Http {
    base: String,
    token: String,
    client: reqwest::blocking::Client,
}

impl HttpClient for Http {
    fn request(&mut self, req: HttpRequest) -> std::result::Result<HttpResponse, String> {
        // An absolute URL is a presigned object-store URL: it carries its
        // own signature, and the JWT must not leave for the object store.
        let absolute = req.is_absolute();
        let url = if absolute {
            req.path
        } else {
            format!("{}{}", self.base, req.path)
        };
        let mut b = match req.method {
            "GET" => self.client.get(url),
            "PUT" => self.client.put(url).body(req.body),
            "POST" => self.client.post(url).body(req.body),
            other => return Err(format!("unsupported method {other}")),
        };
        if absolute {
            b = b.timeout(MEDIA_TIMEOUT);
        } else {
            b = b.bearer_auth(&self.token);
        }
        if let Some(ct) = req.content_type {
            b = b.header(reqwest::header::CONTENT_TYPE, ct);
        }
        if let Some(r) = req.range {
            b = b.header(reqwest::header::RANGE, r);
        }
        let r = b.send().map_err(|e| reason(&e))?;
        let header = |name| {
            r.headers()
                .get(name)
                .and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok())
                .map(str::to_string)
        };
        let content_type = header(reqwest::header::CONTENT_TYPE).unwrap_or_default();
        let retry_after_ms = header(reqwest::header::RETRY_AFTER).and_then(|v| retry_after_ms(&v));
        let status = r.status().as_u16();
        // A server answer is a few MiB at most (SYNC_DESIGN §8.6), a media
        // file 100 MiB (§10); more is a broken or hostile server, which
        // must not fill the memory.
        let limit = if absolute { MEDIA_LIMIT } else { ANSWER_LIMIT };
        let mut body = Vec::new();
        std::io::Read::take(r, limit + 1)
            .read_to_end(&mut body)
            .map_err(|e| e.to_string())?;
        if body.len() as u64 > limit {
            return Err(format!("the answer is larger than {} MiB", limit >> 20));
        }
        Ok(HttpResponse {
            status,
            content_type,
            retry_after_ms,
            body,
        })
    }

    /// Media transfers run in parallel; the core passes at most
    /// `PARALLEL_TRANSFERS` (6) at a time (§10).
    fn request_many(
        &mut self,
        reqs: Vec<HttpRequest>,
    ) -> Vec<std::result::Result<HttpResponse, String>> {
        std::thread::scope(|sc| {
            let handles: Vec<_> = reqs
                .into_iter()
                .map(|r| {
                    let mut c = self.clone();
                    sc.spawn(move || c.request(r))
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err("the transfer thread panicked".into()))
                })
                .collect()
        })
    }
}

/// A `Retry-After` value (RFC 9110 §10.2.3): seconds, or an HTTP date.
/// A date in the past means no wait.
fn retry_after_ms(v: &str) -> Option<u64> {
    let v = v.trim();
    if let Ok(s) = v.parse::<u64>() {
        return Some(s.saturating_mul(1000));
    }
    let at = httpdate::parse_http_date(v).ok()?;
    let wait = at
        .duration_since(std::time::SystemTime::now())
        .unwrap_or_default();
    Some(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX))
}

/// What `inza sync` did.
#[derive(Serialize)]
pub struct SyncSummary {
    pub server: String,
    /// The local store is up to date with the server.
    pub up_to_date: bool,
    pub rounds: usize,
    pub snapshots: usize,
    pub repairs: usize,
    /// The server does not support some local changes yet (an older server
    /// version); they stay queued.
    pub waiting_for_server: bool,
    /// The server has changes this version of inza cannot read.
    pub needs_update: bool,
    pub media: MediaSyncReport,
    pub unsent_changes: usize,
    pub open_conflicts: usize,
    pub rejected: usize,
}

/// Syncs events, then media.
pub fn sync(p: &mut Profile, s: &mut Store, download: MediaDownload) -> Result<SyncSummary> {
    // One sync in flight per device (SYNC_DESIGN §8.5): a second `inza
    // sync` on this profile waits for the first, and for an `inza login`.
    // Then the server and sign-in are read again, before any check, since
    // they may have changed meanwhile (a refresh token works once).
    let _lock = p.lock_sync()?;
    p.reload()?;
    let server = p.require_server()?;
    // The saved token and the local replica belong to the saved server;
    // never send them to another one.
    if let Some(saved) = &p.cfg.server
        && crate::profile::normalize_server(saved).ok().as_ref() != Some(&server)
    {
        return Err(Error::usage(format!(
            "this profile is signed in to {saved}, not {server}: use another --profile, or `inza login --server {server}`"
        )));
    }
    let token = access_token(p)?;
    let mut t = HttpTransport::new(Http {
        base: server.clone(),
        token,
        client: http(),
    });
    let mut backoff = Backoff::new();
    let mut refreshed = false;
    // The retries count failures in a row: a round that went further than
    // any before (the outbox at its smallest, or the cursor at its
    // highest, in this run) starts the count again, so a long sync on a
    // bad network ends only when it stops moving. Best values, not the last
    // ones: a server reset moves the cursor back, and then forward again
    // is not progress.
    let progress = |s: &Store| -> Result<(usize, u64)> {
        let d = s.device();
        Ok((
            d.unacked().map_err(inza_core::Error::from)?,
            d.state().map_err(inza_core::Error::from)?.cursor,
        ))
    };
    let mut best = progress(s)?;
    let rep = loop {
        let err = match s.sync(&mut t) {
            Ok(rep) => break rep,
            Err(inza_core::Error::Sync(e)) => e,
            Err(e) => return Err(e.into()),
        };
        let now = progress(s)?;
        if now.0 < best.0 || now.1 > best.1 {
            backoff.reset();
        }
        best = (best.0.min(now.0), best.1.max(now.1));
        match err {
            SyncError::Http { status: 401, .. } if !refreshed => {
                refreshed = true;
                t.client.token = refresh(p)?;
            }
            SyncError::Http { status: 401, .. } => {
                return Err(Error::auth(
                    "the server refused the sign-in: run `inza login`",
                ));
            }
            SyncError::Http { status: 426, .. } => {
                return Err(Error::new(
                    "update_required",
                    "the server needs a newer version of inza; your changes stay queued until you update",
                ));
            }
            SyncError::Network(_)
            | SyncError::Http {
                status: 429 | 500..=599,
                ..
            } if backoff.attempts() < SYNC_RETRIES => {
                let retry_after = match err {
                    SyncError::Http { retry_after_ms, .. } => retry_after_ms,
                    _ => None,
                };
                if let Some(ra) = retry_after.filter(|ms| *ms > MAX_RETRY_AFTER_MS) {
                    return Err(Error::network(format!(
                        "{}; it asks to wait {} s: run `inza sync` later",
                        describe(&err, &server),
                        ra / 1000
                    )));
                }
                let ms = backoff.next_delay(jitter(), retry_after);
                eprintln!(
                    "{}; retrying in {:.1} s",
                    describe(&err, &server),
                    ms as f64 / 1000.0
                );
                std::thread::sleep(Duration::from_millis(ms));
            }
            // Another command wrote to the store while the sync read it
            // (SQLite does not wait then): the sync is safe to run again.
            SyncError::Sqlite(e)
                if backoff.attempts() < SYNC_RETRIES
                    && matches!(
                        e.sqlite_error_code(),
                        Some(
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                    ) =>
            {
                std::thread::sleep(Duration::from_millis(backoff.next_delay(jitter(), None)));
            }
            SyncError::Sqlite(e) => return Err(crate::error::storage(&e)),
            e => return Err(Error::network(describe(&e, &server))),
        }
    };
    let media = t.sync_media(s, &MediaSyncOptions { download })?;
    Ok(SyncSummary {
        server,
        up_to_date: rep.done,
        rounds: rep.rounds,
        snapshots: rep.snapshots,
        repairs: rep.repairs,
        waiting_for_server: rep.backoff,
        needs_update: rep.blocked,
        media,
        unsent_changes: s.device().unacked().map_err(inza_core::Error::from)?,
        open_conflicts: s.conflicts(true)?.len(),
        rejected: s
            .device()
            .rejections()
            .map_err(inza_core::Error::from)?
            .len(),
    })
}

fn describe(e: &SyncError, server: &str) -> String {
    match e {
        SyncError::Network(m) => format!("cannot reach {server}: {m}"),
        SyncError::Http { status: 429, .. } => format!("{server} asks to slow down (HTTP 429)"),
        SyncError::Http { status, .. } => format!("{server} answered HTTP {status}"),
        other => format!("sync with {server}: {other}"),
    }
}

/// A uniform random number for backoff jitter: each `RandomState` has new
/// keys (seeded from the OS), so the hash of nothing is a new number.
fn jitter() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(())
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn retry_after_seconds_never_overflow(n in any::<u64>(), pad in " {0,2}") {
            prop_assert_eq!(retry_after_ms(&format!("{pad}{n}{pad}")), Some(n.saturating_mul(1000)));
        }

        #[test]
        fn retry_after_takes_any_text(s in ".*") {
            let _ = retry_after_ms(&s);
        }
    }

    #[test]
    fn retry_after_dates() {
        assert_eq!(retry_after_ms("Wed, 21 Oct 2015 07:28:00 GMT"), Some(0));
        let later =
            httpdate::fmt_http_date(std::time::SystemTime::now() + Duration::from_secs(120));
        let ms = retry_after_ms(&later).unwrap();
        assert!((100_000..=120_000).contains(&ms), "{ms}");
        assert_eq!(retry_after_ms("-5"), None);
        assert_eq!(retry_after_ms("soon"), None);
    }
}
