//! The remote MCP entry point (ABOUT.md, Server and agent access): `rmcp`
//! over the streamable HTTP transport at [`MCP_PATH`], behind the auth
//! guard. The tools are the account operations of [`crate::tools`]; the
//! read-only resource `inza://format-rules` returns the deck format rules
//! (DECK_DESIGN §11 Authoring help), and `inza://format-rules/{topic}` one
//! topic.
//!
//! Authorization follows the MCP authorization spec: a request without a
//! valid token gets HTTP 401 with `WWW-Authenticate: Bearer
//! resource_metadata="…/.well-known/oauth-protected-resource/mcp"`, which
//! names the authorization server (the OIDC issuer). The token's `aud` must
//! be one of the configured audiences (set `AUDIENCE` to include
//! `$PUBLIC_URL/mcp` for resource-bound tokens).

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::header::WWW_AUTHENTICATE;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListResourcesResult,
    ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams, Resource, ReadResourceResponse,
    ReadResourceResult, ResourceContents, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;

use crate::app::AppState;
use crate::auth::{AuthContext, AuthError, Claims, MCP_PATH, PRM_PATH};
use crate::entry::EntryPoint;
use crate::ops::{CoreOps, Shared, Source};
use crate::tools;

pub const RULES_URI: &str = "inza://format-rules";

const INSTRUCTIONS: &str = "Inza: spaced repetition. These tools read and change the connected account's decks, notes, cards, tags, settings, and review history; every change syncs to all of the user's devices.\n\
- Notes use the Open Deck format; read the resource inza://format-rules (or call format_help) before writing notes.\n\
- Every write takes an idempotency_key: retrying with the same key returns the first result and changes nothing.\n\
- Every write is in the undo log; `undo` reverts the newest change.\n\
- delete_review_history needs a dry run first, then the returned confirm token.";

/// The MCP entry point.
pub struct Mcp {
    pub shared: Arc<Shared>,
}

impl EntryPoint for Mcp {
    fn name(&self) -> &'static str {
        "mcp"
    }

    fn routes(&self, state: AppState) -> Router {
        let ops = CoreOps::new(state.clone(), self.shared.clone());
        let mut hosts: Vec<String> = vec!["localhost".into(), "127.0.0.1".into(), "::1".into()];
        if let Some(h) = host_of(&state.auth().public_url) {
            hosts.push(h);
        }
        let config = StreamableHttpServerConfig::default().with_json_response(true).with_allowed_hosts(hosts);
        let service: StreamableHttpService<InzaMcp, LocalSessionManager> =
            StreamableHttpService::new(move || Ok(InzaMcp { ops: ops.clone() }), Default::default(), config);
        Router::new()
            .nest_service(MCP_PATH, service)
            .layer(axum::middleware::from_fn_with_state(state.auth().clone(), guard))
    }
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split('/').next()?;
    let host = authority.rsplit_once(':').map_or(authority, |(h, _)| h);
    (!host.is_empty()).then(|| host.to_string())
}

/// The auth guard for MCP: verifies the bearer token and puts the
/// [`Claims`] into the request extensions for the tool handlers.
async fn guard(State(ctx): State<AuthContext>, mut req: Request, next: Next) -> Response {
    let metadata = format!("{}{PRM_PATH}{MCP_PATH}", ctx.public_url);
    let challenge = |err: Option<&str>| {
        let mut v = format!("Bearer resource_metadata=\"{metadata}\"");
        if let Some(e) = err {
            v.push_str(&format!(", error=\"invalid_token\", error_description=\"{}\"", e.replace(['"', '\\'], "'")));
        }
        let mut r = (StatusCode::UNAUTHORIZED, "invalid or missing access token").into_response();
        if let Ok(h) = HeaderValue::from_str(&v) {
            r.headers_mut().insert(WWW_AUTHENTICATE, h);
        }
        r
    };
    let Some(token) = AuthContext::token(req.headers(), None) else {
        return challenge(None);
    };
    match ctx.verifier.verify(&token).await {
        Ok(c) => {
            req.extensions_mut().insert(c);
            next.run(req).await
        }
        Err(AuthError::Invalid(e)) => challenge(Some(&e)),
        Err(e @ AuthError::Unavailable(_)) => ctx.unauthorized(&e),
    }
}

/// One MCP session's handler.
#[derive(Clone)]
pub struct InzaMcp {
    ops: CoreOps,
}

fn claims(ctx: &RequestContext<RoleServer>) -> Result<Claims, ErrorData> {
    ctx.extensions
        .get::<axum::http::request::Parts>()
        .and_then(|p| p.extensions.get::<Claims>())
        .cloned()
        .ok_or_else(|| ErrorData::invalid_request("not authenticated", None))
}

/// The MCP tool list (also used by tests).
pub fn mcp_tools() -> Vec<Tool> {
    tools::tools()
        .into_iter()
        .map(|t| {
            let schema = match t.schema {
                Value::Object(m) => m,
                _ => Default::default(),
            };
            let ann = ToolAnnotations::with_title(t.title)
                .read_only(!t.write)
                .destructive(t.destructive)
                .idempotent(true)
                .open_world(false);
            Tool::new(t.name, t.description, Arc::new(schema)).with_title(t.title).annotate(ann)
        })
        .collect()
}

fn text_resource(uri: &str, text: String) -> ReadResourceResult {
    ReadResourceResult::new(vec![ResourceContents::text(text, uri).with_mime_type("text/markdown")])
}

impl ServerHandler for InzaMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
            .with_server_info(Implementation::new("inza", env!("CARGO_PKG_VERSION")).with_title("Inza"))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(mcp_tools()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        mcp_tools().into_iter().find(|t| t.name == name)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let c = claims(&context)?;
        if !tools::tools().iter().any(|t| t.name == request.name) {
            return Err(ErrorData::invalid_params(format!("unknown tool `{}`", request.name), None));
        }
        let args = request.arguments.map(Value::Object).unwrap_or(Value::Null);
        let r = tools::call(&self.ops, &c.account, Source::Mcp, &request.name, args).await;
        Ok(match r {
            Ok(v) => {
                let text = match v.get("text").and_then(Value::as_str) {
                    Some(t) if request.name == "format_help" => t.to_string(),
                    _ => serde_json::to_string_pretty(&v).unwrap_or_default(),
                };
                let mut res = CallToolResult::success(vec![ContentBlock::text(text)]);
                if v.is_object() {
                    res.structured_content = Some(v);
                }
                res
            }
            Err(e) => {
                let j = e.to_json();
                // Deck format problems: the same text as `inza deck check`,
                // then the JSON report.
                let mut text = j.get("text").and_then(Value::as_str).map(|t| format!("{t}\n\n")).unwrap_or_default();
                text.push_str(&serde_json::to_string_pretty(&j).unwrap_or_default());
                let mut res = CallToolResult::error(vec![ContentBlock::text(text)]);
                res.structured_content = Some(j);
                res
            }
        }
        .into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let mut v = vec![
            Resource::new(RULES_URI, "format-rules")
                .with_title("Open Deck format rules")
                .with_description("Every rule of the deck format with examples (DECK_DESIGN.md). Read before writing notes.")
                .with_mime_type("text/markdown"),
        ];
        for t in inza_core::deck::help_topics() {
            v.push(
                Resource::new(format!("{RULES_URI}/{}", t.name), format!("format-rules/{}", t.name))
                    .with_description(t.summary)
                    .with_mime_type("text/markdown"),
            );
        }
        Ok(ListResourcesResult::with_all_items(v))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        claims(&context)?;
        let uri = request.uri.as_str();
        if uri == RULES_URI {
            return Ok(text_resource(uri, tools::format_rules()).into());
        }
        if let Some(topic) = uri.strip_prefix(&format!("{RULES_URI}/"))
            && let Some(t) = inza_core::deck::help_topic(topic)
        {
            return Ok(text_resource(uri, t.text.to_string()).into());
        }
        Err(ErrorData::resource_not_found(format!("no resource {uri}"), None))
    }
}
