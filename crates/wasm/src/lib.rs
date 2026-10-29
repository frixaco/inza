//! inza-wasm: the coarse wasm-bindgen API of the Inza core for the web app.
//!
//! The same operations as `inza-ffi`, for a dedicated worker that owns the
//! account database in OPFS (`inza_sync::device::opfs`, SYNC §9.4, §9.8).
//! Values cross as JSON strings in the shapes of the core's serde types;
//! errors are thrown as `Error` objects whose `message` is the error JSON
//! (`{kind, message, problems?}`).
//!
//! Sync: `sync(post)` takes a JavaScript function
//! `post(path, contentType, body: Uint8Array) -> {status, contentType,
//! body: Uint8Array, retryAfterMs?}` that runs synchronously. In a
//! dedicated worker a synchronous `XMLHttpRequest` with
//! `responseType = "arraybuffer"` does this.
//!
//! Only `wasm32-unknown-unknown` has the API; other targets build an empty
//! crate.

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod web;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub use web::*;
