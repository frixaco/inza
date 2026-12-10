//! The web app's static files (ABOUT.md, Clients: "Static files served by
//! the Rust server"), from `WEB_DIR`: the client build of `apps/web`.
//!
//! - `/assets/…`: the build's files, with a content hash in the name (the
//!   app's scripts, styles, fonts, and the core as WASM). Cached for a
//!   year, `immutable`. A missing file is 404, not the app shell.
//! - Every other path: the file of that name (`index.html`, `sw.js`, …),
//!   else `index.html`, so client routes such as `/study` load directly.
//!   `no-cache`: the browser checks with the server on every load, so a
//!   new build is picked up at once.
//! - Every response is gzip or brotli when the client accepts it.

use std::path::Path;

use axum::Router;
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, Response};
use tower_http::compression::{CompressionLayer, CompressionLevel};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

/// The routes of the web app in `dir`.
pub fn routes(dir: &Path) -> Router {
    let assets = ServeDir::new(dir.join("assets"));
    let app = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
    Router::new()
        .nest_service("/assets", assets)
        .layer(cache_control("public, max-age=31536000, immutable"))
        .fallback_service(app)
        .layer(cache_control("no-cache"))
        // Level 5: brotli's best level spends seconds of CPU on a WASM file
        // of a few MiB, for each response; level 5 is fast and gets most of
        // the gain.
        .layer(CompressionLayer::new().quality(CompressionLevel::Precise(5)))
}

/// Sets `Cache-Control` on successful responses that have none yet.
fn cache_control<B>(
    value: &'static str,
) -> SetResponseHeaderLayer<impl Fn(&Response<B>) -> Option<HeaderValue> + Clone> {
    SetResponseHeaderLayer::if_not_present(CACHE_CONTROL, move |r: &Response<B>| {
        r.status()
            .is_success()
            .then(|| HeaderValue::from_static(value))
    })
}
