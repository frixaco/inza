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

use std::collections::{BTreeMap, BTreeSet};

use ciborium::value::Value;
use inza_sched::{Due, QueueEntryKind};
use inza_sync::cbor::{self, MapR, MapW, as_array};
use inza_sync::media::{
    CommitRequest, CommitResponse, CommitResult, MissingItem, MissingRequest, MissingResponse,
    PARALLEL_TRANSFERS, PREFETCH_MS, UploadPlan,
};
use inza_sync::protocol::Message;
use inza_sync::types::{Hash, RecordId, Status, sha256};
use inza_sync::wire;
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::codec::{hex, unhex};
use crate::error::{Error, Result};
use crate::http::{HttpClient, HttpRequest, HttpResponse};
use crate::model::{self, CardRecordView};
use crate::schema::{self, CARD, NOTE};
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

/// A §12 POST to the server; the response decoded.
fn post<Q: Message, R: Message>(c: &mut dyn HttpClient, path: &str, q: &Q) -> Result<R> {
    let b = wire::encode(q);
    let r = c
        .request(HttpRequest {
            method: "POST",
            path: path.to_string(),
            content_type: Some(b.content_type),
            range: None,
            body: b.bytes,
        })
        .map_err(inza_sync::Error::Network)?;
    if r.status != 200 {
        return Err(Error::Sync(inza_sync::Error::Http {
            status: r.status,
            retry_after_ms: r.retry_after_ms,
        }));
    }
    Ok(wire::decode(&r.content_type, &r.body)?)
}

/// Runs transfers in groups of [`PARALLEL_TRANSFERS`], each up to
/// [`ATTEMPTS`] times. Returns per request the successful response.
fn transfer(c: &mut dyn HttpClient, reqs: Vec<HttpRequest>) -> Vec<Option<HttpResponse>> {
    let mut out: Vec<Option<HttpResponse>> = vec![None; reqs.len()];
    let mut todo: Vec<usize> = (0..reqs.len()).collect();
    for _ in 0..ATTEMPTS {
        if todo.is_empty() {
            break;
        }
        let mut failed = Vec::new();
        for group in todo.chunks(PARALLEL_TRANSFERS) {
            let rs = c.request_many(group.iter().map(|&i| reqs[i].clone()).collect());
            for (&i, r) in group.iter().zip(rs) {
                if ok_status(&r) {
                    out[i] = r.ok();
                } else {
                    failed.push(i);
                }
            }
        }
        todo = failed;
    }
    out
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

impl Store {
    fn blob_bytes(&self, h: &Hash) -> Result<Option<Vec<u8>>> {
        self.get_media(&hex(h))
    }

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
        let states = self.card_states()?;
        let mut notes = BTreeSet::new();
        for (id, rec) in self.records(CARD)? {
            if rec.status != Status::Live {
                continue;
            }
            let c = CardRecordView::from_record(&id, &rec);
            let soon = match self.schedule_of(&c, states.get(&id)).due {
                Due::Day { day } => day <= horizon_day,
                Due::At { ms } => ms <= horizon_ms,
                Due::New { .. } => false,
            };
            if soon {
                notes.insert(schema::note_key(&c.deck_id, &c.note_id).id);
            }
        }
        let q = self.queue(&StudyFilter::default())?;
        for e in q.learning.iter().chain(&q.main) {
            // `note_id` is the note key (`deck:note`).
            if e.kind == QueueEntryKind::New {
                notes.insert(RecordId::from(e.note_id.as_str()));
            }
        }
        let records = self.records(NOTE)?;
        let mut out = BTreeSet::new();
        for n in notes {
            if let Some(r) = records.get(&n) {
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
    /// `opts.download` names (§10). Call after [`Store::sync`]. A failed
    /// transfer is reported and retried at the next call; an error from the
    /// server's media API stops the call.
    pub fn sync_media(
        &mut self,
        client: &mut dyn HttpClient,
        opts: &MediaSyncOptions,
    ) -> Result<MediaSyncReport> {
        let mut rep = MediaSyncReport::default();
        let pending = self.pending_uploads()?;
        for chunk in pending.chunks(BATCH) {
            self.upload_batch(client, chunk, &mut rep)?;
        }
        let want: Vec<String> = match opts.download {
            MediaDownload::None => Vec::new(),
            MediaDownload::All => self.missing_media()?,
            MediaDownload::DueSoon => {
                let soon = self.media_due_soon()?;
                self.missing_media()?
                    .into_iter()
                    .filter(|h| soon.contains(h))
                    .collect()
            }
        };
        let want: Vec<Hash> = want.iter().filter_map(|h| unhex(h)).collect();
        for chunk in want.chunks(BATCH) {
            self.download_batch(client, chunk, &mut rep)?;
        }
        Ok(rep)
    }

    fn upload_batch(
        &mut self,
        client: &mut dyn HttpClient,
        items: &[(Hash, u64)],
        rep: &mut MediaSyncReport,
    ) -> Result<()> {
        let resp: MissingResponse = post(
            client,
            "/v1/media/missing",
            &MissingRequest {
                items: items.to_vec(),
            },
        )?;
        // Blobs to upload: (sha, staging key, request indices).
        let mut plans: Vec<(Hash, String, Vec<usize>)> = Vec::new();
        let mut reqs = Vec::new();
        for (h, item) in resp.items {
            match item {
                MissingItem::Present => {
                    self.device.set_media(&h, MEDIA_UPLOADED)?;
                    rep.already_on_server += 1;
                }
                MissingItem::TooLarge => rep.too_large.push(hex(&h)),
                MissingItem::Upload { staging_key, plan } => {
                    let Some(bytes) = self.blob_bytes(&h)? else {
                        continue;
                    };
                    let mut idx = Vec::new();
                    match plan {
                        UploadPlan::Single { url } => {
                            idx.push(reqs.len());
                            reqs.push(put(&url, bytes));
                        }
                        UploadPlan::Multipart {
                            part_bytes,
                            part_urls,
                            ..
                        } => {
                            let n = part_bytes.max(1) as usize;
                            for (i, url) in part_urls.iter().enumerate() {
                                let lo = (i * n).min(bytes.len());
                                let hi = (lo + n).min(bytes.len());
                                idx.push(reqs.len());
                                reqs.push(put(url, bytes[lo..hi].to_vec()));
                            }
                        }
                    }
                    plans.push((h, staging_key, idx));
                }
            }
        }
        if plans.is_empty() {
            return Ok(());
        }
        let done = transfer(client, reqs);
        let mut staged = Vec::new();
        for (h, key, idx) in plans {
            if idx.iter().all(|&i| done[i].is_some()) {
                staged.push((h, key));
            } else {
                rep.upload_failed.push(hex(&h));
            }
        }
        if staged.is_empty() {
            return Ok(());
        }
        let r: CommitResponse = post(
            client,
            "/v1/media/commit",
            &CommitRequest {
                staging_keys: staged.iter().map(|(_, k)| k.clone()).collect(),
            },
        )?;
        let results: BTreeMap<String, CommitResult> = r.results.into_iter().collect();
        for (h, key) in staged {
            if results.get(&key) == Some(&CommitResult::Stored) {
                self.device.set_media(&h, MEDIA_UPLOADED)?;
                rep.uploaded += 1;
            } else {
                rep.upload_failed.push(hex(&h));
            }
        }
        Ok(())
    }

    fn download_batch(
        &mut self,
        client: &mut dyn HttpClient,
        hashes: &[Hash],
        rep: &mut MediaSyncReport,
    ) -> Result<()> {
        let r: UrlsResponse = post(client, "/v1/media/urls", &UrlsRequest(hashes.to_vec()))?;
        let mut items = Vec::new();
        for (h, url) in r.0 {
            match url {
                Some(u) => items.push((h, u)),
                None => rep.unavailable.push(hex(&h)),
            }
        }
        let done = transfer(client, items.iter().map(|(_, u)| get(u)).collect());
        for ((h, _), r) in items.into_iter().zip(done) {
            match r {
                Some(r) if sha256(&r.body) == h => {
                    self.store_downloaded(&r.body)?;
                    rep.downloaded += 1;
                }
                _ => rep.download_failed.push(hex(&h)),
            }
        }
        Ok(())
    }

    /// Stores a downloaded blob, checked against its hash: it is on the
    /// server too.
    fn store_downloaded(&mut self, bytes: &[u8]) -> Result<()> {
        self.atomically(|s| s.store_blob(bytes, MEDIA_UPLOADED).map(|_| ()))
    }

    /// One blob on demand (a card shows a placeholder, §10): the local
    /// bytes, else a download checked against the hash. `None` when the
    /// server has no copy for this account yet.
    pub fn fetch_media(
        &mut self,
        client: &mut dyn HttpClient,
        sha256_hex: &str,
    ) -> Result<Option<Vec<u8>>> {
        if let Some(b) = self.get_media(sha256_hex)? {
            return Ok(Some(b));
        }
        let h = unhex(sha256_hex)
            .ok_or_else(|| Error::Invalid(format!("`{sha256_hex}` is not a SHA-256")))?;
        let r: UrlsResponse = post(client, "/v1/media/urls", &UrlsRequest(vec![h]))?;
        let Some(url) = r.0.into_iter().find(|(x, _)| *x == h).and_then(|(_, u)| u) else {
            return Ok(None);
        };
        let body = match transfer(client, vec![get(&url)]).pop().flatten() {
            Some(r) => r.body,
            None => {
                return Err(Error::Sync(inza_sync::Error::Network(
                    "media download failed".into(),
                )));
            }
        };
        if sha256(&body) != h {
            return Err(Error::Sync(inza_sync::Error::Invalid(
                "a downloaded media file does not match its SHA-256".into(),
            )));
        }
        self.store_downloaded(&body)?;
        Ok(Some(body))
    }
}
