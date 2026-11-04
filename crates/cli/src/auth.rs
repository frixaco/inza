//! `inza login` and `inza logout`, and the access token for sync.
//!
//! Sign-in (ABOUT.md, Auth): the server's protected resource metadata
//! (RFC 9728) names the issuer. With a device authorization endpoint in the
//! issuer's metadata, the CLI runs the device flow (RFC 8628) and keeps the
//! refresh token. The server's development issuer (local mode) has none; the
//! CLI asks it for a token directly. `--token` saves a given JWT.

use std::io::{BufRead, Read};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::Ctx;
use crate::error::{Error, Result};
use crate::net::{client, reason, retry_after_ms};
use crate::output::stderr_line;
use crate::profile::{Profile, Token, normalize_server};
use crate::text::{now_ms, printable};

/// The path of the server's development issuer (`DEV_ISSUER=1`).
const DEV_ISSUER_PATH: &str = "/dev-issuer";
/// Scopes asked for in the device flow; `offline_access` gives a refresh
/// token.
const SCOPES: &str = "openid profile offline_access";
/// A token this close to its expiry is refreshed first.
const EXPIRY_MARGIN_S: i64 = 60;
/// The largest answer to a sign-in request.
const ANSWER_LIMIT: u64 = 1 << 20;
/// The longest wait between two polls of the device flow.
const MAX_POLL_INTERVAL_S: u64 = 60;
/// The longest a device flow waits for the sign-in.
const MAX_CODE_LIFETIME_S: u64 = 3600;

pub fn login(
    cx: &mut Ctx,
    client_id: Option<String>,
    account: Option<String>,
    token: Option<String>,
) -> Result {
    let how = match token {
        Some(t) if t == "-" => Login::Token(token_from_stdin()?),
        Some(t) => Login::Token(t),
        None => Login::Discover { client_id, account },
    };
    let signed = sign_in(cx.profile()?, how)?;
    cx.out.emit(&signed, |_| {
        format!(
            "Signed in to {} as {}. Run `inza sync` to sync this device.",
            signed.server,
            printable(&signed.account)
        )
    });
    Ok(())
}

/// `--token -`: the first line of stdin. A token in the arguments is
/// visible to other users of the machine (`ps`).
fn token_from_stdin() -> Result<String> {
    let stdin = std::path::Path::new("<stdin>");
    let mut t = String::new();
    std::io::stdin()
        .lock()
        .take(ANSWER_LIMIT)
        .read_line(&mut t)
        .map_err(|e| Error::io(stdin, e))?;
    let t = t.trim();
    if t.is_empty() {
        return Err(Error::usage("--token -: stdin has no token"));
    }
    Ok(t.to_string())
}

pub fn logout(cx: &mut Ctx) -> Result {
    let p = cx.profile()?;
    // Not while a sync uses the sign-in: a refresh at its end would save
    // the token again. Then the saved settings are read again.
    let _lock = p.lock_sync()?;
    p.reload()?;
    // The account stays: the local store is still its replica, and
    // `inza login` accepts only this account again.
    p.cfg.token = None;
    p.save()?;
    cx.out.emit(&json!({ "signed_out": true }), |_| {
        "Signed out. The local store stays; `inza login` signs in to the same account again.".into()
    });
    Ok(())
}

fn now_s() -> i64 {
    now_ms() / 1000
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

/// Reads the JSON answer to a sign-in request. A non-2xx status is an
/// error with the server's message when it sent one; 401 is `auth`; 429
/// says how long to wait.
fn read_json<T: DeserializeOwned>(
    what: &str,
    r: reqwest::Result<reqwest::blocking::Response>,
) -> Result<T> {
    let (status, retry_after_ms, body) =
        answer(r).map_err(|e| Error::network(format!("{what}: {e}")))?;
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let wait = retry_after_ms.map_or(String::new(), |ms| {
            format!(" in {} s", ms.div_ceil(1000).max(1))
        });
        return Err(Error::network(format!(
            "{what}: the server asks to slow down (HTTP 429); try again{wait}"
        )));
    }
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

/// The status, `Retry-After`, and body of an answer to a sign-in request,
/// at most [`ANSWER_LIMIT`] bytes of it: a broken or hostile issuer must
/// not fill the memory.
fn answer(
    r: reqwest::Result<reqwest::blocking::Response>,
) -> std::result::Result<(reqwest::StatusCode, Option<u64>, Vec<u8>), String> {
    let r = r.map_err(|e| reason(&e))?;
    let status = r.status();
    let retry_after_ms = r
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(retry_after_ms);
    let mut body = Vec::new();
    r.take(ANSWER_LIMIT)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    Ok((status, retry_after_ms, body))
}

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

#[derive(Deserialize)]
struct Me {
    account: String,
}

/// How to sign in.
enum Login {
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
struct SignedIn {
    server: String,
    account: String,
}

/// Signs in and saves the sign-in in the profile.
fn sign_in(p: &mut Profile, how: Login) -> Result<SignedIn> {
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
        .map(|s| normalize_server(s).unwrap_or_else(|_| s.to_string()));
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
    let c = client();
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
    let me: Me = read_json(
        "checking the sign-in",
        c.get(format!("{server}/v1/api/me"))
            .bearer_auth(&token.access_token)
            .send(),
    )?;
    other(&me.account)?;
    p.save_sign_in(me.account.clone(), token)?;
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
    let prm: ResourceMetadata = read_json(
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
        stderr_line(format_args!(
            "Local mode: the server runs its development issuer. Signing in as `{sub}`."
        ));
        let t: TokenResponse = read_json(
            "the development issuer",
            c.post(format!("{issuer}/token"))
                .json(&json!({"sub": sub, "ttl_s": 30 * 24 * 3600}))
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
    let what = "reading the issuer's metadata";
    let oidc = read_json::<IssuerMetadata>(
        what,
        c.get(format!("{issuer}/.well-known/openid-configuration"))
            .send(),
    );
    if oidc.is_ok() {
        return oidc;
    }
    let (origin, path) = match issuer
        .find("://")
        .and_then(|i| issuer[i + 3..].find('/').map(|j| i + 3 + j))
    {
        Some(k) => issuer.split_at(k),
        None => (issuer, ""),
    };
    read_json(
        what,
        c.get(format!(
            "{origin}/.well-known/oauth-authorization-server{path}"
        ))
        .send(),
    )
    .or(oidc)
}

fn device_flow(
    c: &reqwest::blocking::Client,
    device_ep: &str,
    token_ep: &str,
    client_id: &str,
    resource: &str,
) -> Result<Token> {
    let d: DeviceAuthorization = read_json(
        "device authorization",
        c.post(device_ep)
            .form(&[
                ("client_id", client_id),
                ("scope", SCOPES),
                ("resource", resource),
            ])
            .send(),
    )?;
    // The issuer's text, without escape sequences.
    let code = printable(&d.user_code);
    match &d.verification_uri_complete {
        Some(u) => stderr_line(format_args!(
            "To sign in, open {}\nand check that it shows the code {code}.",
            printable(u)
        )),
        None => stderr_line(format_args!(
            "To sign in, open {}\nand enter the code {code}.",
            printable(&d.verification_uri)
        )),
    }
    let expired = || Error::auth("the sign-in code expired: run `inza login` again");
    // The issuer's numbers, within reason: a huge one must neither
    // overflow the deadline nor make the poll wait forever.
    let deadline = Instant::now() + Duration::from_secs(d.expires_in.min(MAX_CODE_LIFETIME_S));
    let mut interval = d.interval.unwrap_or(5).clamp(1, MAX_POLL_INTERVAL_S);
    loop {
        std::thread::sleep(Duration::from_secs(interval));
        if Instant::now() > deadline {
            return Err(expired());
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
        let (status, _, body) = match answer(r) {
            Ok(x) => x,
            Err(e) => {
                stderr_line(format_args!("sign-in: {}; trying again", printable(&e)));
                interval = (interval * 2).min(MAX_POLL_INTERVAL_S);
                continue;
            }
        };
        if status.is_server_error() {
            stderr_line(format_args!(
                "sign-in: the issuer answered HTTP {status}; trying again"
            ));
            interval = (interval * 2).min(MAX_POLL_INTERVAL_S);
            continue;
        }
        if status.is_success() {
            let t: TokenResponse = serde_json::from_slice(&body)
                .map_err(|e| Error::network(format!("sign-in: unexpected answer: {e}")))?;
            return Ok(token_from(t, None, Some(token_ep), Some(client_id)));
        }
        let e: OAuthError = serde_json::from_slice(&body)
            .map_err(|_| Error::network(format!("sign-in: the issuer answered HTTP {status}")))?;
        match e.error.as_str() {
            "authorization_pending" => {}
            "slow_down" => interval = (interval + 5).min(MAX_POLL_INTERVAL_S),
            "access_denied" => return Err(Error::auth("the sign-in was denied")),
            "expired_token" => return Err(expired()),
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
        expires_at: t.expires_in.map(|s| now_s().saturating_add(s)),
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
pub fn refresh(p: &mut Profile) -> Result<String> {
    let expired = || Error::auth("the sign-in expired: run `inza login`");
    let t = p.cfg.token.clone().ok_or_else(expired)?;
    let (Some(rt), Some(ep), Some(cid)) = (&t.refresh_token, &t.token_endpoint, &t.client_id)
    else {
        return Err(expired());
    };
    let r: TokenResponse = read_json(
        "refreshing the sign-in",
        client()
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
