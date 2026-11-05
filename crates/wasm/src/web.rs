use inza_core::http::{self, HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::import::{self, PreparedImport};
use inza_core::media::MediaSync;
use inza_core::render::Side;
use inza_core::{ExportOptions, ImportChoices, MediaSyncOptions, Store, StudyFilter, api};
use inza_sync::device::Env;
use js_sys::{Function, Object, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;

/// `Date.now()` and `crypto.getRandomValues()`.
struct JsEnv;

impl Env for JsEnv {
    fn now_ms(&mut self) -> i64 {
        js_sys::Date::now() as i64
    }

    fn random_u64(&mut self) -> u64 {
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).expect("crypto.getRandomValues");
        u64::from_le_bytes(b)
    }
}

fn err(e: inza_core::Error) -> JsValue {
    js_sys::Error::new(&api::error_json(&e).to_string()).into()
}

fn invalid(m: impl Into<String>) -> JsValue {
    err(inza_core::Error::Invalid(m.into()))
}

type R<T> = Result<T, JsValue>;

fn parse<T: serde::de::DeserializeOwned + Default>(json: &str) -> R<T> {
    if json.trim().is_empty() {
        return Ok(T::default());
    }
    serde_json::from_str(json).map_err(|e| invalid(format!("JSON argument: {e}")))
}

fn to_json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("core types serialize")
}

struct JsHttp(Function);

impl HttpClient for JsHttp {
    fn request(&mut self, req: HttpRequest) -> Result<HttpResponse, String> {
        let opt = |v: Option<&str>| v.map(JsValue::from_str).unwrap_or(JsValue::NULL);
        let args = js_sys::Array::of5(
            &JsValue::from_str(req.method),
            &JsValue::from_str(&req.path),
            &opt(req.content_type),
            &opt(req.range.as_deref()),
            &Uint8Array::from(req.body.as_slice()),
        );
        let r = self
            .0
            .apply(&JsValue::NULL, &args)
            .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))?;
        response(&r)
    }
}

/// `{status, contentType, body, retryAfterMs?}` as an `HttpResponse`.
fn response(r: &JsValue) -> Result<HttpResponse, String> {
    let get = |k: &str| Reflect::get(r, &JsValue::from_str(k)).unwrap_or(JsValue::UNDEFINED);
    let status = get("status")
        .as_f64()
        .ok_or("request() result needs `status`")? as u16;
    let content_type = get("contentType").as_string().unwrap_or_default();
    let body = get("body");
    let body = if body.is_undefined() || body.is_null() {
        Vec::new()
    } else {
        Uint8Array::new(&body).to_vec()
    };
    let retry_after_ms = get("retryAfterMs").as_f64().map(|v| v as u64);
    Ok(HttpResponse {
        status,
        content_type,
        body,
        retry_after_ms,
    })
}

/// `HttpRequest` as `{method, path, contentType, range, body}`.
fn request_object(r: &HttpRequest) -> Object {
    let o = Object::new();
    let set = |k: &str, v: &JsValue| {
        Reflect::set(&o, &JsValue::from_str(k), v).expect("plain object");
    };
    let opt = |v: Option<&str>| v.map(JsValue::from_str).unwrap_or(JsValue::NULL);
    set("method", &JsValue::from_str(r.method));
    set("path", &JsValue::from_str(&r.path));
    set("contentType", &opt(r.content_type));
    set("range", &opt(r.range.as_deref()));
    set("body", &Uint8Array::from(r.body.as_slice()).into());
    o
}

/// `{status, contentType, body, retryAfterMs?}`, or `{error: string}`
/// when the network failed.
fn result(r: &JsValue) -> Result<HttpResponse, String> {
    match Reflect::get(r, &JsValue::from_str("error"))
        .ok()
        .and_then(|e| e.as_string())
    {
        Some(e) => Err(e),
        None => response(r),
    }
}

/// A sync in steps (`InzaStore.syncJob`).
#[wasm_bindgen]
pub struct SyncJob(http::SyncJob);

/// A media sync in steps (`InzaStore.mediaSync`, `mediaFetch`).
#[wasm_bindgen]
pub struct MediaJob(MediaSync);

#[wasm_bindgen]
impl MediaJob {
    /// `MediaSyncReport` JSON of what the job did so far.
    pub fn report(&self) -> String {
        to_json(self.0.report())
    }
}

/// A validated, hashed package.
#[wasm_bindgen]
pub struct PreparedPackage {
    inner: PreparedImport,
}

#[wasm_bindgen]
impl PreparedPackage {
    #[wasm_bindgen(js_name = deckId)]
    pub fn deck_id(&self) -> String {
        self.inner.manifest.id.clone()
    }

    pub fn title(&self) -> String {
        self.inner.manifest.title.clone()
    }

    #[wasm_bindgen(js_name = noteCount)]
    pub fn note_count(&self) -> u32 {
        self.inner.notes.len() as u32
    }
}

/// Prepare an import from ZIP bytes. Assets stay compressed in the ZIP
/// until `applyImport`.
#[wasm_bindgen(js_name = prepareImportZip)]
pub fn prepare_import_zip(bytes: Vec<u8>) -> R<PreparedPackage> {
    Ok(PreparedPackage {
        inner: import::prepare_zip_bytes(bytes).map_err(err)?,
    })
}

/// The largest file a package may hold, in bytes (`MAX_FILE_BYTES`).
#[wasm_bindgen(js_name = maxFileBytes)]
pub fn max_file_bytes() -> f64 {
    inza_core::deck::MAX_FILE_BYTES as f64
}

/// The largest total size of an unpacked package, in bytes
/// (`MAX_PACKAGE_BYTES`).
#[wasm_bindgen(js_name = maxPackageBytes)]
pub fn max_package_bytes() -> f64 {
    inza_core::deck::MAX_PACKAGE_BYTES as f64
}

/// Prepare an import from package files: an object of package-relative
/// path → `Uint8Array` (for example from a directory picker). The package
/// has the size limits of a ZIP (`maxFileBytes`, `maxPackageBytes`),
/// checked before any file is copied in.
#[wasm_bindgen(js_name = prepareImportFiles)]
pub fn prepare_import_files(files: &Object) -> R<PreparedPackage> {
    let mut entries = Vec::new();
    for e in Object::entries(files).iter() {
        let pair = js_sys::Array::from(&e);
        let path = pair
            .get(0)
            .as_string()
            .ok_or_else(|| invalid("file paths are strings"))?;
        entries.push((path, Uint8Array::new(&pair.get(1))));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    inza_core::deck::check_sizes(
        entries
            .iter()
            .map(|(p, b)| (p.as_str(), u64::from(b.length()))),
    )
    .map_err(|r| err(inza_core::Error::Deck(r)))?;
    let map: inza_core::deck::Files = entries.into_iter().map(|(p, b)| (p, b.to_vec())).collect();
    Ok(PreparedPackage {
        inner: import::prepare_files(map).map_err(err)?,
    })
}

/// Compares a typed answer with the expected one: `TypedComparison` JSON.
#[wasm_bindgen(js_name = compareTyped)]
pub fn compare_typed(typed: &str, expected: &str) -> String {
    to_json(&inza_core::compare_typed(typed, expected))
}

/// One account replica in this worker.
#[wasm_bindgen]
pub struct InzaStore {
    store: Store,
}

#[wasm_bindgen]
impl InzaStore {
    /// Opens (or creates) the account database `name` in OPFS, in the
    /// OPFS directory `directory`. Call from a dedicated worker.
    #[wasm_bindgen(js_name = openOpfs)]
    pub async fn open_opfs(directory: String, name: String) -> R<InzaStore> {
        inza_sync::device::opfs::install_opfs(&directory)
            .await
            .map_err(|e| err(e.into()))?;
        let conn = inza_sync::device::opfs::open_opfs(&name).map_err(|e| err(e.into()))?;
        Ok(InzaStore {
            store: Store::open(conn, Box::new(JsEnv)).map_err(err)?,
        })
    }

    /// Syncs until up to date. `request(method, path, contentType | null,
    /// range | null, body: Uint8Array)` (crate docs: `path` may be an
    /// absolute URL) must return synchronously
    /// `{status, contentType, body, retryAfterMs}` (synchronous XHR with
    /// `responseType = "arraybuffer"` in the worker); it throws when the
    /// server cannot be reached. Returns `SyncReport` JSON. The worker is
    /// blocked until the sync ends; `syncJob` does the same sync in steps.
    pub fn sync(&mut self, request: Function) -> R<String> {
        let mut t = HttpTransport::new(JsHttp(request));
        let r = self.store.sync(&mut t).map_err(err)?;
        self.sync_summary(&r)
    }

    /// `SyncReport` JSON: `{rounds, done, backoff, blocked, snapshots,
    /// repairs, unacked}`.
    fn sync_summary(&self, r: &inza_sync::device::SyncReport) -> R<String> {
        let unacked = self.store.device().unacked().map_err(|e| err(e.into()))?;
        Ok(serde_json::json!({
            "rounds": r.rounds, "done": r.done, "backoff": r.backoff, "blocked": r.blocked,
            "snapshots": r.snapshots, "repairs": r.repairs, "unacked": unacked,
        })
        .to_string())
    }

    /// The sync of `sync` (SYNC §8.5: push and pull, snapshots, a new
    /// device ID, repairs) in steps, with no synchronous request. Loop:
    /// `syncNext(job)` gives the one request to send now
    /// (`{method, path, contentType, range, body}`, a server path, same
    /// rules as `request`) or `null` when the sync is done; send it with
    /// `fetch` and pass the result to `syncAnswer(job, result)`:
    /// `{status, contentType, body, retryAfterMs?}`, or `{error: string}`
    /// when the network failed. `syncAnswer` throws (kind `sync`) when the
    /// request failed or the status is not 200, 204 or 206; the job ends
    /// then, retry later with backoff. `syncReport(job)` is the
    /// `SyncReport` JSON of `sync`. Other calls of the store may run
    /// between steps, but not `liveRequest` (one sync request in flight
    /// per device). Run one sync job at a time.
    #[wasm_bindgen(js_name = syncJob)]
    pub fn sync_job(&mut self) -> SyncJob {
        SyncJob(self.store.sync_job())
    }

    /// The request of the next step of `job`, or `null` when it is done.
    #[wasm_bindgen(js_name = syncNext)]
    pub fn sync_next(&mut self, job: &mut SyncJob) -> R<Option<Object>> {
        Ok(job
            .0
            .next(&mut self.store)
            .map_err(err)?
            .map(|r| request_object(&r)))
    }

    /// The result of the request of the last `syncNext(job)`.
    #[wasm_bindgen(js_name = syncAnswer)]
    pub fn sync_answer(&mut self, job: &mut SyncJob, result: JsValue) -> R<()> {
        job.0
            .answer(&mut self.store, self::result(&result))
            .map_err(err)
    }

    /// `SyncReport` JSON of what `job` did so far (as `sync` returns).
    #[wasm_bindgen(js_name = syncReport)]
    pub fn sync_report(&self, job: &SyncJob) -> R<String> {
        self.sync_summary(job.0.report())
    }

    /// Media sync (SYNC §10), after `sync` or a sync job, in steps (no synchronous XHR):
    /// uploads local blobs the server lacks, then downloads what
    /// `options_json` names (`{"download": "none" | "due_soon" | "all"}`,
    /// empty: `none`; `due_soon` = cards due in the next 7 days). The
    /// worker stays free between steps. Loop: `mediaNext(job)`
    /// gives the requests to send now (`[{method, path, contentType,
    /// range, body}]`, same rules as `request`; when there are several they
    /// are presigned transfers to send in parallel); send them with
    /// `fetch` and pass the results in the same order to
    /// `mediaAnswer(job, results)`, each `{status, contentType, body,
    /// retryAfterMs?}` or `{error: string}` when the network failed. Stop
    /// when `mediaNext` returns an empty array; `job.report()` is the
    /// `MediaSyncReport` JSON. Other calls of the store may run between
    /// steps. Run one job at a time.
    #[wasm_bindgen(js_name = mediaSync)]
    pub fn media_sync(&mut self, options_json: &str) -> R<MediaJob> {
        let o: MediaSyncOptions = parse(options_json)?;
        Ok(MediaJob(self.store.media_sync(&o).map_err(err)?))
    }

    /// Starts the download of one blob on demand in steps, as
    /// `mediaSync`. When it is done, `getMedia(sha256)` has the blob unless
    /// the report lists it as `unavailable` or `download_failed`.
    #[wasm_bindgen(js_name = mediaFetch)]
    pub fn media_fetch(&mut self, sha256: &str) -> R<MediaJob> {
        Ok(MediaJob(self.store.media_fetch(sha256).map_err(err)?))
    }

    /// The requests of the next step of `job`; empty when it is done.
    #[wasm_bindgen(js_name = mediaNext)]
    pub fn media_next(&mut self, job: &mut MediaJob) -> R<js_sys::Array> {
        let out = js_sys::Array::new();
        for r in job.0.next(&mut self.store).map_err(err)? {
            out.push(&request_object(&r));
        }
        Ok(out)
    }

    /// The results of the requests of the last `mediaNext(job)`, in order.
    #[wasm_bindgen(js_name = mediaAnswer)]
    pub fn media_answer(&mut self, job: &mut MediaJob, results: js_sys::Array) -> R<()> {
        let rs = results.iter().map(|r| result(&r)).collect();
        job.0.answer(&mut self.store, rs).map_err(err)
    }

    /// The next sync request as one live-channel message (§8.7, §12 wire
    /// format): send it as a binary WebSocket message on
    /// `GET /v1/sync/live`. The socket starts pushing after it.
    #[wasm_bindgen(js_name = liveRequest)]
    pub fn live_request(&mut self) -> R<Vec<u8>> {
        self.store.live_request().map_err(err)
    }

    /// Handles one live-channel message from the server: a reply
    /// (`SyncResponse`) or a push (bare `SyncOk`, applied only if its
    /// `from_cursor` is the device cursor). Returns `"done"` when it was
    /// applied and nothing is left; anything else (`"again"`, `"snapshot"`,
    /// `"reidentify"`, `"repair"`, `"backoff"`, `"blocked"`) means: run one
    /// `sync` over HTTP.
    #[wasm_bindgen(js_name = liveMessage)]
    pub fn live_message(&mut self, bytes: &[u8]) -> R<String> {
        let next = self.store.live_message(bytes).map_err(err)?;
        Ok(inza_core::http::next_name(next).to_string())
    }

    #[wasm_bindgen(js_name = studyQueue)]
    pub fn study_queue(&mut self, filter_json: &str) -> R<String> {
        let f: StudyFilter = parse(filter_json)?;
        Ok(to_json(&self.store.queue(&f).map_err(err)?))
    }

    #[wasm_bindgen(js_name = nextCard)]
    pub fn next_card(&mut self, filter_json: &str) -> R<Option<String>> {
        let f: StudyFilter = parse(filter_json)?;
        Ok(self.store.next_card(&f).map_err(err)?.map(|e| e.card_id))
    }

    /// `ShownCard` JSON; its `card` is the card tree.
    #[wasm_bindgen(js_name = renderCard)]
    pub fn render_card(&mut self, card_id: &str, back: bool) -> R<String> {
        let side = if back { Side::Back } else { Side::Front };
        Ok(to_json(&self.store.show_card(card_id, side).map_err(err)?))
    }

    #[wasm_bindgen(js_name = previewAnswers)]
    pub fn preview_answers(&mut self, card_id: &str) -> R<String> {
        Ok(to_json(&self.store.preview_answers(card_id).map_err(err)?))
    }

    /// Grade 1 (Again) to 4 (Easy). `AnswerResult` JSON.
    pub fn answer(
        &mut self,
        card_id: &str,
        grade: u8,
        duration_ms: u32,
        filter_json: &str,
    ) -> R<String> {
        let g = inza_core::sched::Grade::from_number(grade as u32)
            .ok_or_else(|| invalid(format!("grade must be 1 (Again) to 4 (Easy), not {grade}")))?;
        let f: StudyFilter = parse(filter_json)?;
        Ok(to_json(
            &self
                .store
                .answer(card_id, g, duration_ms, &f)
                .map_err(err)?,
        ))
    }

    pub fn undo(&mut self) -> R<String> {
        self.store.undo().map_err(err)
    }

    #[wasm_bindgen(js_name = previewImport)]
    pub fn preview_import(&mut self, package: &PreparedPackage, choices_json: &str) -> R<String> {
        let c: ImportChoices = parse(choices_json)?;
        Ok(to_json(
            &self.store.preview_import(&package.inner, &c).map_err(err)?,
        ))
    }

    #[wasm_bindgen(js_name = applyImport)]
    pub fn apply_import(&mut self, package: &PreparedPackage, choices_json: &str) -> R<String> {
        let c: ImportChoices = parse(choices_json)?;
        Ok(to_json(
            &self.store.apply_import(&package.inner, &c).map_err(err)?,
        ))
    }

    #[wasm_bindgen(js_name = exportZip)]
    pub fn export_zip(&mut self, deck_id: &str, include_personal: bool) -> R<Vec<u8>> {
        self.store
            .export_zip(deck_id, &ExportOptions { include_personal })
            .map_err(err)
    }

    #[wasm_bindgen(js_name = getMedia)]
    pub fn get_media(&mut self, sha256: &str) -> R<Option<Vec<u8>>> {
        self.store.get_media(sha256).map_err(err)
    }

    /// Any operation of `inza_core::api` by name with JSON arguments.
    pub fn call(&mut self, op: &str, args_json: &str) -> R<String> {
        api::call_json(&mut self.store, op, args_json).map_err(err)
    }
}
