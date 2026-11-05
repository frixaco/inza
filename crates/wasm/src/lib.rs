//! inza-wasm: the coarse wasm-bindgen API of the Inza core for the web app.
//!
//! The same operations as `inza-ffi`, for a dedicated worker that owns the
//! account database in OPFS (`inza_sync::device::opfs`, SYNC §9.4, §9.8).
//! Values cross as JSON strings in the shapes of the core's serde types;
//! errors are thrown as `Error` objects whose `message` is the error JSON
//! (`{kind, message, problems?}`).
//!
//! Sync: `sync(request)` takes a JavaScript function
//! `request(method, path, contentType | null, range | null, body:
//! Uint8Array) -> {status, contentType, body: Uint8Array, retryAfterMs?}`
//! that runs synchronously and throws when the network fails. In a
//! dedicated worker a synchronous `XMLHttpRequest` with
//! `responseType = "arraybuffer"` does this.
//!
//! `path` is either a server path (`/v1/...`: prefix the server URL, add
//! the JWT) or an absolute URL (starts with `https://` or `http://`): a
//! presigned media URL on the object store (SYNC §10). Send an absolute URL
//! unchanged with no `Authorization` header. `method` is `GET`, `POST`, or
//! `PUT` (absolute URLs only, media upload, no `Content-Type`). The object
//! store must allow the app origin in its CORS rules for `GET` and `PUT`.
//! The calls are sequential (one worker thread).
//!
//! `syncJob()` runs the same sync in steps with no synchronous request:
//! the worker sends the request of `syncNext(job)` with `fetch` and passes
//! the result to `syncAnswer(job, result)`, so a snapshot, repair or new
//! device ID never blocks the worker for one long request.
//!
//! Media (SYNC §10): `mediaSync(options)` and `mediaFetch(sha256)` work in
//! steps with no synchronous request: they return a `MediaJob`, and the
//! worker sends the requests of `mediaNext(job)` with `fetch` and passes
//! the results to `mediaAnswer(job, results)`. A slow object store then
//! holds up only that job, not the other calls of the worker.
//!
//! Only `wasm32-unknown-unknown` has the API; other targets build an empty
//! crate.

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod web;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub use web::*;
