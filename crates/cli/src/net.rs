//! Talking to the server: sign-in (OAuth device authorization, or the dev
//! issuer in local mode), sync (`inza_core::http::HttpTransport` over
//! blocking reqwest), and media upload and download (SYNC_DESIGN §10).

use std::time::{Duration, Instant};

use ciborium::value::Value as Cbor;
use inza_core::Store;
use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::sync::media::{
    CommitRequest, CommitResponse, MissingItem, MissingRequest, MissingResponse, UploadPlan,
};
use inza_core::sync::protocol::Message;
use inza_core::sync::types::{Hash, sha256};
use inza_core::sync::{cbor, wire};
use serde_json::{Value, json};

use crate::profile::Profile;

pub type Res<T> = Result<T, String>;

/// Media status in `media_local`: present here and stored on the server.
const MEDIA_UPLOADED: u8 = 3;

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

struct Client {
    base: String,
    token: String,
    http: reqwest::blocking::Client,
}

impl HttpClient for Client {
    fn request(&mut self, req: HttpRequest) -> Result<HttpResponse, String> {
        let url = format!("{}{}", self.base, req.path);
        let mut b = match req.method {
            "GET" => self.http.get(url),
            _ => self.http.post(url).body(req.body),
        };
        b = b.bearer_auth(&self.token);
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
}

/// Syncs the local store with the server: events, then media.
pub fn sync(p: &mut Profile, s: &mut Store) -> Res<Value> {
    let token = access_token(p)?;
    let base = p.server()?;
    let c = http();
    let mut t = HttpTransport::new(Client {
        base: base.clone(),
        token: token.clone(),
        http: c.clone(),
    });
    let mut rep = s.sync(&mut t).map_err(|e| format!("sync: {e}"))?;
    let mut tries = 0;
    while rep.backoff && tries < 3 {
        std::thread::sleep(Duration::from_secs(1 << tries));
        tries += 1;
        rep = s.sync(&mut t).map_err(|e| format!("sync: {e}"))?;
    }
    let uploaded = upload_media(&base, &token, &c, s)?;
    let downloaded = download_media(&base, &token, &c, s)?;
    let issues = inza_core::api::call(s, "issues", &json!({})).map_err(|e| e.to_string())?;
    Ok(json!({
        "done": rep.done, "rounds": rep.rounds, "snapshots": rep.snapshots, "repairs": rep.repairs,
        "blocked": rep.blocked, "backoff": rep.backoff,
        "media_uploaded": uploaded, "media_downloaded": downloaded,
        "open_conflicts": issues["conflicts"].as_array().map_or(0, Vec::len),
        "rejected": issues["rejected"].as_array().map_or(0, Vec::len),
    }))
}

fn post_cbor<Q: Message, R: Message>(
    c: &reqwest::blocking::Client,
    url: &str,
    token: &str,
    q: &Q,
) -> Res<R> {
    let b = wire::encode(q);
    decode(
        c.post(url)
            .bearer_auth(token)
            .header("content-type", b.content_type)
            .body(b.bytes)
            .send(),
        url,
    )
}

fn decode<R: Message>(r: reqwest::Result<reqwest::blocking::Response>, url: &str) -> Res<R> {
    let r = r.map_err(|e| format!("{url}: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("{url}: HTTP {}", r.status()));
    }
    let ct = r
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = r.bytes().map_err(|e| e.to_string())?;
    wire::decode(&ct, &bytes).map_err(|e| format!("{url}: {e}"))
}

/// Blobs of this device that the server does not have yet (§10 upload).
fn upload_media(
    base: &str,
    token: &str,
    c: &reqwest::blocking::Client,
    s: &mut Store,
) -> Res<usize> {
    let mut todo: Vec<(Hash, Vec<u8>)> = Vec::new();
    {
        let conn = s.device().connection();
        let mut st = conn
            .prepare("SELECT m.sha256, m.bytes FROM core_media m LEFT JOIN media_local l ON l.sha256 = m.sha256 WHERE l.status IS NULL OR l.status <> ?1")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([MEDIA_UPLOADED], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for r in rows {
            let (h, b) = r.map_err(|e| e.to_string())?;
            if let Ok(h) = <Hash>::try_from(h.as_slice()) {
                todo.push((h, b));
            }
        }
    }
    if todo.is_empty() {
        return Ok(0);
    }
    let req = MissingRequest {
        items: todo.iter().map(|(h, b)| (*h, b.len() as u64)).collect(),
    };
    let resp: MissingResponse = post_cbor(c, &format!("{base}/v1/media/missing"), token, &req)?;
    let mut staged = Vec::new();
    let mut done = Vec::new();
    for (h, item) in resp.items {
        let Some((_, bytes)) = todo.iter().find(|(x, _)| *x == h) else {
            continue;
        };
        match item {
            MissingItem::Present => done.push(h),
            MissingItem::TooLarge => {
                eprintln!("warning: a media file is larger than 100 MiB and is not uploaded")
            }
            MissingItem::Upload { staging_key, plan } => {
                match plan {
                    UploadPlan::Single { url } => put(c, &url, bytes.clone())?,
                    UploadPlan::Multipart {
                        part_bytes,
                        part_urls,
                        ..
                    } => {
                        for (i, url) in part_urls.iter().enumerate() {
                            let lo = i * part_bytes as usize;
                            let hi = (lo + part_bytes as usize).min(bytes.len());
                            put(c, url, bytes[lo..hi].to_vec())?;
                        }
                    }
                }
                staged.push((staging_key, h));
            }
        }
    }
    let mut n = 0;
    if !staged.is_empty() {
        let r: CommitResponse = post_cbor(
            c,
            &format!("{base}/v1/media/commit"),
            token,
            &CommitRequest {
                staging_keys: staged.iter().map(|(k, _)| k.clone()).collect(),
            },
        )?;
        for (k, res) in r.results {
            if res == inza_core::sync::media::CommitResult::Stored
                && let Some((_, h)) = staged.iter().find(|(x, _)| *x == k)
            {
                done.push(*h);
                n += 1;
            }
        }
    }
    for h in done {
        s.device_mut()
            .set_media(&h, MEDIA_UPLOADED)
            .map_err(|e| e.to_string())?;
    }
    Ok(n)
}

fn put(c: &reqwest::blocking::Client, url: &str, bytes: Vec<u8>) -> Res<()> {
    let r = c
        .put(url)
        .body(bytes)
        .send()
        .map_err(|e| format!("upload: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("upload: HTTP {}", r.status()));
    }
    Ok(())
}

/// `POST /v1/media/urls` body and response: CBOR `{0: [sha256, ...]}` →
/// `{0: [[sha256, url or null], ...]}`.
struct Urls(Vec<Hash>, Vec<(Hash, Option<String>)>);

impl Message for Urls {
    fn to_value(&self) -> Cbor {
        Cbor::Map(vec![(
            Cbor::Integer(0.into()),
            Cbor::Array(self.0.iter().map(|h| Cbor::Bytes(h.to_vec())).collect()),
        )])
    }

    fn from_value(v: Cbor) -> inza_core::sync::Result<Self> {
        let mut out = Vec::new();
        if let Cbor::Map(m) = v {
            for (_, items) in m {
                for it in cbor::as_array(items)? {
                    let mut a = cbor::as_array(it)?.into_iter();
                    let h = cbor::as_hash(a.next().unwrap_or(Cbor::Null))?;
                    let u = match a.next() {
                        Some(Cbor::Text(t)) => Some(t),
                        _ => None,
                    };
                    out.push((h, u));
                }
            }
        }
        Ok(Urls(Vec::new(), out))
    }
}

/// Downloads the blobs that live notes name and this device lacks.
fn download_media(
    base: &str,
    token: &str,
    c: &reqwest::blocking::Client,
    s: &mut Store,
) -> Res<usize> {
    let missing = s.missing_media().map_err(|e| e.to_string())?;
    let hashes: Vec<Hash> = missing.iter().filter_map(|h| unhex(h)).collect();
    let mut n = 0;
    for chunk in hashes.chunks(500) {
        let r: Urls = post_cbor(
            c,
            &format!("{base}/v1/media/urls"),
            token,
            &Urls(chunk.to_vec(), Vec::new()),
        )?;
        for (h, url) in r.1 {
            let Some(url) = url else { continue };
            let bytes = c
                .get(&url)
                .send()
                .and_then(|r| r.error_for_status())
                .and_then(|r| r.bytes())
                .map_err(|e| format!("download: {e}"))?;
            if sha256(&bytes) != h {
                return Err("a downloaded media file does not match its hash".into());
            }
            s.put_media(&bytes).map_err(|e| e.to_string())?;
            s.device_mut()
                .set_media(&h, MEDIA_UPLOADED)
                .map_err(|e| e.to_string())?;
            n += 1;
        }
    }
    Ok(n)
}

fn unhex(s: &str) -> Option<Hash> {
    if s.len() != 64 {
        return None;
    }
    let mut h = [0u8; 32];
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(h)
}
