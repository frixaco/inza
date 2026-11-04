//! The API entry point for web and CLI (ABOUT.md, Server and agent
//! access): JSON account operations under `/v1/api`, with the same auth
//! guard as sync and the same core operations and rules as MCP.
//!
//! | Route | Use |
//! |---|---|
//! | `GET /v1/api/me` | The account ID of the token. |
//! | `GET /v1/api/tools` | The operations of [`crate::tools`]: name, title, description, JSON Schema, `write`. |
//! | `POST /v1/api/tools/{name}` | Runs one operation. Body: JSON arguments (writes need `idempotency_key`). |
//! | `POST /v1/api/ops/{op}` | Runs one inza-core operation (`inza_core::api` op table) on the server replica. Writes are recorded in the undo log; the `Idempotency-Key` header makes a write idempotent. |
//! | `GET /v1/api/help[/{topic}]` | The deck format rules (`inza help`). |
//!
//! Errors are JSON `{kind, message, problems?, text?}` with 4xx/5xx status;
//! deck format errors carry the validator's problems, as `inza deck check
//! --json` does. Errors from outside the handlers (no or a bad token, an
//! unknown route or method, a body over the limit) have the same form
//! ([`json_errors`]), and keep their headers (`WWW-Authenticate`).

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::http::header::RETRY_AFTER;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use inza_sync::server::ServerError;
use serde_json::{Value, json};

use crate::auth::Authed;
use crate::ops::{CoreOps, OpError, Source};
use crate::tools;

/// The largest API and MCP request body: packages with media in base64.
pub const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

pub const MIB: usize = 1024 * 1024;

/// The default of [`Config::large_body_budget`](crate::config::Config):
/// four bodies of the largest size at once.
pub const LARGE_BODY_BUDGET: usize = 4 * MAX_BODY_BYTES;

/// The large body budget of the API and MCP: one permit per MiB.
pub struct BodyBudget {
    permits: tokio::sync::Semaphore,
    total: usize,
}

impl BodyBudget {
    pub fn new(bytes: usize) -> BodyBudget {
        let total = bytes.div_ceil(MIB).max(1);
        BodyBudget {
            permits: tokio::sync::Semaphore::new(total),
            total,
        }
    }

    /// The whole budget, in bytes.
    pub fn bytes(&self) -> usize {
        self.total * MIB
    }

    /// Waits for a share of `bytes` (at most the whole budget), held until
    /// the permit drops.
    pub async fn share(&self, bytes: usize) -> Option<tokio::sync::SemaphorePermit<'_>> {
        let n = bytes.div_ceil(MIB).min(self.total) as u32;
        self.permits.acquire_many(n).await.ok()
    }
}

/// API and MCP requests with a body over 1 MiB (packages with media) take
/// a share of the large body budget, one permit per MiB of body, while they
/// run. Handling one costs several times its size: the JSON, the decoded
/// media, the package, the working store; a body of 64 MiB, about 450 MiB.
/// Without the budget, a few such requests at once could take all the
/// server's memory, and the server would stop for every account. A request
/// over the budget waits; smaller requests never wait.
///
/// The body is read first, so a slow upload does not hold a share. A body
/// over [`MAX_BODY_BYTES`] by its `Content-Length` is left to the body limit
/// of the route. A body without a length (chunked) is read up to the limit
/// and then takes the share of its size.
pub async fn large_bodies(
    axum::extract::State(budget): axum::extract::State<std::sync::Arc<BodyBudget>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let len = req
        .headers()
        .get(axum::http::header::CONTENT_LENGTH)
        .map(|v| v.to_str().ok().and_then(|v| v.parse::<usize>().ok()));
    match len {
        Some(Some(n)) if n <= MIB || n > MAX_BODY_BYTES => return next.run(req).await,
        // No body: nothing to read.
        None if req.method() == axum::http::Method::GET => return next.run(req).await,
        _ => {}
    }
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            let over = std::error::Error::source(&e)
                .is_some_and(|s| s.is::<http_body_util::LengthLimitError>());
            let status = if over {
                axum::http::StatusCode::PAYLOAD_TOO_LARGE
            } else {
                axum::http::StatusCode::BAD_REQUEST
            };
            return (status, format!("the body could not be read: {e}")).into_response();
        }
    };
    let _share = match bytes.len() > MIB {
        true => budget.share(bytes.len()).await,
        false => None,
    };
    next.run(axum::extract::Request::from_parts(
        parts,
        axum::body::Body::from(bytes),
    ))
    .await
}

/// The API routes.
pub fn routes(ops: CoreOps) -> Router {
    let budget = ops.state().large_bodies().clone();
    Router::new()
        .route("/v1/api/me", get(me))
        .route("/v1/api/tools", get(list_tools))
        .route("/v1/api/tools/{name}", post(call_tool))
        .route("/v1/api/ops/{op}", post(call_op))
        .route("/v1/api/help", get(help_index))
        .route("/v1/api/help/{topic}", get(help_topic))
        .route(
            "/v1/api/{*rest}",
            axum::routing::any(|| async { axum::http::StatusCode::NOT_FOUND }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(axum::middleware::from_fn_with_state(budget, large_bodies))
        .layer(axum::middleware::map_response(json_errors))
        .with_state(ops)
}

/// Gives an error response that is not JSON the JSON form of the API
/// errors: `{kind, message}`, with the original text as the message.
async fn json_errors(r: Response) -> Response {
    use axum::http::StatusCode;
    let status = r.status();
    let is_json = r
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.starts_with("application/json"));
    if !(status.is_client_error() || status.is_server_error()) || is_json {
        return r;
    }
    let kind = match status {
        StatusCode::UNAUTHORIZED => "unauthorized",
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
        StatusCode::PAYLOAD_TOO_LARGE => "too_large",
        StatusCode::TOO_MANY_REQUESTS => "rate_limited",
        StatusCode::SERVICE_UNAVAILABLE => "unavailable",
        s if s.is_server_error() => "internal",
        _ => "invalid",
    };
    let (mut parts, body) = r.into_parts();
    let text = axum::body::to_bytes(body, 64 * 1024)
        .await
        .unwrap_or_default();
    let text = String::from_utf8_lossy(&text).trim().to_string();
    let message = if text.is_empty() {
        status.canonical_reason().unwrap_or("error").to_lowercase()
    } else {
        text
    };
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    parts.headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    let body = json!({"kind": kind, "message": message}).to_string();
    Response::from_parts(parts, axum::body::Body::from(body))
}

impl axum::extract::FromRef<CoreOps> for crate::auth::AuthContext {
    fn from_ref(ops: &CoreOps) -> Self {
        ops.state().auth().clone()
    }
}

fn err(e: OpError) -> Response {
    let mut r = (e.status(), Json(e.to_json())).into_response();
    if let OpError::Server(ServerError::TooManyRequests { retry_after_ms }) = e {
        let secs = retry_after_ms.div_ceil(1000).max(1);
        r.headers_mut().insert(RETRY_AFTER, secs.into());
    }
    r
}

/// The JSON arguments of a call; an empty body is `empty`. A body that is
/// not JSON is an error in the JSON form of every API error.
#[allow(clippy::result_large_err)]
fn args(body: &[u8], empty: Value) -> Result<Value, Response> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(empty);
    }
    serde_json::from_slice(body)
        .map_err(|e| err(crate::ops::invalid(format!("the body is not JSON: {e}"))))
}

async fn me(Authed(c): Authed) -> Json<Value> {
    Json(json!({"account": c.account.0, "scopes": c.scopes, "expires_at": c.exp}))
}

async fn list_tools(Authed(_): Authed) -> Json<Value> {
    let v: Vec<Value> = tools::tools()
        .into_iter()
        .map(|t| json!({"name": t.name, "title": t.title, "description": t.description, "write": t.write, "destructive": t.destructive, "input_schema": t.schema}))
        .collect();
    Json(Value::Array(v))
}

async fn call_tool(
    State(ops): State<CoreOps>,
    Authed(c): Authed,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    let args = match args(&body, Value::Null) {
        Ok(a) => a,
        Err(r) => return r,
    };
    match tools::call(&ops, &c.account, Source::Api, &name, args).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(e),
    }
}

/// Core operations that only make sense on a device: local media, and
/// FSRS training, which runs on devices (ABOUT.md, Rust core).
const DEVICE_ONLY: &[&str] = &["missing_media", "optimize"];

async fn call_op(
    State(ops): State<CoreOps>,
    Authed(c): Authed,
    Path(op): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(e) = ops.state().check_rate(&c.account) {
        return err(e.into());
    }
    if DEVICE_ONLY.contains(&op.as_str()) {
        return err(crate::ops::invalid(format!("`{op}` runs on devices only")));
    }
    let args = match args(&body, json!({})) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let (o, account, op2) = (ops.clone(), c.account.clone(), op.clone());
    let run = async move {
        let (ops, op) = (o, op2);
        // The server's undo log, not the working store's (it is new for
        // every call).
        if op == "undo" {
            return ops.undo(&account, Source::Api).await;
        }
        let op2 = op.clone();
        ops.write(&account, Source::Api, &op, move |s| {
            Ok(inza_core::api::call(s, &op2, &args)?)
        })
        .await
    };
    match ops.once(&c.account, key.as_deref(), &op, run).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(e),
    }
}

async fn help_index() -> Response {
    match tools::format_help(None) {
        Ok(t) => t.into_response(),
        Err(e) => err(e),
    }
}

async fn help_topic(Path(topic): Path<String>) -> Response {
    match tools::format_help(Some(&topic)) {
        Ok(t) => t.into_response(),
        Err(e) => err(e),
    }
}
