//! Media sync (SYNC §10), device side: one implementation for every client
//! (iOS, Android, desktop, web, CLI), over the app's [`HttpClient`].
//!
//! - **Upload** ([`Store::sync_media`]): every local blob that the server
//!   does not have yet. `POST /v1/media/missing` → presigned PUTs (one URL,
//!   or 8 MiB parts above 16 MiB) → `POST /v1/media/commit`. Call it after
//!   an event sync, so the server already counts the references.
//! - **Download**: on demand ([`Store::fetch_media`], when a card shows a
//!   placeholder) and as a prefetch of the blobs of cards due in the next 7
//!   days ([`MediaDownload::DueSoon`], on Wi-Fi). `POST /v1/media/urls` →
//!   presigned GETs. Every download is checked against its SHA-256.
//!
//! Presigned URLs are absolute (`https://…` or `http://…` for a local
//! store). The core passes them in [`HttpRequest::path`]; see
//! [`HttpRequest::is_absolute`] for what the app does with them. Transfers
//! go to [`HttpClient::request_many`] in groups of up to 6
//! ([`PARALLEL_TRANSFERS`]), which a client may run in parallel.
//!
//! Local state: `core_media` holds the bytes; `media_local.status` is
//! [`MEDIA_PRESENT`](crate::store::MEDIA_PRESENT) (here, not known to be on
//! the server) or [`MEDIA_UPLOADED`] (here and on the server).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use ciborium::value::Value;
use inza_sched::{Due, QueueEntryKind};
use inza_sync::cbor::{self, MapR, MapW, as_array};
use inza_sync::media::{
    CommitRequest, CommitResponse, CommitResult, MissingItem, MissingRequest, MissingResponse,
    PARALLEL_TRANSFERS, PREFETCH_MS, UploadPlan,
};
use inza_sync::protocol::Message;
use inza_sync::types::{Hash, RecordKey, Status, sha256};
use inza_sync::wire;
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::codec::{hex, unhex};
use crate::error::{Error, Result};
use crate::http::{HttpClient, HttpRequest, HttpResponse};
use crate::model;
use crate::schema::{self, NOTE};
use crate::store::{MEDIA_UPLOADED, Store};
use crate::study::StudyFilter;

/// Items per `POST /v1/media/missing`, `/commit` and `/urls` (the server
/// accepts up to 1000 for commit and urls).
const BATCH: usize = 500;
/// Attempts per transfer (a multipart upload continues after a failed
/// part, §10).
const ATTEMPTS: usize = 3;

/// Which blobs [`Store::sync_media`] downloads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaDownload {
    /// None: blobs come on demand ([`Store::fetch_media`]). Use this off
    /// Wi-Fi.
    #[default]
    None,
    /// The blobs of cards due in the next 7 days (§10 prefetch, on Wi-Fi).
    DueSoon,
    /// Every blob that a live or archived note references (the CLI).
    All,
}

/// Options of [`Store::sync_media`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSyncOptions {
    #[serde(default)]
    pub download: MediaDownload,
}

/// What one [`Store::sync_media`] did. Hashes are lowercase hex.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSyncReport {
    /// Blobs uploaded and committed.
    pub uploaded: usize,
    /// Blobs that this account had on the server already.
    pub already_on_server: usize,
    /// Larger than 100 MiB: never uploaded.
    pub too_large: Vec<String>,
    /// Upload failed (transfer or commit); retried at the next sync.
    pub upload_failed: Vec<String>,
    /// Blobs downloaded and checked.
    pub downloaded: usize,
    /// Wanted, but the server has no copy for this account yet (another
    /// device has not uploaded it). Retried at the next sync.
    pub unavailable: Vec<String>,
    /// Download failed (transfer, or the bytes do not match the hash).
    pub download_failed: Vec<String>,
}

/// Local media counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaStatus {
    /// Blobs on this device.
    pub local: usize,
    /// Local blobs not yet known to be on the server.
    pub pending_upload: usize,
    /// Blobs that notes reference and this device lacks.
    pub missing: usize,
    /// Of `missing`: blobs of cards due in the next 7 days.
    pub missing_due_soon: usize,
}

/// `POST /v1/media/urls` body: CBOR `{0: [sha256, ...]}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlsRequest(pub Vec<Hash>);

/// `POST /v1/media/urls` response: `{0: [[sha256, url or null], ...]}`.
/// `null`: the blob is not stored, or the account may not read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlsResponse(pub Vec<(Hash, Option<String>)>);

impl Message for UrlsRequest {
    fn to_value(&self) -> Value {
        MapW::new()
            .v(
                0,
                Value::Array(self.0.iter().map(|h| Value::Bytes(h.to_vec())).collect()),
            )
            .build()
    }

    fn from_value(v: Value) -> inza_sync::Result<Self> {
        let mut m = MapR::new(v)?;
        Ok(UrlsRequest(
            as_array(m.req(0)?)?
                .into_iter()
                .map(cbor::as_hash)
                .collect::<inza_sync::Result<_>>()?,
        ))
    }
}

impl Message for UrlsResponse {
    fn to_value(&self) -> Value {
        let items = self
            .0
            .iter()
            .map(|(h, u)| {
                Value::Array(vec![
                    Value::Bytes(h.to_vec()),
                    u.clone().map_or(Value::Null, Value::Text),
                ])
            })
            .collect();
        MapW::new().v(0, Value::Array(items)).build()
    }

    fn from_value(v: Value) -> inza_sync::Result<Self> {
        let mut m = MapR::new(v)?;
        let mut out = Vec::new();
        for i in as_array(m.req(0)?)? {
            let mut a = as_array(i)?.into_iter();
            let h = cbor::as_hash(
                a.next()
                    .ok_or_else(|| inza_sync::Error::Decode("url item".into()))?,
            )?;
            let u = match a.next() {
                Some(Value::Text(t)) => Some(t),
                _ => None,
            };
            out.push((h, u));
        }
        Ok(UrlsResponse(out))
    }
}

fn ok_status(r: &std::result::Result<HttpResponse, String>) -> bool {
    matches!(r, Ok(r) if (200..300).contains(&r.status))
}

/// A §12 POST to the server.
fn post<Q: Message>(path: &str, q: &Q) -> HttpRequest {
    let b = wire::encode(q);
    HttpRequest {
        method: "POST",
        path: path.to_string(),
        content_type: Some(b.content_type),
        range: None,
        body: b.bytes,
    }
}

/// The decoded answer to a [`post`]; anything but 200 stops the sync.
fn posted<R: Message>(r: std::result::Result<HttpResponse, String>) -> Result<R> {
    let r = r.map_err(inza_sync::Error::Network)?;
    if r.status != 200 {
        return Err(Error::Sync(inza_sync::Error::Http {
            status: r.status,
            retry_after_ms: r.retry_after_ms,
        }));
    }
    Ok(wire::decode(&r.content_type, &r.body)?)
}

fn put(url: &str, body: Vec<u8>) -> HttpRequest {
    HttpRequest {
        method: "PUT",
        path: url.to_string(),
        content_type: None,
        range: None,
        body,
    }
}

fn get(url: &str) -> HttpRequest {
    HttpRequest {
        method: "GET",
        path: url.to_string(),
        content_type: None,
        range: None,
        body: Vec::new(),
    }
}

/// Independent transfers (presigned PUTs or GETs), sent in groups of
/// [`PARALLEL_TRANSFERS`], each up to [`ATTEMPTS`] times.
struct Transfers<T> {
    items: Vec<T>,
    /// Per item: it succeeded.
    ok: Vec<bool>,
    todo: Vec<usize>,
    failed: Vec<usize>,
    attempt: usize,
    /// The items of the group in flight.
    group: Vec<usize>,
}

impl<T> Transfers<T> {
    fn new(items: Vec<T>) -> Self {
        Transfers {
            ok: vec![false; items.len()],
            todo: (0..items.len()).collect(),
            items,
            failed: Vec::new(),
            attempt: 1,
            group: Vec::new(),
        }
    }

    /// Puts the next group to send in `group`; false when every item
    /// succeeded or ran out of attempts.
    fn next_group(&mut self) -> bool {
        if self.todo.is_empty() {
            if self.failed.is_empty() || self.attempt >= ATTEMPTS {
                return false;
            }
            self.attempt += 1;
            self.todo = std::mem::take(&mut self.failed);
        }
        let n = self.todo.len().min(PARALLEL_TRANSFERS);
        self.group = self.todo.drain(..n).collect();
        true
    }
}

/// One part of an upload: bytes `lo..hi` of a local blob to a URL.
struct Part {
    sha: Hash,
    url: String,
    lo: u64,
    hi: u64,
}

/// What a [`MediaSync`] sent and waits for.
enum State {
    /// Nothing in flight.
    Idle,
    /// `POST /v1/media/missing` for these blobs.
    Missing,
    /// Uploads: per blob its staging key and parts.
    Put {
        plans: Vec<(Hash, String, Vec<usize>)>,
        parts: Transfers<Part>,
    },
    /// `POST /v1/media/commit` of these staged blobs.
    Commit(Vec<(Hash, String)>),
    /// `POST /v1/media/urls`.
    Urls,
    /// Downloads of `(sha, url)`.
    Get(Transfers<(Hash, String)>),
    Done,
}

/// Why a download failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DownloadFailure {
    Transfer,
    Hash,
}

/// A media sync (SYNC §10) as steps, for an app that runs HTTP without
/// blocking (the web worker): [`MediaSync::next`] gives the requests to
/// send now, which may run in parallel, and [`MediaSync::answer`] takes
/// their responses. Each step is short and holds no transaction, so other
/// operations of the store run between steps, and a slow server holds up
/// only this sync. [`Store::sync_media`] and [`Store::fetch_media`] run the
/// same steps over a blocking [`HttpClient`].
///
/// Start one with [`Store::media_sync`] (upload, then download what the
/// options name) or [`Store::media_fetch`] (one blob on demand).
pub struct MediaSync {
    download: MediaDownload,
    /// Only this blob, downloaded ([`Store::media_fetch`]).
    only: Option<Hash>,
    /// Blobs to upload, not yet asked about.
    uploads: VecDeque<(Hash, u64)>,
    /// The batch of the request in flight.
    batch: Vec<Hash>,
    /// Blobs to download; `None` until the uploads are done.
    downloads: Option<VecDeque<Hash>>,
    state: State,
    report: MediaSyncReport,
    pub(crate) failures: BTreeMap<Hash, DownloadFailure>,
}

impl Store {
    /// Starts a media sync as steps: uploads the local blobs that the
    /// server lacks, then downloads what `opts.download` names. Call after
    /// an event sync.
    pub fn media_sync(&mut self, opts: &MediaSyncOptions) -> Result<MediaSync> {
        Ok(MediaSync {
            download: opts.download,
            only: None,
            uploads: self.pending_uploads()?.into(),
            batch: Vec::new(),
            downloads: None,
            state: State::Idle,
            report: MediaSyncReport::default(),
            failures: BTreeMap::new(),
        })
    }

    /// Starts the download of one blob on demand (a card shows a
    /// placeholder) as steps. When it is done, [`Store::get_media`] has
    /// the blob, unless the server has no copy yet
    /// ([`MediaSyncReport::unavailable`]) or the download failed.
    pub fn media_fetch(&mut self, sha256_hex: &str) -> Result<MediaSync> {
        let h = unhex(sha256_hex)
            .ok_or_else(|| Error::Invalid(format!("`{sha256_hex}` is not a SHA-256")))?;
        let downloads = if self.has_media(sha256_hex)? {
            VecDeque::new()
        } else {
            VecDeque::from([h])
        };
        Ok(MediaSync {
            download: MediaDownload::None,
            only: Some(h),
            uploads: VecDeque::new(),
            batch: Vec::new(),
            downloads: Some(downloads),
            state: State::Idle,
            report: MediaSyncReport::default(),
            failures: BTreeMap::new(),
        })
    }
}

impl MediaSync {
    /// What the sync did so far.
    pub fn report(&self) -> &MediaSyncReport {
        &self.report
    }

    pub fn into_report(self) -> MediaSyncReport {
        self.report
    }

    /// True when [`MediaSync::next`] has nothing left to send.
    pub fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// The requests to send now: one `POST` to the server, or up to
    /// [`PARALLEL_TRANSFERS`] presigned transfers (absolute URLs, see
    /// [`HttpRequest::is_absolute`]) that may run in parallel. Empty when
    /// the sync is done. Pass their responses, in the same order, to
    /// [`MediaSync::answer`] before the next call.
    pub fn next(&mut self, store: &mut Store) -> Result<Vec<HttpRequest>> {
        loop {
            match &mut self.state {
                State::Done => return Ok(Vec::new()),
                State::Missing | State::Commit(_) | State::Urls => {
                    return Err(Error::Invalid(
                        "answer the last media requests before asking for more".into(),
                    ));
                }
                State::Put { parts, .. } => {
                    if !parts.next_group() {
                        self.finish_puts();
                        if let Some(r) = self.commit_request() {
                            return Ok(vec![r]);
                        }
                        continue;
                    }
                    let mut reqs = Vec::new();
                    for &i in &parts.group {
                        let p = &parts.items[i];
                        // A blob that left the store since: an empty body
                        // fails its check on the server.
                        let body = store.media_range(&p.sha, p.lo, p.hi)?.unwrap_or_default();
                        reqs.push(put(&p.url, body));
                    }
                    return Ok(reqs);
                }
                State::Get(t) => {
                    if !t.next_group() {
                        for (i, (h, _)) in t.items.iter().enumerate() {
                            if !t.ok[i] && !self.failures.contains_key(h) {
                                self.failures.insert(*h, DownloadFailure::Transfer);
                                self.report.download_failed.push(hex(h));
                            }
                        }
                        self.state = State::Idle;
                        continue;
                    }
                    return Ok(t.group.iter().map(|&i| get(&t.items[i].1)).collect());
                }
                State::Idle => {}
            }
            // Idle: the next batch to ask about.
            if !self.uploads.is_empty() {
                let n = self.uploads.len().min(BATCH);
                let items: Vec<(Hash, u64)> = self.uploads.drain(..n).collect();
                self.batch = items.iter().map(|(h, _)| *h).collect();
                self.state = State::Missing;
                return Ok(vec![post("/v1/media/missing", &MissingRequest { items })]);
            }
            if self.downloads.is_none() {
                self.downloads = Some(self.wanted(store)?.into());
            }
            let downloads = self.downloads.as_mut().expect("set above");
            if downloads.is_empty() {
                self.state = State::Done;
                return Ok(Vec::new());
            }
            let n = downloads.len().min(BATCH);
            self.batch = downloads.drain(..n).collect();
            self.state = State::Urls;
            return Ok(vec![post(
                "/v1/media/urls",
                &UrlsRequest(self.batch.clone()),
            )]);
        }
    }

    /// The blobs that the options name and this device lacks.
    fn wanted(&self, store: &mut Store) -> Result<Vec<Hash>> {
        let want: Vec<String> = match self.download {
            MediaDownload::None => Vec::new(),
            MediaDownload::All => store.missing_media()?,
            MediaDownload::DueSoon => {
                let soon = store.media_due_soon()?;
                store
                    .missing_media()?
                    .into_iter()
                    .filter(|h| soon.contains(h))
                    .collect()
            }
        };
        Ok(want.iter().filter_map(|h| unhex(h)).collect())
    }

    /// Takes the responses to the requests of the last [`MediaSync::next`],
    /// in their order (`Err`: the request did not reach the server). A
    /// failed transfer is retried, then reported; an error of the server's
    /// media API stops the sync with that error.
    pub fn answer(
        &mut self,
        store: &mut Store,
        responses: Vec<std::result::Result<HttpResponse, String>>,
    ) -> Result<()> {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Missing => {
                let resp: MissingResponse = posted(one(responses)?)?;
                self.planned(store, resp)
            }
            State::Commit(staged) => {
                let r: CommitResponse = posted(one(responses)?)?;
                let results: BTreeMap<String, CommitResult> = r.results.into_iter().collect();
                for (h, key) in staged {
                    if results.get(&key) == Some(&CommitResult::Stored) {
                        store.device.set_media(&h, MEDIA_UPLOADED)?;
                        self.report.uploaded += 1;
                    } else {
                        self.report.upload_failed.push(hex(&h));
                    }
                }
                Ok(())
            }
            State::Urls => {
                let r: UrlsResponse = posted(one(responses)?)?;
                let mut items = Vec::new();
                for (h, url) in r.0 {
                    match url {
                        Some(u) => items.push((h, u)),
                        None => self.report.unavailable.push(hex(&h)),
                    }
                }
                self.state = State::Get(Transfers::new(items));
                Ok(())
            }
            State::Put { plans, mut parts } => {
                let group = std::mem::take(&mut parts.group);
                expect_count(group.len(), responses.len())?;
                for (i, r) in group.into_iter().zip(responses) {
                    if ok_status(&r) {
                        parts.ok[i] = true;
                    } else {
                        parts.failed.push(i);
                    }
                }
                self.state = State::Put { plans, parts };
                Ok(())
            }
            State::Get(mut t) => {
                let group = std::mem::take(&mut t.group);
                expect_count(group.len(), responses.len())?;
                for (i, r) in group.into_iter().zip(responses) {
                    let h = t.items[i].0;
                    match r {
                        Ok(r) if (200..300).contains(&r.status) => {
                            // Done either way: a wrong file is not retried.
                            t.ok[i] = true;
                            if sha256(&r.body) == h {
                                store.store_downloaded(&r.body)?;
                                self.report.downloaded += 1;
                            } else {
                                self.failures.insert(h, DownloadFailure::Hash);
                                self.report.download_failed.push(hex(&h));
                            }
                        }
                        _ => t.failed.push(i),
                    }
                }
                self.state = State::Get(t);
                Ok(())
            }
            s @ (State::Idle | State::Done) => {
                self.state = s;
                Err(Error::Invalid(
                    "no media request is waiting for an answer".into(),
                ))
            }
        }
    }

    /// The uploads that `POST /v1/media/missing` asks for.
    fn planned(&mut self, store: &mut Store, resp: MissingResponse) -> Result<()> {
        let mut plans = Vec::new();
        let mut parts = Vec::new();
        for (h, item) in resp.items {
            match item {
                MissingItem::Present => {
                    store.device.set_media(&h, MEDIA_UPLOADED)?;
                    self.report.already_on_server += 1;
                }
                MissingItem::TooLarge => self.report.too_large.push(hex(&h)),
                MissingItem::Upload { staging_key, plan } => {
                    let Some(size) = store.media_size(&h)? else {
                        continue;
                    };
                    let mut idx = Vec::new();
                    match plan {
                        UploadPlan::Single { url } => {
                            idx.push(parts.len());
                            parts.push(Part {
                                sha: h,
                                url,
                                lo: 0,
                                hi: size,
                            });
                        }
                        UploadPlan::Multipart {
                            part_bytes,
                            part_urls,
                            ..
                        } => {
                            let n = part_bytes.max(1);
                            for (i, url) in part_urls.into_iter().enumerate() {
                                let lo = (i as u64 * n).min(size);
                                idx.push(parts.len());
                                parts.push(Part {
                                    sha: h,
                                    url,
                                    lo,
                                    hi: (lo + n).min(size),
                                });
                            }
                        }
                    }
                    plans.push((h, staging_key, idx));
                }
            }
        }
        if !plans.is_empty() {
            self.state = State::Put {
                plans,
                parts: Transfers::new(parts),
            };
        }
        Ok(())
    }

    /// After the uploads of a batch: commit the blobs whose parts all went
    /// up.
    fn finish_puts(&mut self) {
        let State::Put { plans, parts } = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        let mut staged = Vec::new();
        for (h, key, idx) in plans {
            if idx.iter().all(|&i| parts.ok[i]) {
                staged.push((h, key));
            } else {
                self.report.upload_failed.push(hex(&h));
            }
        }
        if !staged.is_empty() {
            self.state = State::Commit(staged);
        }
    }

    /// The request of [`State::Commit`].
    fn commit_request(&self) -> Option<HttpRequest> {
        match &self.state {
            State::Commit(staged) => Some(post(
                "/v1/media/commit",
                &CommitRequest {
                    staging_keys: staged.iter().map(|(_, k)| k.clone()).collect(),
                },
            )),
            _ => None,
        }
    }
}

fn one(
    mut responses: Vec<std::result::Result<HttpResponse, String>>,
) -> Result<std::result::Result<HttpResponse, String>> {
    expect_count(1, responses.len())?;
    Ok(responses.pop().expect("one response"))
}

fn expect_count(want: usize, got: usize) -> Result<()> {
    if want == got {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "{got} media responses for {want} requests"
        )))
    }
}

impl Store {
    /// Local blobs not known to be on the server: `(sha256, size)`.
    fn pending_uploads(&self) -> Result<Vec<(Hash, u64)>> {
        let c = self.device.connection();
        let mut st = c.prepare(
            "SELECT m.sha256, length(m.bytes) FROM core_media m
             LEFT JOIN media_local l ON l.sha256 = m.sha256
             WHERE l.status IS NULL OR l.status <> ?1",
        )?;
        let rows = st.query_map(params![MEDIA_UPLOADED], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (h, n) = r?;
            if let Ok(h) = Hash::try_from(h.as_slice()) {
                out.push((h, n as u64));
            }
        }
        Ok(out)
    }

    /// Blob IDs of the cards due in the next 7 days (§10 prefetch): review
    /// and learning cards due by then, and the new cards of today's queue.
    pub fn media_due_soon(&mut self) -> Result<BTreeSet<String>> {
        let day = self.today()?;
        let horizon_ms = day.now_ms + PREFETCH_MS;
        let horizon_day = day.today + (PREFETCH_MS / (24 * 3600 * 1000)) as i32;
        let mut notes = BTreeSet::new();
        for c in self.index()?.cards() {
            if c.status != Status::Live {
                continue;
            }
            let soon = match c.queue.schedule.due {
                Due::Day { day } => day <= horizon_day,
                Due::At { ms } => ms <= horizon_ms,
                Due::New { .. } => false,
            };
            if soon {
                // `note_id` is the note key (`deck:note`).
                notes.insert(c.queue.note_id.to_string());
            }
        }
        let q = self.queue(&StudyFilter::default())?;
        for e in q.learning.iter().chain(&q.main) {
            if e.kind == QueueEntryKind::New {
                notes.insert(e.note_id.clone());
            }
        }
        let mut out = BTreeSet::new();
        for n in notes {
            if let Some(r) = self.record(&RecordKey::new(NOTE, n))? {
                out.extend(
                    model::decode_assets(r.value(schema::note::ASSETS))
                        .into_values()
                        .map(|a| a.sha256),
                );
            }
        }
        Ok(out)
    }

    /// Local media counts.
    pub fn media_status(&mut self) -> Result<MediaStatus> {
        let local: i64 =
            self.device
                .connection()
                .query_row("SELECT count(*) FROM core_media", [], |r| r.get(0))?;
        let missing = self.missing_media()?;
        let soon = self.media_due_soon()?;
        Ok(MediaStatus {
            local: local as usize,
            pending_upload: self.pending_uploads()?.len(),
            missing_due_soon: missing.iter().filter(|h| soon.contains(*h)).count(),
            missing: missing.len(),
        })
    }

    /// Uploads the local blobs that the server lacks, then downloads what
    /// `opts.download` names (§10): the steps of [`Store::media_sync`]
    /// over a blocking client. Call after [`Store::sync`]. A failed
    /// transfer is reported and retried at the next call; an error from the
    /// server's media API stops the call.
    pub fn sync_media(
        &mut self,
        client: &mut dyn HttpClient,
        opts: &MediaSyncOptions,
    ) -> Result<MediaSyncReport> {
        let mut m = self.media_sync(opts)?;
        self.run_media(client, &mut m)?;
        Ok(m.into_report())
    }

    fn run_media(&mut self, client: &mut dyn HttpClient, m: &mut MediaSync) -> Result<()> {
        loop {
            let reqs = m.next(self)?;
            if reqs.is_empty() {
                return Ok(());
            }
            let rs = if reqs[0].method != "POST" {
                client.request_many(reqs)
            } else {
                reqs.into_iter().map(|r| client.request(r)).collect()
            };
            m.answer(self, rs)?;
        }
    }

    /// Stores a downloaded blob, checked against its hash: it is on the
    /// server too.
    fn store_downloaded(&mut self, bytes: &[u8]) -> Result<()> {
        self.atomically(|s| s.store_blob(bytes, MEDIA_UPLOADED).map(|_| ()))
    }

    /// One blob on demand (a card shows a placeholder, §10): the local
    /// bytes, else a download checked against the hash. `None` when the
    /// server has no copy for this account yet. The steps of
    /// [`Store::media_fetch`] over a blocking client.
    pub fn fetch_media(
        &mut self,
        client: &mut dyn HttpClient,
        sha256_hex: &str,
    ) -> Result<Option<Vec<u8>>> {
        if let Some(b) = self.get_media(sha256_hex)? {
            return Ok(Some(b));
        }
        let mut m = self.media_fetch(sha256_hex)?;
        self.run_media(client, &mut m)?;
        if let Some(b) = self.get_media(sha256_hex)? {
            return Ok(Some(b));
        }
        match m.only.and_then(|h| m.failures.get(&h)) {
            Some(DownloadFailure::Hash) => Err(Error::Sync(inza_sync::Error::Invalid(
                "a downloaded media file does not match its SHA-256".into(),
            ))),
            Some(DownloadFailure::Transfer) => Err(Error::Sync(inza_sync::Error::Network(
                "media download failed".into(),
            ))),
            None => Ok(None),
        }
    }
}
