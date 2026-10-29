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

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::sync::types::sha256;
use inza_core::{MediaDownload, MediaSyncOptions, Store};
use serde_json::{Value, json};

use crate::account::{Account, now_s};

pub type Res<T> = Result<T, String>;

/// What sign-in asks the app to show.
#[derive(Clone, Debug)]
pub enum Prompt {
    /// Open this URL in the browser (PKCE).
    OpenUrl(String),
    /// Device authorization: open `uri` and enter `code`.
    DeviceCode { uri: String, code: String },
}

pub fn http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(60))
        .user_agent(concat!("inza-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
}

fn get_json(c: &reqwest::blocking::Client, url: &str) -> Res<Value> {
    let r = c.get(url).send().map_err(|e| format!("GET {url}: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("GET {url}: HTTP {}", r.status()));
    }
    r.json().map_err(|e| format!("GET {url}: {e}"))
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

/// Signs in and stores the token in the account. `user` is the name for the
/// dev issuer.
pub fn login(acct: &Mutex<Account>, user: &str, prompt: &dyn Fn(Prompt)) -> Res<Value> {
    let (server, client_id) = {
        let a = acct.lock().unwrap();
        (a.server(), a.cfg.client_id.clone())
    };
    let c = http();
    let prm = get_json(&c, &format!("{server}/.well-known/oauth-protected-resource"))?;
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
            .and_then(|r| r.json())
            .map_err(|e| format!("dev issuer: {e}"))?;
        acct.lock().unwrap().set_token(&t, None)?;
    } else {
        let meta = get_json(&c, &format!("{issuer}/.well-known/oauth-authorization-server"))
            .or_else(|_| get_json(&c, &format!("{issuer}/.well-known/openid-configuration")))?;
        let token_endpoint = meta["token_endpoint"].as_str().unwrap_or_default().to_string();
        let client_id = client_id.ok_or(
            "this issuer needs an OAuth client ID: set INZA_CLIENT_ID and start Inza again",
        )?;
        let t = if let Some(auth_ep) = meta["authorization_endpoint"].as_str() {
            pkce(&c, auth_ep, &token_endpoint, &client_id, &server, prompt)?
        } else if let Some(device_ep) = meta["device_authorization_endpoint"].as_str() {
            device(&c, device_ep, &token_endpoint, &client_id, &server, prompt)?
        } else {
            return Err(format!("the issuer {issuer} offers no browser or device sign-in"));
        };
        acct.lock().unwrap().set_token(&t, Some(token_endpoint))?;
    }
    let me = account_info(acct)?;
    let mut a = acct.lock().unwrap();
    a.cfg.account = me["account"].as_str().map(str::to_string);
    a.cfg.user = Some(user.to_string());
    a.save()?;
    Ok(me)
}

/// OAuth authorization code with PKCE and a loopback redirect (RFC 8252).
fn pkce(
    c: &reqwest::blocking::Client,
    auth_ep: &str,
    token_ep: &str,
    client_id: &str,
    server: &str,
    prompt: &dyn Fn(Prompt),
) -> Res<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("loopback: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let verifier = random_b64(32)?;
    let challenge = b64(&sha256(verifier.as_bytes()));
    let state = random_b64(16)?;
    let url = reqwest::Url::parse_with_params(
        auth_ep,
        &[
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("scope", "openid profile offline_access"),
            ("state", state.as_str()),
            ("resource", server),
        ],
    )
    .map_err(|e| format!("authorization endpoint: {e}"))?;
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
                let body = "Signed in to Inza. You can close this tab.";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                if let Some(e) = q.get("error") {
                    return Err(format!("sign-in failed: {e}"));
                }
                if q.get("state") != Some(&state) {
                    continue;
                }
                if let Some(code) = q.get("code") {
                    break code.clone();
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(200))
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
        .and_then(|r| r.json())
        .map_err(|e| format!("token: {e}"))?;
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
) -> Res<Value> {
    let r: Value = c
        .post(device_ep)
        .form(&[
            ("client_id", client_id),
            ("scope", "openid profile offline_access"),
            ("resource", server),
        ])
        .send()
        .and_then(|r| r.json())
        .map_err(|e| format!("device authorization: {e}"))?;
    let device_code = r["device_code"]
        .as_str()
        .ok_or_else(|| format!("device authorization failed: {r}"))?
        .to_string();
    let uri = r["verification_uri_complete"]
        .as_str()
        .or(r["verification_uri"].as_str())
        .unwrap_or_default()
        .to_string();
    prompt(Prompt::DeviceCode {
        uri,
        code: r["user_code"].as_str().unwrap_or_default().to_string(),
    });
    let mut interval = r["interval"].as_u64().unwrap_or(5);
    let deadline = Instant::now() + Duration::from_secs(r["expires_in"].as_u64().unwrap_or(900));
    loop {
        if Instant::now() > deadline {
            return Err("the sign-in code expired; try again".into());
        }
        std::thread::sleep(Duration::from_secs(interval));
        let t: Value = c
            .post(token_ep)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device_code.as_str()),
                ("client_id", client_id),
            ])
            .send()
            .and_then(|r| r.json())
            .map_err(|e| format!("token: {e}"))?;
        match t["error"].as_str() {
            None => return Ok(t),
            Some("authorization_pending") => {}
            Some("slow_down") => interval += 5,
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
    let token = access_token(acct)?;
    let server = acct.lock().unwrap().server();
    let r = http()
        .get(format!("{server}/v1/api/me"))
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("the server refused the sign-in (HTTP {})", r.status()));
    }
    r.json().map_err(|e| e.to_string())
}

/// The access token, refreshed when it expired and a refresh token exists.
pub fn access_token(acct: &Mutex<Account>) -> Res<String> {
    let (tok, expired, rt, ep, cid) = {
        let a = acct.lock().unwrap();
        (
            a.cfg.access_token.clone().ok_or("not signed in")?,
            a.cfg.expires_at.is_some_and(|e| e < now_s() + 60),
            a.cfg.refresh_token.clone(),
            a.cfg.token_endpoint.clone(),
            a.cfg.client_id.clone(),
        )
    };
    if !expired {
        return Ok(tok);
    }
    let (Some(rt), Some(ep), Some(cid)) = (rt, ep, cid) else {
        return Err("the sign-in expired: sign in again in Settings".into());
    };
    let t: Value = http()
        .post(ep.clone())
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", rt.as_str()),
            ("client_id", cid.as_str()),
        ])
        .send()
        .and_then(|r| r.json())
        .map_err(|e| format!("token refresh: {e}"))?;
    if t.get("access_token").is_none() {
        return Err("the sign-in expired: sign in again in Settings".into());
    }
    let mut a = acct.lock().unwrap();
    a.set_token(&t, Some(ep))?;
    a.save()?;
    a.cfg.access_token.clone().ok_or_else(|| "no token".into())
}

// ---- sync ----

#[derive(Clone)]
struct Client {
    base: String,
    token: String,
    http: reqwest::blocking::Client,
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
        let r = b.send().map_err(|e| e.to_string())?;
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
            .map(|s| s * 1000);
        let body = r.bytes().map_err(|e| e.to_string())?.to_vec();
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

fn transport(acct: &Mutex<Account>) -> Res<HttpTransport<Client>> {
    let token = access_token(acct)?;
    let base = acct.lock().unwrap().server();
    Ok(HttpTransport::new(Client {
        base,
        token,
        http: http(),
    }))
}

/// What one sync did.
#[derive(Clone, Debug, Default)]
pub struct SyncSummary {
    pub open_conflicts: usize,
}

/// Syncs the local store with the server: events, then media (uploads,
/// and the blobs of cards due in the next 7 days, SYNC §10). Other blobs
/// come on demand ([`fetch_media`]).
///
/// `s` is the sync worker's own connection to the account database, so the
/// UI's connection stays free while this waits on the network (the core
/// commits each step in its own short transaction; WAL lets the UI read
/// meanwhile).
pub fn sync(acct: &Mutex<Account>, s: &mut Store) -> Res<SyncSummary> {
    let mut t = transport(acct)?;
    let mut rep = s.sync(&mut t).map_err(|e| sync_error("sync", e))?;
    let mut tries = 0;
    while rep.backoff && tries < 3 {
        std::thread::sleep(Duration::from_secs(1 << tries));
        tries += 1;
        rep = s.sync(&mut t).map_err(|e| sync_error("sync", e))?;
    }
    t.sync_media(
        s,
        &MediaSyncOptions {
            download: MediaDownload::DueSoon,
        },
    )
    .map_err(|e| sync_error("media sync", e))?;
    let open_conflicts = s.conflicts(true).map(|c| c.len()).unwrap_or(0);
    Ok(SyncSummary { open_conflicts })
}

/// A sync error for the learner. HTTP 401: the server no longer accepts the
/// token (it expired without a refresh token, or a dev issuer restarted
/// with a new key).
fn sync_error(what: &str, e: inza_core::Error) -> String {
    match e {
        inza_core::Error::Sync(inza_core::sync::Error::Http { status: 401, .. }) => {
            "The server no longer accepts this sign-in: sign out and sign in again in Settings.".into()
        }
        e => format!("{what}: {e}"),
    }
}

/// Downloads blobs that a shown card needs and this device lacks. Returns
/// how many arrived.
pub fn fetch_media(acct: &Mutex<Account>, s: &mut Store, hashes: &[String]) -> Res<usize> {
    let mut t = transport(acct)?;
    let mut n = 0;
    for h in hashes {
        if s.has_media(h).unwrap_or(false) {
            continue;
        }
        if t.fetch_media(s, h).map_err(|e| format!("media: {e}"))?.is_some() {
            n += 1;
        }
    }
    Ok(n)
}
