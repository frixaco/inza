//! Talking to the server, the same way the CLI does (crates/cli/src/net.rs):
//! sign-in, and sync with `inza_core::http::HttpTransport` over blocking
//! reqwest (events, then the core's media sync, SYNC_DESIGN §10).
//!
//! Sign-in (ABOUT.md Auth): the server's protected resource metadata names
//! the issuer. Then, in order:
//! - the server's dev issuer (local mode): a token for the typed name;
//! - an issuer with an authorization endpoint and a client ID: OAuth with
//!   PKCE in the browser and a loopback redirect (desktop PKCE);
//! - an issuer with device authorization (RFC 8628): the code is shown in
//!   the app while it polls.
//!
//! Every function blocks; the app calls them on its sync thread.

use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::sync::types::sha256;
use inza_core::{MediaDownload, MediaSyncOptions, Store};
use serde_json::{Value, json};

use crate::account::{Account, Config};
use crate::format::now_ms;
use crate::lock;
use crate::sync::{SyncError, SyncErrorKind};

pub type Res<T> = Result<T, String>;

/// What sign-in asks the app to show.
#[derive(Clone, Debug)]
pub enum Prompt {
    /// Open this URL in the browser (PKCE).
    OpenUrl(String),
    /// Device authorization: open `uri` and enter `code`.
    DeviceCode { uri: String, code: String },
}

/// How long a request waits for the server: for its whole answer, or, for
/// a media transfer, for each piece of it ([`Client`]).
const TIMEOUT: Duration = Duration::from_secs(60);

/// A media upload may take this long per byte on top of [`TIMEOUT`]: at
/// least 32 KiB/s, so a 16 MiB file gets about 9 minutes.
const UPLOAD_PER_BYTE: Duration = Duration::from_micros(30);

pub fn http() -> reqwest::blocking::Client {
    http_with(TIMEOUT)
}

fn http_with(timeout: Duration) -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(timeout)
        .user_agent(concat!("inza-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
}

/// The most Inza reads of one answer, so a hostile or broken server cannot
/// fill the memory with an endless body: a sync or API answer (SYNC §8.6:
/// the server also stops at 16 MiB), a media file (SYNC §10), and the
/// issuer's metadata and tokens.
const MAX_SYNC_ANSWER: u64 = inza_core::sync::wire::MAX_DECOMPRESSED_BYTES as u64;
const MAX_MEDIA_ANSWER: u64 = inza_core::sync::media::MAX_BLOB_BYTES;
const MAX_ISSUER_ANSWER: u64 = 1 << 20;

/// The end of the message for an answer over its limit.
const STOPPED: &str = "Inza stopped reading it.";

/// Reads an answer's body, at most `limit` bytes: a longer body (declared
/// or sent) is an error that names `what` sent it.
fn read_body(
    mut r: impl Read,
    declared: Option<u64>,
    limit: u64,
    what: &str,
) -> io::Result<Vec<u8>> {
    let too_large = || {
        io::Error::other(format!(
            "{what} sent an answer larger than {} MiB. {STOPPED}",
            limit >> 20
        ))
    };
    if declared.is_some_and(|n| n > limit) {
        return Err(too_large());
    }
    let mut body = Vec::new();
    r.by_ref().take(limit + 1).read_to_end(&mut body)?;
    if body.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(body)
}

/// A body that fails once its end time passed (checked before each read).
struct Deadline<R>(R, Instant);

impl<R: Read> Read for Deadline<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if Instant::now() > self.1 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the answer took too long",
            ));
        }
        self.0.read(buf)
    }
}

/// A JSON answer from the issuer, at most [`MAX_ISSUER_ANSWER`].
fn issuer_json(r: reqwest::blocking::Response) -> Res<Value> {
    json_body(r, MAX_ISSUER_ANSWER, "The sign-in server")
}

fn json_body(r: reqwest::blocking::Response, limit: u64, what: &str) -> Res<Value> {
    let declared = r.content_length();
    let body = read_body(Deadline(r, Instant::now() + TIMEOUT), declared, limit, what)
        .map_err(|e| e.to_string())?;
    serde_json::from_slice(&body)
        .map_err(|e| format!("{what} sent an answer that is not JSON: {e}"))
}

fn get_json(c: &reqwest::blocking::Client, url: &str) -> Res<Value> {
    let r = c.get(url).send().map_err(|e| format!("GET {url}: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("GET {url}: HTTP {}", r.status()));
    }
    json_body(r, MAX_ISSUER_ANSWER, url)
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_b64(n: usize) -> Res<String> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|e| format!("random: {e}"))?;
    Ok(b64(&b))
}

// ---- sign-in ----

pub const CANCELLED: &str = "Sign-in cancelled.";

/// A page the issuer names for the browser: only `https:` or `http:`. The
/// app opens it with the system, which would start a program for a
/// `file:` URL or another scheme.
fn web_page(url: &str) -> Res<reqwest::Url> {
    reqwest::Url::parse(url)
        .ok()
        .filter(|u| matches!(u.scheme(), "https" | "http"))
        .ok_or_else(|| format!("the issuer names a sign-in page that is not a web page: {url}"))
}

/// Sleeps up to `d`, waking early when `cancel` says so. False: cancelled.
fn wait(d: Duration, cancel: &dyn Fn() -> bool) -> bool {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if cancel() {
            return false;
        }
        std::thread::sleep(
            end.saturating_duration_since(Instant::now())
                .min(Duration::from_millis(100)),
        );
    }
    !cancel()
}

/// Signs in and stores the token in the account. `user` is the name for the
/// dev issuer. `cancel` turning true stops a sign-in that waits for the
/// browser or a device code.
pub fn login(
    acct: &Mutex<Account>,
    user: &str,
    prompt: &dyn Fn(Prompt),
    cancel: &dyn Fn() -> bool,
) -> Res<()> {
    let (server, client_id) = {
        let a = lock(acct);
        (a.server(), a.cfg.client_id.clone())
    };
    let c = http();
    let prm = get_json(
        &c,
        &format!("{server}/.well-known/oauth-protected-resource"),
    )?;
    let issuer = prm["authorization_servers"][0]
        .as_str()
        .ok_or("the server's resource metadata names no authorization server")?
        .trim_end_matches('/')
        .to_string();
    if issuer.ends_with("/dev-issuer") {
        let t: Value = c
            .post(format!("{issuer}/token"))
            .json(&json!({"sub": user, "ttl_s": 30 * 24 * 3600}))
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("dev issuer: {e}"))
            .and_then(issuer_json)?;
        lock(acct).update(|c| c.set_token(&t, None))?;
    } else {
        let meta = get_json(
            &c,
            &format!("{issuer}/.well-known/oauth-authorization-server"),
        )
        .or_else(|_| get_json(&c, &format!("{issuer}/.well-known/openid-configuration")))?;
        let token_endpoint = meta["token_endpoint"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let client_id = client_id.ok_or(
            "this issuer needs an OAuth client ID: set INZA_CLIENT_ID and start Inza again",
        )?;
        let t = if let Some(auth_ep) = meta["authorization_endpoint"].as_str() {
            pkce(
                &c,
                auth_ep,
                &token_endpoint,
                &client_id,
                &server,
                prompt,
                cancel,
            )?
        } else if let Some(device_ep) = meta["device_authorization_endpoint"].as_str() {
            device(
                &c,
                device_ep,
                &token_endpoint,
                &client_id,
                &server,
                prompt,
                cancel,
            )?
        } else {
            return Err(format!(
                "the issuer {issuer} offers no browser or device sign-in"
            ));
        };
        lock(acct).update(|c| c.set_token(&t, Some(token_endpoint)))?;
    }
    let me = match account_info(acct) {
        Ok(me) => me,
        Err(e) => {
            // Not signed in after all: the token is not kept.
            let _ = lock(acct).update(Config::sign_out);
            return Err(e);
        }
    };
    lock(acct).update(|c| {
        c.account = me["account"].as_str().map(str::to_string);
        c.user = Some(user.to_string());
        Ok(())
    })
}

/// OAuth authorization code with PKCE and a loopback redirect (RFC 8252).
fn pkce(
    c: &reqwest::blocking::Client,
    auth_ep: &str,
    token_ep: &str,
    client_id: &str,
    server: &str,
    prompt: &dyn Fn(Prompt),
    cancel: &dyn Fn() -> bool,
) -> Res<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("loopback: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let verifier = random_b64(32)?;
    let challenge = b64(&sha256(verifier.as_bytes()));
    let state = random_b64(16)?;
    let mut url = web_page(auth_ep)?;
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect.as_str()),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("scope", "openid profile offline_access"),
        ("state", state.as_str()),
        ("resource", server),
    ]);
    prompt(Prompt::OpenUrl(url.to_string()));
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let code = loop {
        if Instant::now() > deadline {
            return Err("sign-in timed out; try again".into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let path = head.split_whitespace().nth(1).unwrap_or("/");
                let Ok(u) = reqwest::Url::parse(&format!("http://127.0.0.1{path}")) else {
                    continue;
                };
                let q: std::collections::HashMap<String, String> =
                    u.query_pairs().into_owned().collect();
                // Any web page can call this port: only the answer with
                // this sign-in's state counts (RFC 6749 §10.12).
                let ours = q.get("state") == Some(&state);
                let body = match (ours, q.get("error"), q.get("code")) {
                    (true, None, Some(_)) => "Signed in to Inza. You can close this tab.",
                    (true, Some(_), _) => "Inza could not sign in. Go back to Inza.",
                    _ => "This is not an answer to Inza's sign-in.",
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                if !ours {
                    continue;
                }
                if let Some(e) = q.get("error") {
                    return Err(format!("sign-in failed: {e}"));
                }
                if let Some(code) = q.get("code") {
                    break code.clone();
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !wait(Duration::from_millis(200), cancel) {
                    return Err(CANCELLED.into());
                }
            }
            Err(e) => return Err(format!("loopback: {e}")),
        }
    };
    let t: Value = c
        .post(token_ep)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("client_id", client_id),
            ("code_verifier", verifier.as_str()),
        ])
        .send()
        .map_err(|e| format!("token: {e}"))
        .and_then(issuer_json)?;
    if t.get("access_token").is_none() {
        return Err(format!("sign-in failed: {t}"));
    }
    Ok(t)
}

/// OAuth device authorization (RFC 8628).
fn device(
    c: &reqwest::blocking::Client,
    device_ep: &str,
    token_ep: &str,
    client_id: &str,
    server: &str,
    prompt: &dyn Fn(Prompt),
    cancel: &dyn Fn() -> bool,
) -> Res<Value> {
    let r: Value = c
        .post(device_ep)
        .form(&[
            ("client_id", client_id),
            ("scope", "openid profile offline_access"),
            ("resource", server),
        ])
        .send()
        .map_err(|e| format!("device authorization: {e}"))
        .and_then(issuer_json)?;
    let device_code = r["device_code"]
        .as_str()
        .ok_or_else(|| format!("device authorization failed: {r}"))?
        .to_string();
    let uri = r["verification_uri_complete"]
        .as_str()
        .or(r["verification_uri"].as_str())
        .unwrap_or_default();
    let uri = web_page(uri)?.to_string();
    prompt(Prompt::DeviceCode {
        uri,
        code: r["user_code"].as_str().unwrap_or_default().to_string(),
    });
    // The issuer's numbers, within reason: a lifetime or interval near
    // u64::MAX overflowed the deadline (a panic), and 0 polled without
    // a pause.
    let mut interval = r["interval"].as_u64().unwrap_or(5).clamp(1, 60);
    let life = r["expires_in"].as_u64().unwrap_or(900).min(3600);
    let deadline = Instant::now() + Duration::from_secs(life);
    loop {
        if Instant::now() > deadline {
            return Err("the sign-in code expired; try again".into());
        }
        if !wait(Duration::from_secs(interval), cancel) {
            return Err(CANCELLED.into());
        }
        let t: Value = c
            .post(token_ep)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device_code.as_str()),
                ("client_id", client_id),
            ])
            .send()
            .map_err(|e| format!("token: {e}"))
            .and_then(issuer_json)?;
        match t["error"].as_str() {
            None => return Ok(t),
            Some("authorization_pending") => {}
            Some("slow_down") => interval = (interval + 5).min(60),
            Some(e) => {
                return Err(format!(
                    "sign-in failed: {e} {}",
                    t["error_description"].as_str().unwrap_or("")
                ));
            }
        }
    }
}

/// `GET /v1/api/me` with the account's token.
pub fn account_info(acct: &Mutex<Account>) -> Res<Value> {
    let token = access_token(acct).map_err(|e| e.message)?;
    let server = lock(acct).server();
    let r = http()
        .get(format!("{server}/v1/api/me"))
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!(
            "the server refused the sign-in (HTTP {})",
            r.status()
        ));
    }
    json_body(r, MAX_SYNC_ANSWER, "The server")
}

/// The access token, refreshed when it expired and a refresh token exists.
pub fn access_token(acct: &Mutex<Account>) -> Result<String, SyncError> {
    let expired = || {
        SyncError::new(
            SyncErrorKind::NeedsAction,
            "The sign-in expired. Sign in again.",
        )
    };
    let failed = |m: String| SyncError::new(SyncErrorKind::Failed, m);
    let (tok, stale, rt, ep, cid) = {
        let mut a = lock(acct);
        // Another instance on this directory may have refreshed the token
        // (a refresh token works once) or signed out.
        a.reload();
        (
            a.cfg
                .access_token
                .clone()
                .ok_or_else(|| SyncError::new(SyncErrorKind::NeedsAction, "Not signed in."))?,
            a.cfg.expires_at.is_some_and(|e| e < now_ms() / 1000 + 60),
            a.cfg.refresh_token.clone(),
            a.cfg.token_endpoint.clone(),
            a.cfg.client_id.clone(),
        )
    };
    if !stale {
        return Ok(tok);
    }
    let (Some(rt), Some(ep), Some(cid)) = (rt, ep, cid) else {
        return Err(expired());
    };
    let t: Value = http()
        .post(ep.clone())
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", rt.as_str()),
            ("client_id", cid.as_str()),
        ])
        .send()
        .map_err(|e| {
            let kind = if e.is_connect() || e.is_timeout() {
                SyncErrorKind::Offline
            } else {
                SyncErrorKind::Failed
            };
            SyncError::new(kind, format!("Token refresh: {e}"))
        })
        .and_then(|r| issuer_json(r).map_err(failed))?;
    if t.get("access_token").is_none() {
        return Err(expired());
    }
    let mut a = lock(acct);
    // The learner signed out (or in again) while the refresh ran: its
    // result is not theirs to keep.
    a.reload();
    if a.cfg.refresh_token.as_deref() != Some(rt.as_str()) {
        return Err(SyncError::new(SyncErrorKind::NeedsAction, "Not signed in."));
    }
    a.update(|c| c.set_token(&t, Some(ep))).map_err(failed)?;
    Ok(a.cfg.access_token.clone().unwrap_or(tok))
}

// ---- sync ----

/// The core's HTTP client. Requests to the server must answer within
/// [`TIMEOUT`], so a stuck server fails the sync. Media transfers (to
/// presigned URLs) are up to 100 MiB, which takes minutes on a slow link:
/// a download fails only when no byte comes for [`TIMEOUT`], and an
/// upload gets time for its size.
#[derive(Clone)]
struct Client {
    base: String,
    token: String,
    http: reqwest::blocking::Client,
    timeout: Duration,
}

impl HttpClient for Client {
    fn request(&mut self, req: HttpRequest) -> Result<HttpResponse, String> {
        // An absolute URL is a presigned media URL: no base URL, no JWT.
        let absolute = req.is_absolute();
        let url = if absolute {
            req.path.clone()
        } else {
            format!("{}{}", self.base, req.path)
        };
        let mut b = match req.method {
            "GET" => self.http.get(url),
            "PUT" if absolute => {
                let time = self.timeout + UPLOAD_PER_BYTE * req.body.len() as u32;
                self.http.put(url).timeout(time).body(req.body)
            }
            "PUT" => self.http.put(url).body(req.body),
            _ => self.http.post(url).body(req.body),
        };
        if !absolute {
            b = b.bearer_auth(&self.token);
        }
        if let Some(ct) = req.content_type {
            b = b.header("content-type", ct);
        }
        if let Some(r) = req.range {
            b = b.header("range", r);
        }
        // A presigned URL is a password for its blob for a while: an
        // error names the host, not the URL.
        let fail = |e: reqwest::Error| match absolute {
            true => e.without_url().to_string(),
            false => e.to_string(),
        };
        let started = Instant::now();
        let r = b.send().map_err(fail)?;
        let status = r.status().as_u16();
        let content_type = r
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let retry_after_ms = r
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
            .map(|s| s.saturating_mul(1000));
        // Each read waits up to the timeout. A media transfer has no end
        // time; a server answer must end within the timeout too.
        let declared = r.content_length();
        let body = match absolute {
            true => read_body(r, declared, MAX_MEDIA_ANSWER, "The media store"),
            false => read_body(
                Deadline(r, started + self.timeout),
                declared,
                MAX_SYNC_ANSWER,
                "The server",
            ),
        }
        .map_err(
            |e| match e.get_ref().is_some_and(|i| i.is::<reqwest::Error>()) {
                true => fail(
                    *e.into_inner()
                        .and_then(|i| i.downcast().ok())
                        .expect("checked"),
                ),
                false => e.to_string(),
            },
        )?;
        Ok(HttpResponse {
            status,
            content_type,
            body,
            retry_after_ms,
        })
    }

    /// Media transfers in parallel (up to 6, SYNC §10).
    fn request_many(&mut self, reqs: Vec<HttpRequest>) -> Vec<Result<HttpResponse, String>> {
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
                .map(|h| h.join().unwrap_or_else(|_| Err("transfer panicked".into())))
                .collect()
        })
    }
}

fn transport(acct: &Mutex<Account>) -> Result<HttpTransport<Client>, SyncError> {
    let token = access_token(acct)?;
    let base = lock(acct).server();
    Ok(HttpTransport::new(Client {
        base,
        token,
        http: http(),
        timeout: TIMEOUT,
    }))
}

/// Syncs the local store with the server over `POST /v1/sync`: events,
/// then media ([`sync_media`]). True when the device reached the server's
/// head (the live socket can open).
///
/// `s` is the sync worker's own connection to the account database, so the
/// UI's connection stays free while this waits on the network (the core
/// commits each step in its own short transaction; WAL lets the UI read
/// meanwhile).
pub fn sync(acct: &Mutex<Account>, s: &mut Store) -> Result<bool, SyncError> {
    let mut t = transport(acct)?;
    let rep = match s.sync(&mut t) {
        // The server no longer takes a token that this computer's clock
        // thinks is fresh (the clock was set back, the issuer revoked it).
        // A refresh token gets a new one; the sync runs again with it.
        Err(inza_core::Error::Sync(inza_core::sync::Error::Http { status: 401, .. }))
            if lock(acct).cfg.refresh_token.is_some() =>
        {
            lock(acct).cfg.expires_at = Some(0);
            t = transport(acct)?;
            s.sync(&mut t)
        }
        r => r,
    }
    .map_err(sync_error)?;
    if rep.blocked {
        return Err(SyncError::new(
            SyncErrorKind::NeedsAction,
            "Another device uses a newer version of Inza. Update Inza to sync again.",
        ));
    }
    if rep.backoff {
        return Err(SyncError::new(
            SyncErrorKind::Failed,
            "The server is busy; Inza tries again soon.",
        ));
    }
    media(&mut t, s)?;
    Ok(rep.done)
}

/// Media (SYNC §10): uploads, and the blobs of cards due in the next 7
/// days. Other blobs come on demand ([`fetch_media`]).
pub fn sync_media(acct: &Mutex<Account>, s: &mut Store) -> Result<(), SyncError> {
    media(&mut transport(acct)?, s)
}

fn media(t: &mut HttpTransport<Client>, s: &mut Store) -> Result<(), SyncError> {
    let media = MediaSyncOptions {
        download: MediaDownload::DueSoon,
    };
    t.sync_media(s, &media).map_err(sync_error)?;
    Ok(())
}

/// Opens the live socket with the account's token (§8.7).
pub fn live(acct: &Mutex<Account>) -> Result<crate::live::Live, crate::live::Closed> {
    let token = access_token(acct).map_err(|e| crate::live::Closed::Failed(e.message))?;
    let server = lock(acct).server();
    crate::live::Live::connect(&server, &token)
}

/// A sync error for the learner.
fn sync_error(e: inza_core::Error) -> SyncError {
    use inza_core::sync::Error as E;
    match e {
        // An answer over its size limit: the server was reached.
        inza_core::Error::Sync(E::Network(m)) if m.ends_with(STOPPED) => {
            SyncError::new(SyncErrorKind::Failed, m)
        }
        inza_core::Error::Sync(E::Network(m)) => SyncError::new(
            SyncErrorKind::Offline,
            format!("Cannot reach the server: {m}"),
        ),
        // The token expired without a refresh token, or a dev issuer
        // restarted with a new key.
        inza_core::Error::Sync(E::Http { status: 401, .. }) => SyncError::new(
            SyncErrorKind::NeedsAction,
            "The server no longer accepts this sign-in. Sign out and sign in again.",
        ),
        inza_core::Error::Sync(E::Http { status: 426, .. }) => SyncError::new(
            SyncErrorKind::NeedsAction,
            "The server needs a newer version of Inza. Update Inza to sync again.",
        ),
        // SYNC §9.7: wait at least as long as the server asks.
        inza_core::Error::Sync(E::Http {
            status: 429,
            retry_after_ms,
        }) => SyncError {
            retry_after: retry_after_ms.map(Duration::from_millis),
            ..SyncError::new(
                SyncErrorKind::Failed,
                "The server is busy; Inza tries again soon.",
            )
        },
        inza_core::Error::Sync(E::Http { status, .. }) => SyncError::new(
            SyncErrorKind::Failed,
            format!("The server answered with HTTP {status}."),
        ),
        e => SyncError::new(SyncErrorKind::Failed, e.to_string()),
    }
}

/// Downloads blobs that a shown card needs and this device lacks. Returns
/// how many arrived.
pub fn fetch_media(acct: &Mutex<Account>, s: &mut Store, hashes: &[String]) -> Res<usize> {
    let mut t = transport(acct).map_err(|e| e.message)?;
    let mut n = 0;
    for h in hashes {
        if s.has_media(h).unwrap_or(false) {
            continue;
        }
        if t.fetch_media(s, h)
            .map_err(|e| format!("media: {e}"))?
            .is_some()
        {
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpStream;

    use super::*;

    /// A client with a 1 s timeout.
    fn client() -> Client {
        client_with(Duration::from_secs(1))
    }

    fn client_with(timeout: Duration) -> Client {
        Client {
            base: String::new(),
            token: String::new(),
            http: http_with(timeout),
            timeout,
        }
    }

    /// A one-request server on a free test port: `serve` gets the request
    /// after its head (to read the body from), the stream to answer on,
    /// and the request's content length.
    fn server(
        serve: impl FnOnce(BufReader<TcpStream>, TcpStream, usize) + Send + 'static,
    ) -> String {
        let listener = (18600..18700)
            .find_map(|port| TcpListener::bind(("127.0.0.1", port)).ok())
            .expect("a free port in 18600-18699");
        let url = format!("http://{}/blob", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if h.trim().is_empty() {
                    break;
                }
            }
            serve(r, stream, len);
        });
        url
    }

    fn get(url: &str) -> HttpRequest {
        HttpRequest {
            method: "GET",
            path: url.to_string(),
            content_type: None,
            range: None,
            body: Vec::new(),
        }
    }

    /// A media download slower than the timeout in total, but never quiet
    /// that long, arrives whole: a 100 MiB file on a slow link takes
    /// minutes. A download that stops sending fails after the timeout.
    #[test]
    fn a_slow_download_arrives_and_a_stalled_one_fails() {
        let url = server(|_, mut s, _| {
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
                16 * 4096
            );
            for i in 0..16u8 {
                std::thread::sleep(Duration::from_millis(150));
                if s.write_all(&[i; 4096]).is_err() {
                    return;
                }
            }
        });
        let t0 = Instant::now();
        let r = client().request(get(&url)).expect("the slow download");
        assert!(t0.elapsed() > Duration::from_secs(2), "{:?}", t0.elapsed());
        assert_eq!(r.body.len(), 16 * 4096);
        assert_eq!(r.body[15 * 4096], 15);

        let url = server(|_, mut s, _| {
            let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-length: 8192\r\n\r\n");
            let _ = s.write_all(&[1; 4096]);
            std::thread::sleep(Duration::from_secs(5));
        });
        let t0 = Instant::now();
        assert!(client().request(get(&url)).is_err());
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    }

    /// An answer with a JSON body, after reading the request body.
    fn json_server(body: String) -> String {
        server(move |mut r, mut s, len| {
            let mut req = vec![0; len];
            r.read_exact(&mut req).unwrap();
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
        })
    }

    /// A device authorization answer with a lifetime and a poll interval
    /// near `u64::MAX` neither panics (an `Instant` overflow killed the
    /// sync thread, and the app stayed "signing in" for ever) nor waits
    /// for ever.
    #[test]
    fn a_hostile_device_answer_does_not_panic() {
        let url = json_server(format!(
            r#"{{"device_code":"d","user_code":"U","verification_uri":"https://issuer.example/device","expires_in":{0},"interval":{0}}}"#,
            u64::MAX
        ));
        let r = std::thread::spawn(move || {
            device(
                &http(),
                &url,
                "http://127.0.0.1:1/token",
                "cid",
                "http://s",
                &|_| {},
                &|| true,
            )
        })
        .join()
        .expect("no panic");
        assert_eq!(r.unwrap_err(), CANCELLED);
    }

    /// The issuer names the pages the app opens in the browser. Only a web
    /// page opens: a `file:` URL or another scheme could start a program.
    #[test]
    fn only_web_pages_open_for_sign_in() {
        let opened = std::cell::Cell::new(false);
        let prompt = |_: Prompt| opened.set(true);
        let r = pkce(
            &http(),
            "file:///System/Applications/Calculator.app",
            "http://127.0.0.1:1/token",
            "cid",
            "http://s",
            &prompt,
            &|| true,
        );
        assert!(r.is_err() && !opened.get(), "{r:?}");

        let url = json_server(
            r#"{"device_code":"d","user_code":"U","verification_uri":"smb://evil.example/share","expires_in":60,"interval":1}"#
                .into(),
        );
        let r = device(
            &http(),
            &url,
            "http://127.0.0.1:1/token",
            "cid",
            "http://s",
            &prompt,
            &|| true,
        );
        assert!(
            r.as_ref().is_err_and(|e| e != CANCELLED) && !opened.get(),
            "{r:?}"
        );
    }

    /// Any web page in the browser can call the loopback port. A call
    /// without the sign-in's `state` (RFC 6749 §10.12) neither ends the
    /// sign-in with its `error` nor gives it a code; the browser's real
    /// answer after it still signs in.
    #[test]
    fn the_loopback_takes_only_the_answer_with_its_state() {
        let token = json_server(r#"{"access_token":"t","expires_in":60}"#.into());
        let prompt = |p: Prompt| {
            let Prompt::OpenUrl(u) = p else {
                panic!("not PKCE")
            };
            let q: std::collections::HashMap<String, String> = reqwest::Url::parse(&u)
                .unwrap()
                .query_pairs()
                .into_owned()
                .collect();
            let addr = reqwest::Url::parse(&q["redirect_uri"])
                .unwrap()
                .socket_addrs(|| None)
                .unwrap()[0];
            let state = q["state"].clone();
            std::thread::spawn(move || {
                for path in [
                    "/callback?error=access_denied".to_string(),
                    "/callback?state=guess&error=access_denied".into(),
                    "/callback?state=guess&code=theirs".into(),
                    format!("/callback?state={state}&code=c"),
                ] {
                    let mut c = TcpStream::connect(addr).unwrap();
                    write!(c, "GET {path} HTTP/1.1\r\nhost: x\r\n\r\n").unwrap();
                    let mut answer = String::new();
                    let _ = c.read_to_string(&mut answer);
                }
            });
        };
        let t = pkce(
            &http(),
            "https://issuer.example/authorize",
            &token,
            "cid",
            "http://s",
            &prompt,
            &|| false,
        )
        .expect("signed in");
        assert_eq!(t["access_token"], "t");
    }

    /// A presigned media URL is a password for its blob for a while. A
    /// failed transfer says what failed, not the URL's signature (the
    /// message shows in the app and goes to the log).
    #[test]
    fn a_failed_media_transfer_does_not_tell_its_signature() {
        let e = client()
            .request(get("http://127.0.0.1:1/blob?X-Amz-Signature=s3cr3t"))
            .unwrap_err();
        assert!(!e.contains("s3cr3t"), "{e}");

        // A body cut in the middle.
        let url = server(|_, mut s, _| {
            let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-length: 8192\r\n\r\n");
            let _ = s.write_all(&[1; 4096]);
        });
        let e = client()
            .request(get(&format!("{url}?X-Amz-Signature=s3cr3t")))
            .unwrap_err();
        assert!(!e.contains("s3cr3t"), "{e}");
    }

    /// A Retry-After of any size reads without an overflow.
    #[test]
    fn a_huge_retry_after_reads() {
        let url = server(|_, mut s, _| {
            let _ = write!(
                s,
                "HTTP/1.1 429 Too Many Requests\r\nretry-after: 99999999999999999\r\ncontent-length: 0\r\n\r\n"
            );
        });
        let r = client().request(get(&url)).expect("an answer");
        assert_eq!((r.status, r.retry_after_ms), (429, Some(u64::MAX)));
    }

    /// A media upload slower than the timeout gets time for its size.
    #[test]
    fn a_slow_upload_gets_time_for_its_size() {
        const SIZE: usize = 8 << 20;
        let url = server(|mut r, mut s, len| {
            assert_eq!(len, SIZE);
            let mut buf = vec![0; 256 << 10];
            let mut got = 0;
            while got < len {
                std::thread::sleep(Duration::from_millis(100));
                let n = r.read(&mut buf[..(len - got).min(256 << 10)]).unwrap();
                assert!(n > 0);
                got += n;
            }
            let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n");
        });
        let t0 = Instant::now();
        let r = client()
            .request(HttpRequest {
                method: "PUT",
                body: vec![7; SIZE],
                ..get(&url)
            })
            .expect("the slow upload");
        assert_eq!(r.status, 200);
        assert!(t0.elapsed() > Duration::from_secs(1), "{:?}", t0.elapsed());
    }

    /// A server that answers with `total` bytes of JSON whitespace, with
    /// or without a declared length, and then says how many bytes it got
    /// out before the client stopped reading.
    fn large(total: u64, declared: bool) -> (String, std::sync::mpsc::Receiver<u64>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let url = server(move |mut r, mut s, len| {
            let mut req = vec![0; len];
            r.read_exact(&mut req).unwrap();
            let len = match declared {
                true => format!("content-length: {total}\r\n"),
                false => String::new(),
            };
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n{len}connection: close\r\n\r\n"
            );
            let chunk = vec![b' '; 1 << 20];
            let mut sent = 0;
            while sent < total && s.write_all(&chunk).is_ok() {
                sent += chunk.len() as u64;
            }
            let _ = tx.send(sent);
        });
        (url, rx)
    }

    /// What the server got out: the client stopped near `limit`, plus
    /// what the sockets buffer.
    fn sent(rx: std::sync::mpsc::Receiver<u64>, limit: u64) {
        let sent = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(sent < limit + (8 << 20), "{} MiB sent", sent >> 20);
    }

    /// A sync or API answer is read up to 16 MiB (SYNC §8.6). A larger
    /// one, sent or declared, fails with a sentence for the learner,
    /// not as "offline", and Inza stops reading it.
    #[test]
    fn a_server_answer_over_16_mib_fails() {
        let limit = 16 << 20;
        for declared in [false, true] {
            let (url, rx) = large(256 << 20, declared);
            let mut c = client_with(Duration::from_secs(30));
            c.base = url;
            let e = c
                .request(HttpRequest {
                    method: "POST",
                    body: vec![1],
                    ..get("/v1/sync")
                })
                .unwrap_err();
            assert_eq!(
                e,
                "The server sent an answer larger than 16 MiB. Inza stopped reading it."
            );
            sent(rx, limit);
            let shown = sync_error(inza_core::Error::Sync(inza_core::sync::Error::Network(
                e.clone(),
            )));
            assert!(matches!(shown.kind, SyncErrorKind::Failed));
            assert_eq!(shown.message, e);
        }
        // `/v1/api/me` too.
        let (url, rx) = large(256 << 20, false);
        let r = http().get(&url).send().unwrap();
        let e = json_body(r, MAX_SYNC_ANSWER, "The server").unwrap_err();
        assert!(e.contains("larger than 16 MiB"), "{e}");
        sent(rx, limit);

        // The limit itself is allowed.
        let body = read_body(&[7u8; 10][..], None, 10, "x").unwrap();
        assert_eq!(body.len(), 10);
        assert!(read_body(&[7u8; 11][..], None, 10, "x").is_err());
        assert!(read_body(&[7u8; 10][..], Some(11), 10, "x").is_err());
    }

    /// A media file is read up to 100 MiB (SYNC §10).
    #[test]
    fn a_media_answer_over_100_mib_fails() {
        let (url, rx) = large(256 << 20, false);
        let e = client_with(Duration::from_secs(30))
            .request(get(&url))
            .unwrap_err();
        assert_eq!(
            e,
            "The media store sent an answer larger than 100 MiB. Inza stopped reading it."
        );
        sent(rx, MAX_MEDIA_ANSWER);
    }

    /// The issuer's metadata and token answers are read up to 1 MiB.
    #[test]
    fn an_issuer_answer_over_1_mib_fails() {
        let (url, rx) = large(64 << 20, false);
        let e = get_json(&http(), &url).unwrap_err();
        assert!(
            e.ends_with("sent an answer larger than 1 MiB. Inza stopped reading it."),
            "{e}"
        );
        sent(rx, MAX_ISSUER_ANSWER);

        let (url, rx) = large(64 << 20, false);
        let e = device(
            &http(),
            &url,
            "http://127.0.0.1:1/token",
            "cid",
            "http://s",
            &|_| {},
            &|| false,
        )
        .unwrap_err();
        assert_eq!(
            e,
            "The sign-in server sent an answer larger than 1 MiB. Inza stopped reading it."
        );
        sent(rx, MAX_ISSUER_ANSWER);
    }
}
