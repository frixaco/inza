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
//! --json` does.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::app::AppState;
use crate::auth::Authed;
use crate::entry::EntryPoint;
use crate::ops::{CoreOps, OpError, Shared, Source};
use crate::tools;

/// The API entry point.
pub struct Api {
    pub shared: Arc<Shared>,
}

#[derive(Clone)]
struct ApiState {
    app: AppState,
    ops: CoreOps,
}

impl axum::extract::FromRef<ApiState> for crate::auth::AuthContext {
    fn from_ref(s: &ApiState) -> Self {
        s.app.auth().clone()
    }
}

impl EntryPoint for Api {
    fn name(&self) -> &'static str {
        "api"
    }

    fn routes(&self, state: AppState) -> Router {
        let st = ApiState { ops: CoreOps::new(state.clone(), self.shared.clone()), app: state };
        Router::new()
            .route("/v1/api/me", get(me))
            .route("/v1/api/tools", get(list_tools))
            .route("/v1/api/tools/{name}", post(call_tool))
            .route("/v1/api/ops/{op}", post(call_op))
            .route("/v1/api/help", get(help_index))
            .route("/v1/api/help/{topic}", get(help_topic))
            .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024))
            .with_state(st)
    }
}

fn err(e: OpError) -> Response {
    (e.status(), Json(e.to_json())).into_response()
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

async fn call_tool(State(st): State<ApiState>, Authed(c): Authed, Path(name): Path<String>, body: Option<Json<Value>>) -> Response {
    let args = body.map(|Json(v)| v).unwrap_or(Value::Null);
    match tools::call(&st.ops, &c.account, Source::Api, &name, args).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(e),
    }
}

/// Core operations that only make sense on a device (local media, FSRS
/// training on device data) or that bypass the API's rules.
const DEVICE_ONLY: &[&str] = &["missing_media", "optimize"];

async fn call_op(State(st): State<ApiState>, Authed(c): Authed, Path(op): Path<String>, headers: HeaderMap, body: Option<Json<Value>>) -> Response {
    if DEVICE_ONLY.contains(&op.as_str()) {
        return err(crate::ops::invalid(format!("`{op}` runs on devices only")));
    }
    if op == "undo" {
        let _g = st.ops.lock(&c.account).await;
        return match st.ops.undo(&c.account).await {
            Ok(v) => Json(v).into_response(),
            Err(e) => err(e),
        };
    }
    let args = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let key = headers.get("idempotency-key").and_then(|v| v.to_str().ok()).map(str::to_string);
    let _g = st.ops.lock(&c.account).await;
    if let Some(k) = &key {
        match st.ops.idempotent_result(&c.account, k).await {
            Ok(Some((tool, mut prev))) if tool == op => {
                prev["replayed"] = Value::Bool(true);
                return Json(prev).into_response();
            }
            Ok(Some((tool, _))) => {
                return err(crate::ops::invalid(format!("Idempotency-Key `{k}` was already used for `{tool}`")));
            }
            Ok(None) => {}
            Err(e) => return err(e),
        }
    }
    let op2 = op.clone();
    let r = st
        .ops
        .write(&c.account, Source::Api, &op, move |s| Ok(inza_core::api::call(s, &op2, &args)?))
        .await;
    match r {
        Ok((v, changes)) => {
            let out = json!({"result": v, "changes": changes});
            if let (Some(k), Some(_)) = (&key, &changes)
                && let Err(e) = st.ops.store_result(&c.account, k, &op, &out).await
            {
                return err(e);
            }
            Json(out).into_response()
        }
        Err(e) => err(e),
    }
}

async fn help_index(State(_): State<ApiState>) -> Response {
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
