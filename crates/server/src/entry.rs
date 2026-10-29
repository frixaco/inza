//! Entry points besides sync (ABOUT.md: "One Rust server with three entry
//! points: sync, the API for web and CLI, and MCP. All three call the same
//! core operations.").
//!
//! An entry point is a set of routes. It gets the [`AppState`], which gives
//! it everything that sync uses:
//!
//! - [`crate::auth::Authed`]: an extractor for the authenticated account
//!   (401 with `WWW-Authenticate` and the resource metadata URL otherwise).
//! - [`AppState::read`]: a `REPEATABLE READ` transaction on the server
//!   replica of one account.
//! - [`AppState::write`]: writes events as the server device (§3), with the
//!   same §6.1 checks and outcomes as device events, then wakes the
//!   account's live sockets and push targets.
//!
//! The MCP entry point serves its endpoint at [`crate::auth::MCP_PATH`];
//! its protected resource metadata is already served at
//! `/.well-known/oauth-protected-resource/mcp`.

use axum::Router;

use crate::app::AppState;

/// One entry point: the API for web and CLI, or MCP.
pub trait EntryPoint: Send + Sync + 'static {
    /// A short name for logs.
    fn name(&self) -> &'static str;
    /// The routes of this entry point, merged into the server's router.
    fn routes(&self, state: AppState) -> Router;
}

/// The entry points that the binary serves besides sync.
/// The API and MCP share one [`crate::ops::Shared`] (working store cache
/// and per-account write lock).
pub fn entry_points() -> Vec<Box<dyn EntryPoint>> {
    let shared = std::sync::Arc::new(crate::ops::Shared::default());
    vec![Box::new(crate::api::Api { shared: shared.clone() }), Box::new(crate::mcp::Mcp { shared })]
}
