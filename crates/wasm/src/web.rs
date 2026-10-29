use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::import::{self, PreparedImport};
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
        let get = |k: &str| Reflect::get(&r, &JsValue::from_str(k)).unwrap_or(JsValue::UNDEFINED);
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

/// Prepare an import from ZIP bytes.
#[wasm_bindgen(js_name = prepareImportZip)]
pub fn prepare_import_zip(bytes: &[u8]) -> R<PreparedPackage> {
    Ok(PreparedPackage {
        inner: import::prepare_zip(bytes).map_err(err)?,
    })
}

/// Prepare an import from package files: an object of package-relative
/// path → `Uint8Array` (for example from a directory picker).
#[wasm_bindgen(js_name = prepareImportFiles)]
pub fn prepare_import_files(files: &Object) -> R<PreparedPackage> {
    let mut map = inza_core::deck::Files::new();
    for e in Object::entries(files).iter() {
        let pair = js_sys::Array::from(&e);
        let path = pair
            .get(0)
            .as_string()
            .ok_or_else(|| invalid("file paths are strings"))?;
        map.insert(path, Uint8Array::new(&pair.get(1)).to_vec());
    }
    Ok(PreparedPackage {
        inner: import::prepare(&map).map_err(err)?,
    })
}

/// Compares a typed answer with the expected one: `TypedComparison` JSON.
#[wasm_bindgen(js_name = compareTyped)]
pub fn compare_typed(typed: &str, expected: &str) -> String {
    to_json(&inza_core::compare_typed(typed, expected))
}

/// Lays out MathML: `MathLayout` JSON.
#[wasm_bindgen(js_name = mathLayout)]
pub fn math_layout(mathml: &str, font_size: f32) -> R<String> {
    let l = inza_math::layout(mathml, font_size).map_err(|e| invalid(e.to_string()))?;
    Ok(to_json(&l))
}

/// The sanitized HTML of a fragment (web renders it in the DOM).
#[wasm_bindgen(js_name = sanitizeHtml)]
pub fn sanitize_html(html: &str) -> String {
    inza_core::render::sanitize_html(html, false)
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

    /// An in-memory store (tests and previews).
    #[wasm_bindgen(js_name = openMemory)]
    pub fn open_memory() -> R<InzaStore> {
        Ok(InzaStore {
            store: Store::open_in_memory(Box::new(JsEnv)).map_err(err)?,
        })
    }

    /// Syncs until up to date. `request(method, path, contentType | null,
    /// range | null, body: Uint8Array)` (crate docs: `path` may be an
    /// absolute URL) must return synchronously
    /// `{status, contentType, body, retryAfterMs}` (synchronous XHR with
    /// `responseType = "arraybuffer"` in the worker); it throws when the
    /// server cannot be reached. Returns `SyncReport` JSON.
    pub fn sync(&mut self, request: Function) -> R<String> {
        let mut t = HttpTransport::new(JsHttp(request));
        let r = self.store.sync(&mut t).map_err(err)?;
        let unacked = self.store.device().unacked().map_err(|e| err(e.into()))?;
        Ok(serde_json::json!({
            "rounds": r.rounds, "done": r.done, "backoff": r.backoff, "blocked": r.blocked,
            "snapshots": r.snapshots, "repairs": r.repairs, "unacked": unacked,
        })
        .to_string())
    }

    /// Media sync (SYNC §10), after `sync`: uploads local blobs the server
    /// lacks, then downloads what `options_json` names (`{"download":
    /// "none" | "due_soon" | "all"}`, empty: `none`; `due_soon` = cards due
    /// in the next 7 days). `request` as for `sync`; it also gets absolute
    /// presigned URLs (see the crate docs). Returns `MediaSyncReport` JSON.
    #[wasm_bindgen(js_name = syncMedia)]
    pub fn sync_media(&mut self, request: Function, options_json: &str) -> R<String> {
        let o: MediaSyncOptions = parse(options_json)?;
        let r = self
            .store
            .sync_media(&mut JsHttp(request), &o)
            .map_err(err)?;
        Ok(to_json(&r))
    }

    /// One media blob on demand: the local bytes, else a download checked
    /// against the SHA-256; `undefined` while the server has no copy yet.
    #[wasm_bindgen(js_name = fetchMedia)]
    pub fn fetch_media(&mut self, request: Function, sha256: &str) -> R<Option<Vec<u8>>> {
        self.store
            .fetch_media(&mut JsHttp(request), sha256)
            .map_err(err)
    }

    /// The next sync request as one live-channel message (§8.7, §12 wire
    /// format): send it as a binary WebSocket message on
    /// `GET /v1/sync/live`. The socket starts pushing after it.
    #[wasm_bindgen(js_name = liveRequest)]
    pub fn live_request(&mut self) -> R<Vec<u8>> {
        let req = self
            .store
            .device_mut()
            .build_request()
            .map_err(|e| err(e.into()))?;
        Ok(inza_sync::wire::encode(&req).bytes)
    }

    /// Handles one live-channel message from the server: a reply
    /// (`SyncResponse`) or a push (bare `SyncOk`, applied only if its
    /// `from_cursor` is the device cursor). Returns `"done"` when it was
    /// applied and nothing is left; anything else (`"again"`, `"snapshot"`,
    /// ...) means: run one `sync` over HTTP.
    #[wasm_bindgen(js_name = liveMessage)]
    pub fn live_message(&mut self, bytes: &[u8]) -> R<String> {
        use inza_sync::device::Next;
        use inza_sync::protocol::{SyncOk, SyncResponse};
        use inza_sync::wire::{self, CONTENT_TYPE_CBOR, CONTENT_TYPE_CBOR_ZSTD};
        let ct = if bytes.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
            CONTENT_TYPE_CBOR_ZSTD
        } else {
            CONTENT_TYPE_CBOR
        };
        let dev = self.store.device_mut();
        let next = match wire::decode::<SyncResponse>(ct, bytes) {
            Ok(resp) => dev.handle_response(resp),
            Err(_) => {
                let ok: SyncOk = wire::decode(ct, bytes).map_err(|e| err(e.into()))?;
                dev.handle_live(ok)
            }
        }
        .map_err(|e| err(e.into()))?;
        Ok(match next {
            Next::Done => "done",
            Next::Again => "again",
            Next::Snapshot => "snapshot",
            Next::Reidentify(_) => "reidentify",
            Next::Repair => "repair",
            Next::Backoff => "backoff",
            Next::Blocked => "blocked",
        }
        .to_string())
    }

    /// `MediaStatus` JSON: `local`, `pending_upload`, `missing`,
    /// `missing_due_soon`.
    #[wasm_bindgen(js_name = mediaStatus)]
    pub fn media_status(&mut self) -> R<String> {
        Ok(to_json(&self.store.media_status().map_err(err)?))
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
            .ok_or_else(|| invalid("grade is 1 to 4"))?;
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

    #[wasm_bindgen(js_name = putMedia)]
    pub fn put_media(&mut self, bytes: &[u8]) -> R<String> {
        self.store.put_media(bytes).map_err(err)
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
