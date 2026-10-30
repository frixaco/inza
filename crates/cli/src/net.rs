//! HTTP to the server and its issuer: one client setup, errors without
//! reqwest's noise, answers with a size cap, and the HTTP stack that the
//! core's sync transport runs on.

use std::io::Read;
use std::time::Duration;

use inza_core::http::{HttpClient, HttpRequest, HttpResponse};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::error::{Error, Result};

/// A whole request to the server: a sync batch or snapshot range is at
/// most a few MiB, so a server that answers nothing for this long is
/// down or stuck.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// A whole media transfer (up to 100 MiB, SYNC_DESIGN §10).
const MEDIA_TIMEOUT: Duration = Duration::from_secs(600);

/// The largest answer to a sign-in request.
const SIGN_IN_LIMIT: u64 = 1 << 20;
/// The largest answer to a sync request (§8.6 allows a few MiB).
const ANSWER_LIMIT: u64 = 64 << 20;
/// The largest media file, with room for a response's framing.
const MEDIA_LIMIT: u64 = 101 << 20;

pub fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(REQUEST_TIMEOUT)
        .user_agent(concat!("inza-cli/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("the TLS backend initializes")
}

/// A reqwest error with its causes ("connection refused"), without the
/// URL that reqwest repeats.
pub fn reason(e: &reqwest::Error) -> String {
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

/// An OAuth error response (RFC 6749 §5.2), or the server's `{message}`.
#[derive(Deserialize)]
pub struct OAuthError {
    #[serde(default, alias = "message")]
    pub error: String,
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
/// error with the server's message when it sent one; 401 is `auth`.
pub fn read_json<T: DeserializeOwned>(
    what: &str,
    r: reqwest::Result<reqwest::blocking::Response>,
) -> Result<T> {
    let r = r.map_err(|e| Error::network(format!("{what}: {}", reason(&e))))?;
    let status = r.status();
    let mut body = Vec::new();
    r.take(SIGN_IN_LIMIT)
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

/// The HTTP stack of the sync transport: requests to the server carry the
/// access token; requests to presigned object-store URLs do not.
#[derive(Clone)]
pub struct Http {
    pub base: String,
    pub token: String,
    pub client: reqwest::blocking::Client,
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
        b = if absolute {
            b.timeout(MEDIA_TIMEOUT)
        } else {
            b.bearer_auth(&self.token)
        };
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
        // A broken or hostile server must not fill the memory.
        let limit = if absolute { MEDIA_LIMIT } else { ANSWER_LIMIT };
        let mut body = Vec::new();
        r.take(limit + 1)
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

#[cfg(test)]
mod tests {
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
