//! inza-ffi: the coarse UniFFI API of the Inza core for iOS and Android.
//!
//! Values cross the boundary as JSON strings in the shapes of the core's
//! serde types (the card tree is `inza_render::Card`, the same JSON the
//! painters already decode). The app provides HTTP through
//! [`HttpTransport`]; the core does all sync encoding (SYNC §12).
//!
//! Every method of [`AccountStore`] is blocking; call it off the main
//! thread. One store per database file.

use std::sync::{Arc, Mutex, MutexGuard};

use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport as CoreHttp};
use inza_core::import::{self, PreparedImport};
use inza_core::render::Side;
use inza_core::{ExportOptions, ImportChoices, MediaSyncOptions, Store, StudyFilter, api};

uniffi::setup_scaffolding!();

/// Every error, with its kind (`not_found`, `invalid`, `deck`, `sync`,
/// ...), a message, and the full error as JSON (deck format problems list
/// each problem with its fix).
#[derive(Debug, uniffi::Error)]
pub enum InzaError {
    Failed {
        kind: String,
        message: String,
        json: String,
    },
}

impl std::fmt::Display for InzaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let InzaError::Failed { kind, message, .. } = self;
        write!(f, "{kind}: {message}")
    }
}

impl std::error::Error for InzaError {}

impl From<inza_core::Error> for InzaError {
    fn from(e: inza_core::Error) -> Self {
        let j = api::error_json(&e);
        InzaError::Failed {
            kind: j["kind"].as_str().unwrap_or("error").to_string(),
            message: e.to_string(),
            json: j.to_string(),
        }
    }
}

fn invalid(message: impl Into<String>) -> InzaError {
    let message = message.into();
    InzaError::Failed {
        kind: "invalid".into(),
        json: serde_json::json!({"kind": "invalid", "message": message}).to_string(),
        message,
    }
}

type R<T> = Result<T, InzaError>;

fn parse<T: serde::de::DeserializeOwned + Default>(json: &str) -> R<T> {
    if json.trim().is_empty() {
        return Ok(T::default());
    }
    serde_json::from_str(json).map_err(|e| invalid(format!("JSON argument: {e}")))
}

fn to_json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("core types serialize")
}

/// One HTTP reply from the app's HTTP stack.
#[derive(uniffi::Record)]
pub struct HttpReply {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// `Retry-After` in milliseconds, for 429.
    pub retry_after_ms: Option<u64>,
    /// Set when the server could not be reached (no reply at all).
    pub error: Option<String>,
}

/// The app's HTTP stack: one blocking request.
///
/// - `path` is a path on the sync server (`/v1/...`): the app adds the base
///   URL and the JWT.
/// - `path` is an absolute URL (starts with `https://` or `http://`): a
///   presigned media URL on the object store (SYNC §10). The app sends it
///   unchanged, with **no** base URL and **no** `Authorization` header.
///
/// `method` is `GET`, `POST`, or `PUT` (`PUT` only for absolute URLs: a
/// media upload, with no `Content-Type`). `content_type` is set for `POST`;
/// `range` is a `Range` header value for snapshot downloads. Any 2xx status
/// is success for an absolute URL; for the server, 200, 204 and 206 are.
///
/// Media transfers (absolute URLs only) call `request` from up to 6
/// threads at once, so the implementation must be thread-safe (URLSession
/// and OkHttp are). Server paths are never called concurrently.
#[uniffi::export(foreign)]
pub trait HttpTransport: Send + Sync {
    fn request(
        &self,
        method: String,
        path: String,
        content_type: Option<String>,
        range: Option<String>,
        body: Vec<u8>,
    ) -> HttpReply;
}

impl HttpReply {
    fn into_result(self) -> Result<HttpResponse, String> {
        if let Some(e) = self.error {
            return Err(e);
        }
        Ok(HttpResponse {
            status: self.status,
            content_type: self.content_type,
            body: self.body,
            retry_after_ms: self.retry_after_ms,
        })
    }
}

/// One HTTP request of a [`SyncJob`], with the rules of
/// [`HttpTransport::request`] (always a server path).
#[derive(uniffi::Record)]
pub struct HttpCall {
    pub method: String,
    pub path: String,
    pub content_type: Option<String>,
    pub range: Option<String>,
    pub body: Vec<u8>,
}

/// A sync in steps ([`AccountStore::sync_job`]).
#[derive(uniffi::Object)]
pub struct SyncJob {
    inner: Mutex<inza_core::http::SyncJob>,
}

struct Foreign(Arc<dyn HttpTransport>);

impl HttpClient for Foreign {
    fn request(&mut self, req: HttpRequest) -> Result<HttpResponse, String> {
        let r = self.0.request(
            req.method.to_string(),
            req.path,
            req.content_type.map(str::to_string),
            req.range,
            req.body,
        );
        r.into_result()
    }

    /// Media transfers in parallel, one thread each (at most 6, §10).
    fn request_many(&mut self, reqs: Vec<HttpRequest>) -> Vec<Result<HttpResponse, String>> {
        let mut reqs = reqs.into_iter();
        // The first callback runs alone. JNA before 5.18.1 computes a
        // Structure layout without a lock the first time it sees the class
        // (jna#1687); first callbacks on several threads at once could get
        // a wrong layout, and Rust then read an empty reply ("not enough
        // bytes remaining").
        let Some(first) = reqs.next() else {
            return Vec::new();
        };
        let mut out = vec![self.request(first)];
        std::thread::scope(|sc| {
            let handles: Vec<_> = reqs
                .map(|r| {
                    let mut f = Foreign(self.0.clone());
                    sc.spawn(move || f.request(r))
                })
                .collect();
            out.extend(handles.into_iter().map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("HTTP callback panicked".into()))
            }));
        });
        out
    }
}

/// What one sync did.
#[derive(uniffi::Record)]
pub struct SyncSummary {
    pub rounds: u32,
    /// Up to date with the server.
    pub done: bool,
    /// Retry later with backoff (the server does not know an event kind).
    pub backoff: bool,
    /// A pulled event needs a newer app: ask the learner to update.
    pub blocked: bool,
    pub snapshots: u32,
    pub repairs: u32,
    /// Events still waiting for the server.
    pub unacked: u32,
}

fn summary(s: &Store, r: &inza_core::sync::device::SyncReport) -> R<SyncSummary> {
    Ok(SyncSummary {
        rounds: r.rounds as u32,
        done: r.done,
        backoff: r.backoff,
        blocked: r.blocked,
        snapshots: r.snapshots as u32,
        repairs: r.repairs as u32,
        unacked: s.device().unacked().map_err(inza_core::Error::from)? as u32,
    })
}

/// A validated, hashed package, ready for preview and apply.
#[derive(uniffi::Object)]
pub struct PreparedPackage {
    inner: PreparedImport,
}

#[uniffi::export]
impl PreparedPackage {
    /// The package deck ID.
    pub fn deck_id(&self) -> String {
        self.inner.manifest.id.clone()
    }

    pub fn note_count(&self) -> u32 {
        self.inner.notes.len() as u32
    }
}

/// Prepare an import from a deck directory or a `.zip` file. Validation
/// problems come back as an error of kind `deck` with every problem.
/// Assets are not held in memory: `apply_import` streams them from the
/// files (and fails when one changed since).
#[uniffi::export]
pub fn prepare_import(path: String) -> R<Arc<PreparedPackage>> {
    Ok(Arc::new(PreparedPackage {
        inner: import::prepare_path(path)?,
    }))
}

/// Compares a typed answer with the expected one: `TypedComparison` JSON.
#[uniffi::export]
pub fn compare_typed(typed: String, expected: String) -> String {
    to_json(&inza_core::compare_typed(&typed, &expected))
}

/// Lays out MathML at a font size: `MathLayout` JSON (positioned glyphs of
/// [`math_font`], rules, and fallback text).
#[uniffi::export]
pub fn math_layout(mathml: String, font_size: f32) -> R<String> {
    let l = inza_math::layout(&mathml, font_size).map_err(|e| invalid(e.to_string()))?;
    Ok(to_json(&l))
}

/// The bundled OpenType MATH font that math glyph IDs refer to.
#[uniffi::export]
pub fn math_font() -> Vec<u8> {
    inza_math::font_data().to_vec()
}

/// One account replica on this device.
#[derive(uniffi::Object)]
pub struct AccountStore {
    store: Mutex<Store>,
}

impl AccountStore {
    fn lock(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[uniffi::export]
impl AccountStore {
    /// Opens (or creates) the account database at `path`.
    #[uniffi::constructor]
    pub fn open(path: String) -> R<Arc<Self>> {
        Ok(Arc::new(AccountStore {
            store: Mutex::new(Store::open_path(path)?),
        }))
    }

    /// Syncs with the server through the app's HTTP stack until up to date
    /// (usually one request, SYNC §8.2).
    pub fn sync(&self, http: Arc<dyn HttpTransport>) -> R<SyncSummary> {
        let mut s = self.lock();
        let mut t = CoreHttp::new(Foreign(http));
        let r = s.sync(&mut t)?;
        summary(&s, &r)
    }

    /// The sync of [`AccountStore::sync`] in steps, for an app that sends
    /// HTTP without blocking a thread: loop [`AccountStore::sync_next`]
    /// (the request to send, `None` when done) and
    /// [`AccountStore::sync_answer`] (its reply). Each step is short; other
    /// calls of the store may run between steps, but not
    /// [`AccountStore::live_request`] (one sync request in flight per
    /// device). Run one sync job at a time.
    pub fn sync_job(&self) -> Arc<SyncJob> {
        Arc::new(SyncJob {
            inner: Mutex::new(self.lock().sync_job()),
        })
    }

    /// The request of the next step of `job`, or `None` when it is done.
    pub fn sync_next(&self, job: Arc<SyncJob>) -> R<Option<HttpCall>> {
        let mut j = job.inner.lock().unwrap_or_else(|p| p.into_inner());
        Ok(j.next(&mut self.lock())?.map(|r| HttpCall {
            method: r.method.to_string(),
            path: r.path,
            content_type: r.content_type.map(str::to_string),
            range: r.range,
            body: r.body,
        }))
    }

    /// The reply to the request of the last [`AccountStore::sync_next`]
    /// (`error` set when the server could not be reached). Fails with kind
    /// `sync` when the request failed or the status is not 200, 204 or
    /// 206: the job ends, retry later with backoff.
    pub fn sync_answer(&self, job: Arc<SyncJob>, reply: HttpReply) -> R<()> {
        let mut j = job.inner.lock().unwrap_or_else(|p| p.into_inner());
        Ok(j.answer(&mut self.lock(), reply.into_result())?)
    }

    /// What `job` did so far.
    pub fn sync_report(&self, job: Arc<SyncJob>) -> R<SyncSummary> {
        let j = job.inner.lock().unwrap_or_else(|p| p.into_inner());
        summary(&self.lock(), j.report())
    }

    /// The next sync request as one live-channel message (SYNC §8.7, §12
    /// wire format): send it as a binary WebSocket message on
    /// `GET /v1/sync/live` (open the socket with the JWT; on close code
    /// 4001, open a new one with a new token). The socket starts pushing
    /// after the first message. Send the next request only after the reply
    /// to this one, or after [`AccountStore::sync`].
    pub fn live_request(&self) -> R<Vec<u8>> {
        Ok(self.lock().live_request()?)
    }

    /// Applies one binary message from the live socket: a reply to
    /// [`AccountStore::live_request`] or a push from the server. Returns
    /// `"done"` when it was applied and nothing is left; anything else
    /// (`"again"`, `"snapshot"`, `"reidentify"`, `"repair"`, `"backoff"`,
    /// `"blocked"`) means: run [`AccountStore::sync`] over HTTP. Refresh the
    /// UI after `"done"`.
    pub fn live_message(&self, bytes: Vec<u8>) -> R<String> {
        let next = self.lock().live_message(&bytes)?;
        Ok(inza_core::http::next_name(next).to_string())
    }

    /// Media sync (SYNC §10), after [`AccountStore::sync`]: uploads the
    /// local blobs that the server lacks, then downloads what
    /// `options_json` names: `MediaSyncOptions` JSON, `{"download":
    /// "none" | "due_soon" | "all"}` (empty: `none`). Use `due_soon` on
    /// Wi-Fi (cards due in the next 7 days), `none` otherwise. Returns
    /// `MediaSyncReport` JSON.
    pub fn sync_media(&self, http: Arc<dyn HttpTransport>, options_json: String) -> R<String> {
        let o: MediaSyncOptions = parse(&options_json)?;
        let mut c = Foreign(http);
        Ok(to_json(&self.lock().sync_media(&mut c, &o)?))
    }

    /// One media blob on demand (a card shows a placeholder): the local
    /// bytes, else a download checked against the SHA-256. `None` while the
    /// server has no copy yet.
    pub fn fetch_media(&self, http: Arc<dyn HttpTransport>, sha256: String) -> R<Option<Vec<u8>>> {
        let mut c = Foreign(http);
        Ok(self.lock().fetch_media(&mut c, &sha256)?)
    }

    /// Local media counts: `MediaStatus` JSON (`local`, `pending_upload`,
    /// `missing`, `missing_due_soon`).
    pub fn media_status(&self) -> R<String> {
        Ok(to_json(&self.lock().media_status()?))
    }

    /// The study queue (`StudyQueue` JSON) for a `StudyFilter` JSON
    /// (`{"decks": [...], "tags": [...]}`, empty for everything).
    pub fn study_queue(&self, filter_json: String) -> R<String> {
        let f: StudyFilter = parse(&filter_json)?;
        Ok(to_json(&self.lock().queue(&f)?))
    }

    /// The study queue and the card to show now from it (`StudyNext`
    /// JSON: `queue`, `next`), with one queue build.
    pub fn study_next(&self, filter_json: String) -> R<String> {
        let f: StudyFilter = parse(&filter_json)?;
        Ok(to_json(&self.lock().study_next(&f)?))
    }

    /// Renders one side of a card: `ShownCard` JSON, whose `card` is the
    /// card tree.
    pub fn render_card(&self, card_id: String, back: bool) -> R<String> {
        let side = if back { Side::Back } else { Side::Front };
        Ok(to_json(&self.lock().show_card(&card_id, side)?))
    }

    /// The schedule each grade would give (`AllAnswers` JSON), for the
    /// intervals on the buttons.
    pub fn preview_answers(&self, card_id: String) -> R<String> {
        Ok(to_json(&self.lock().preview_answers(&card_id)?))
    }

    /// Answers a card (grade 1 Again … 4 Easy): `AnswerResult` JSON with
    /// the next card and counts.
    pub fn answer(
        &self,
        card_id: String,
        grade: u8,
        duration_ms: u32,
        filter_json: String,
    ) -> R<String> {
        let g = inza_core::sched::Grade::from_number(grade as u32)
            .ok_or_else(|| invalid(format!("grade must be 1 (Again) to 4 (Easy), not {grade}")))?;
        let f: StudyFilter = parse(&filter_json)?;
        Ok(to_json(&self.lock().answer(
            &card_id,
            g,
            duration_ms,
            &f,
        )?))
    }

    /// Undoes this store's own last operation; returns its label. Fails
    /// with kind `undo_blocked` when another program changed the store
    /// after it (nothing changes), `nothing_to_undo` when this store has
    /// none. `call("own_undo_label")` gives the label it would undo.
    pub fn undo_own(&self) -> R<String> {
        Ok(self.lock().undo_own()?)
    }

    /// What an import would do (`ImportPreview` JSON) under `ImportChoices`
    /// JSON (empty: the defaults).
    pub fn preview_import(&self, package: Arc<PreparedPackage>, choices_json: String) -> R<String> {
        let c: ImportChoices = parse(&choices_json)?;
        Ok(to_json(&self.lock().preview_import(&package.inner, &c)?))
    }

    /// Applies an import in one transaction: `ImportReport` JSON.
    pub fn apply_import(&self, package: Arc<PreparedPackage>, choices_json: String) -> R<String> {
        let c: ImportChoices = parse(&choices_json)?;
        Ok(to_json(&self.lock().apply_import(&package.inner, &c)?))
    }

    /// Exports a deck as a ZIP package into the file at `path` (created or
    /// replaced), streaming media from the store: a large deck is never
    /// whole in memory. Write to a temporary path and move it, so a failure
    /// leaves no cut ZIP. Returns the number of files in the package.
    pub fn export_zip_file(&self, deck_id: String, include_personal: bool, path: String) -> R<u32> {
        let io = |e| inza_core::Error::Io(e);
        let mut w = std::io::BufWriter::new(std::fs::File::create(&path).map_err(io)?);
        let n = self
            .lock()
            .export_zip_to(&deck_id, &ExportOptions { include_personal }, &mut w)?;
        std::io::Write::flush(&mut w).map_err(io)?;
        w.get_ref().sync_all().map_err(io)?;
        Ok(n as u32)
    }

    /// A media blob by SHA-256, if this device has it.
    pub fn get_media(&self, sha256: String) -> R<Option<Vec<u8>>> {
        Ok(self.lock().get_media(&sha256)?)
    }

    /// Any other operation of the core, by name, with JSON arguments
    /// (see `inza_core::api`).
    pub fn call(&self, op: String, args_json: String) -> R<String> {
        Ok(api::call_json(&mut self.lock(), &op, &args_json)?)
    }
}
