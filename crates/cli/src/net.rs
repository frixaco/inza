//! Talking to the server: sign-in (OAuth device authorization, or the dev
//! issuer in local mode), and sync of events and media
//! (`inza_core::http::HttpTransport` over blocking reqwest; the media flow of
//! SYNC_DESIGN §10 is `inza_core::media`).

use std::time::{Duration, Instant};

use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::{MediaDownload, MediaSyncOptions, Store};
use serde_json::{Value, json};

use crate::profile::Profile;

pub type Res<T> = Result<T, String>;

pub fn http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(concat!("inza-cli/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
}

fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn get_json(c: &reqwest::blocking::Client, url: &str) -> Res<Value> {
    let r = c.get(url).send().map_err(|e| format!("GET {url}: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("GET {url}: HTTP {}", r.status()));
    }
    r.json().map_err(|e| format!("GET {url}: {e}"))
}

// ---- sign-in ----

/// Signs in and stores the token in the profile.
///
/// 1. The server's protected resource metadata names the authorization
///    server (the OIDC issuer).
/// 2. With a device authorization endpoint (RFC 8628) in the issuer's
///    metadata: shows the code and URL, and polls for the token.
/// 3. Without one, when the issuer is the server's dev issuer (local
///    mode): mints a token for `account`.
pub fn login(
    p: &mut Profile,
    client_id: Option<String>,
    account: Option<String>,
    quiet: bool,
) -> Res<Value> {
    let server = p.server()?;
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
    let meta = get_json(
        &c,
        &format!("{issuer}/.well-known/oauth-authorization-server"),
    )
    .or_else(|_| get_json(&c, &format!("{issuer}/.well-known/openid-configuration")))?;
    let token_endpoint = meta["token_endpoint"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if let Some(device_ep) = meta["device_authorization_endpoint"].as_str() {
        let client_id = client_id.or_else(|| p.cfg.client_id.clone()).ok_or(
            "this issuer needs an OAuth client ID: pass --client-id or set INZA_CLIENT_ID",
        )?;
        let r: Value = c
            .post(device_ep)
            .form(&[
                ("client_id", client_id.as_str()),
                ("scope", "openid profile offline_access"),
                ("resource", server.as_str()),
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
            .unwrap_or_default();
        eprintln!("To sign in, open {uri}");
        if let Some(code) = r["user_code"].as_str() {
            eprintln!("and enter the code {code}");
        }
        let mut interval = r["interval"].as_u64().unwrap_or(5);
        let deadline =
            Instant::now() + Duration::from_secs(r["expires_in"].as_u64().unwrap_or(900));
        loop {
            if Instant::now() > deadline {
                return Err("the sign-in code expired; run `inza login` again".into());
            }
            std::thread::sleep(Duration::from_secs(interval));
            let t: Value = c
                .post(&token_endpoint)
                .form(&[
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                    ("device_code", device_code.as_str()),
                    ("client_id", client_id.as_str()),
                ])
                .send()
                .and_then(|r| r.json())
                .map_err(|e| format!("token: {e}"))?;
            match t["error"].as_str() {
                None => {
                    p.set_token(&t, Some(token_endpoint), Some(client_id))?;
                    break;
                }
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
    } else if issuer.ends_with("/dev-issuer") {
        let sub = account.unwrap_or_else(|| "local".into());
        if !quiet {
            eprintln!("Local mode: the server runs the dev issuer; signing in as `{sub}`.");
        }
        let t: Value = c
            .post(format!("{issuer}/token"))
            .json(&json!({"sub": sub, "ttl_s": 30 * 24 * 3600}))
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.json())
            .map_err(|e| format!("dev issuer: {e}"))?;
        p.set_token(&t, None, None)?;
    } else {
        return Err(format!(
            "the issuer {issuer} offers no device authorization; sign in with a token: inza login --token <JWT>"
        ));
    }
    let me = account_info(p)?;
    p.cfg.account = me["account"].as_str().map(str::to_string);
    p.save()?;
    Ok(me)
}

/// `GET /v1/api/me` with the profile's token.
pub fn account_info(p: &mut Profile) -> Res<Value> {
    let token = access_token(p)?;
    let r = http()
        .get(format!("{}/v1/api/me", p.server()?))
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!(
            "the server refused the token (HTTP {}); run `inza login`",
            r.status()
        ));
    }
    r.json().map_err(|e| e.to_string())
}

/// The access token, refreshed when it expired and a refresh token exists.
pub fn access_token(p: &mut Profile) -> Res<String> {
    let tok = p
        .cfg
        .access_token
        .clone()
        .ok_or("not signed in: run `inza login`")?;
    let expired = p.cfg.expires_at.is_some_and(|e| e < now_s() + 60);
    if !expired {
        return Ok(tok);
    }
    let (Some(rt), Some(ep), Some(cid)) = (
        p.cfg.refresh_token.clone(),
        p.cfg.token_endpoint.clone(),
        p.cfg.client_id.clone(),
    ) else {
        return Err("the sign-in expired: run `inza login`".into());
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
        return Err("the sign-in expired: run `inza login`".into());
    }
    p.set_token(&t, Some(ep), Some(cid))?;
    p.save()?;
    p.cfg.access_token.clone().ok_or_else(|| "no token".into())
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

/// Syncs the local store with the server: events, then media (every
/// referenced blob is downloaded).
pub fn sync(p: &mut Profile, s: &mut Store) -> Res<Value> {
    let token = access_token(p)?;
    let mut t = HttpTransport::new(Client {
        base: p.server()?,
        token,
        http: http(),
    });
    let mut rep = s.sync(&mut t).map_err(|e| format!("sync: {e}"))?;
    let mut tries = 0;
    while rep.backoff && tries < 3 {
        std::thread::sleep(Duration::from_secs(1 << tries));
        tries += 1;
        rep = s.sync(&mut t).map_err(|e| format!("sync: {e}"))?;
    }
    let media = t
        .sync_media(
            s,
            &MediaSyncOptions {
                download: MediaDownload::All,
            },
        )
        .map_err(|e| format!("media sync: {e}"))?;
    if !media.too_large.is_empty() {
        eprintln!(
            "warning: {} media files are larger than 100 MiB and are not uploaded",
            media.too_large.len()
        );
    }
    if !media.upload_failed.is_empty() || !media.download_failed.is_empty() {
        eprintln!(
            "warning: {} media uploads and {} downloads failed; run `inza sync` again",
            media.upload_failed.len(),
            media.download_failed.len()
        );
    }
    let issues = inza_core::api::call(s, "issues", &json!({})).map_err(|e| e.to_string())?;
    Ok(json!({
        "done": rep.done, "rounds": rep.rounds, "snapshots": rep.snapshots, "repairs": rep.repairs,
        "blocked": rep.blocked, "backoff": rep.backoff,
        "media_uploaded": media.uploaded, "media_downloaded": media.downloaded,
        "media": media,
        "open_conflicts": issues["conflicts"].as_array().map_or(0, Vec::len),
        "rejected": issues["rejected"].as_array().map_or(0, Vec::len),
    }))
}
