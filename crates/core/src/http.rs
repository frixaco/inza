//! A sync [`Transport`] over an app-provided HTTP client (mobile apps and
//! web pass their own HTTP stack; the JWT is the app's concern).
//!
//! The endpoints match `crates/server` (SYNC §6 names only `/v1/sync` and
//! `/v1/sync/live`; the rest follow the server's router). CBOR bodies use the
//! §12 wire format (`application/vnd.inza.sync+cbor`, zstd at 256 bytes or
//! more):
//!
//! | Method and path | Request | Response |
//! |---|---|---|
//! | `POST /v1/sync` | `SyncRequest` | `SyncResponse` |
//! | `GET /v1/snapshot` | none | `SnapshotInfo` |
//! | `GET /v1/snapshot/{hash hex}` + `Range: bytes=a-b` | none | raw bytes (206) |
//! | `GET /v1/sync/buckets` | none | `BucketDigests` |
//! | `POST /v1/sync/buckets` | `{0: [bucket, ...]}` | `BucketItems` |
//! | `POST /v1/sync/repair` | `RepairReport` | empty (204) |
//!
//! [`Store::sync`] runs a sync over a blocking [`HttpClient`];
//! [`Store::sync_job`] gives the same sync as steps ([`SyncJob`]), one
//! request at a time, for an app whose HTTP does not block.
//!
//! Media (SYNC §10) uses `POST /v1/media/missing`, `/v1/media/commit` and
//! `/v1/media/urls` on the server, and presigned `PUT` and `GET` requests to
//! absolute object-store URLs; [`crate::media`] has the flow and
//! [`HttpTransport::sync_media`] runs it.
//!
//! The live socket (`GET /v1/sync/live`, §8.7) belongs to the app's
//! WebSocket stack; the core makes and reads its messages:
//! [`Store::live_request`] gives the next request as one binary message,
//! and [`Store::live_message`] applies a message from the server (a reply
//! to that request, or a push). Anything but [`Next::Done`] means: run one
//! [`Store::sync`] over HTTP.

use ciborium::value::Value;
use inza_sync::device::{Next, SyncCall, SyncReply, SyncReport, Transport};
use inza_sync::protocol::{
    BucketDigests, BucketItems, Message, RepairReport, SnapshotInfo, SyncOk, SyncRequest,
    SyncResponse,
};
use inza_sync::types::Hash;
use inza_sync::{Error, Result, wire};

use crate::Store;
use crate::media::{MediaSyncOptions, MediaSyncReport};

/// One HTTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// `Retry-After`, in milliseconds (429).
    pub retry_after_ms: Option<u64>,
}

/// One HTTP request.
///
/// - A server path (`/v1/...`): the app adds the base URL and the JWT.
/// - An absolute URL (`path` starts with `https://` or `http://`, see
///   [`HttpRequest::is_absolute`]): a presigned object-store URL for media.
///   The app sends it as it is, with no base URL and **no**
///   `Authorization` header (the URL carries its own signature; S3 refuses
///   a second one, and the JWT must not leave for the object store).
///
/// For `GET`, `body` is empty and `content_type` is `None`. A `PUT` (media
/// upload, absolute URLs only) has a body and no `content_type`: the app
/// sends no `Content-Type` header, or a neutral one, since the URL is
/// signed without it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    /// `GET`, `POST`, or `PUT` (absolute URLs only).
    pub method: &'static str,
    /// A server path, or an absolute URL.
    pub path: String,
    pub content_type: Option<&'static str>,
    /// A `Range` header value (`bytes=a-b`), for snapshot downloads.
    pub range: Option<String>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    /// True when `path` is an absolute URL (`https://…` or `http://…`)
    /// rather than a path on the sync server.
    pub fn is_absolute(&self) -> bool {
        self.path.starts_with("https://") || self.path.starts_with("http://")
    }
}

/// The app's HTTP stack: one blocking request. A failure to reach the
/// server is `Err(message)`.
pub trait HttpClient {
    fn request(&mut self, req: HttpRequest) -> std::result::Result<HttpResponse, String>;

    /// Independent media transfers (absolute URLs, at most
    /// [`inza_sync::media::PARALLEL_TRANSFERS`] at a time, §10). The results
    /// are in the order of `reqs`. The default runs them one after another;
    /// a client that can should run them in parallel.
    fn request_many(
        &mut self,
        reqs: Vec<HttpRequest>,
    ) -> Vec<std::result::Result<HttpResponse, String>> {
        reqs.into_iter().map(|r| self.request(r)).collect()
    }
}

pub struct HttpTransport<C: HttpClient> {
    pub client: C,
}

impl<C: HttpClient> HttpTransport<C> {
    pub fn new(client: C) -> Self {
        HttpTransport { client }
    }

    /// Media sync after an event sync ([`Store::sync_media`]).
    pub fn sync_media(
        &mut self,
        store: &mut Store,
        opts: &MediaSyncOptions,
    ) -> crate::Result<MediaSyncReport> {
        store.sync_media(&mut self.client, opts)
    }

    /// One blob on demand ([`Store::fetch_media`]).
    pub fn fetch_media(
        &mut self,
        store: &mut Store,
        sha256_hex: &str,
    ) -> crate::Result<Option<Vec<u8>>> {
        store.fetch_media(&mut self.client, sha256_hex)
    }
}

impl<C: HttpClient> HttpTransport<C> {
    fn call(&mut self, call: SyncCall) -> Result<SyncReply> {
        let (req, expect) = http_call(&call);
        reply(expect, self.client.request(req))
    }
}

/// A [`SyncReply`] of the wrong kind cannot come from [`reply`].
fn wrong() -> Error {
    Error::Invalid("the reply does not match the sync request".into())
}

impl<C: HttpClient> Transport for HttpTransport<C> {
    fn sync(&mut self, req: &SyncRequest) -> Result<SyncResponse> {
        match self.call(SyncCall::Sync(req.clone()))? {
            SyncReply::Sync(r) => Ok(r),
            _ => Err(wrong()),
        }
    }

    fn snapshot_info(&mut self) -> Result<SnapshotInfo> {
        match self.call(SyncCall::SnapshotInfo)? {
            SyncReply::SnapshotInfo(r) => Ok(r),
            _ => Err(wrong()),
        }
    }

    fn snapshot_range(&mut self, hash: &Hash, offset: u64, len: u64) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        match self.call(SyncCall::SnapshotRange {
            hash: *hash,
            offset,
            len,
        })? {
            SyncReply::SnapshotRange(r) => Ok(r),
            _ => Err(wrong()),
        }
    }

    fn bucket_digests(&mut self) -> Result<BucketDigests> {
        match self.call(SyncCall::BucketDigests)? {
            SyncReply::BucketDigests(r) => Ok(r),
            _ => Err(wrong()),
        }
    }

    fn bucket_items(&mut self, buckets: &[u8]) -> Result<BucketItems> {
        match self.call(SyncCall::BucketItems(buckets.to_vec()))? {
            SyncReply::BucketItems(r) => Ok(r),
            _ => Err(wrong()),
        }
    }

    fn report_repair(&mut self, report: &RepairReport) -> Result<()> {
        self.call(SyncCall::ReportRepair(report.clone()))
            .map(|_| ())
    }
}

/// What the reply to a request decodes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expect {
    Sync,
    SnapshotInfo,
    SnapshotRange,
    BucketDigests,
    BucketItems,
    ReportRepair,
}

fn post(path: &str, cbor: Vec<u8>) -> HttpRequest {
    let b = wire::encode_bytes(cbor);
    HttpRequest {
        method: "POST",
        path: path.to_string(),
        content_type: Some(b.content_type),
        range: None,
        body: b.bytes,
    }
}

fn get(path: String, range: Option<String>) -> HttpRequest {
    HttpRequest {
        method: "GET",
        path,
        content_type: None,
        range,
        body: Vec::new(),
    }
}

/// The HTTP request of a sync call (the endpoints in the module docs).
fn http_call(call: &SyncCall) -> (HttpRequest, Expect) {
    match call {
        SyncCall::Sync(r) => (post("/v1/sync", r.to_cbor()), Expect::Sync),
        SyncCall::SnapshotInfo => (get("/v1/snapshot".into(), None), Expect::SnapshotInfo),
        SyncCall::SnapshotRange { hash, offset, len } => {
            let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
            // `len` is at least 1 (a job asks for whole chunks).
            let range = format!("bytes={}-{}", offset, offset + (*len).max(1) - 1);
            (
                get(format!("/v1/snapshot/{hex}"), Some(range)),
                Expect::SnapshotRange,
            )
        }
        SyncCall::BucketDigests => (get("/v1/sync/buckets".into(), None), Expect::BucketDigests),
        SyncCall::BucketItems(buckets) => {
            let v = Value::Map(vec![(
                Value::Integer(0.into()),
                Value::Array(
                    buckets
                        .iter()
                        .map(|b| Value::Integer((*b).into()))
                        .collect(),
                ),
            )]);
            (
                post("/v1/sync/buckets", inza_sync::cbor::to_bytes(&v)),
                Expect::BucketItems,
            )
        }
        SyncCall::ReportRepair(r) => (post("/v1/sync/repair", r.to_cbor()), Expect::ReportRepair),
    }
}

/// Decodes the reply to a request of [`http_call`]. A failure to reach the
/// server is [`Error::Network`]; a status other than 200, 204 and 206 is
/// [`Error::Http`].
fn reply(expect: Expect, r: std::result::Result<HttpResponse, String>) -> Result<SyncReply> {
    let r = r.map_err(Error::Network)?;
    if !matches!(r.status, 200 | 204 | 206) {
        return Err(Error::Http {
            status: r.status,
            retry_after_ms: r.retry_after_ms,
        });
    }
    fn decode<M: Message>(r: HttpResponse) -> Result<M> {
        wire::decode(&r.content_type, &r.body)
    }
    Ok(match expect {
        Expect::Sync => SyncReply::Sync(decode(r)?),
        Expect::SnapshotInfo => SyncReply::SnapshotInfo(decode(r)?),
        Expect::SnapshotRange => SyncReply::SnapshotRange(r.body),
        Expect::BucketDigests => SyncReply::BucketDigests(decode(r)?),
        Expect::BucketItems => SyncReply::BucketItems(decode(r)?),
        Expect::ReportRepair => SyncReply::ReportRepair,
    })
}

/// A sync (§8.5) as HTTP steps, for an app whose HTTP does not block (the
/// web worker): the same rounds, snapshots, new device IDs, and repairs as
/// [`Store::sync`], one request at a time. Loop: [`SyncJob::next`] gives
/// the request to send (`None`: done), and [`SyncJob::answer`] takes its
/// response (`Err`: the server could not be reached). The requests follow
/// the rules of [`HttpRequest`] (server paths only). Each step is short and
/// holds no transaction, so other operations of the store run between
/// steps. Do not send a live request ([`Store::live_request`]) while a job
/// waits for a response: only one sync request is in flight per device.
///
/// A failed request, or a response with a status other than 200, 204, and
/// 206, ends the job with that error (`Error::Sync` with
/// [`Error::Network`] or [`Error::Http`], whose `retry_after_ms` is the
/// 429 `Retry-After`); retry later with backoff (§9.7).
pub struct SyncJob {
    job: inza_sync::device::SyncJob,
    expect: Option<Expect>,
}

impl Store {
    /// Starts a sync as steps ([`SyncJob`]).
    pub fn sync_job(&mut self) -> SyncJob {
        SyncJob {
            job: self.device().sync_job(),
            expect: None,
        }
    }
}

impl SyncJob {
    /// What the job did so far.
    pub fn report(&self) -> &SyncReport {
        self.job.report()
    }

    /// True when [`SyncJob::next`] has nothing left to send.
    pub fn is_done(&self) -> bool {
        self.job.is_done()
    }

    /// The request to send now, or `None` when the sync is done. Pass its
    /// response to [`SyncJob::answer`] before the next call.
    pub fn next(&mut self, store: &mut Store) -> crate::Result<Option<HttpRequest>> {
        Ok(self.job.next(store.device_mut())?.map(|call| {
            let (req, expect) = http_call(&call);
            self.expect = Some(expect);
            req
        }))
    }

    /// Takes the response to the request of the last [`SyncJob::next`].
    pub fn answer(
        &mut self,
        store: &mut Store,
        response: std::result::Result<HttpResponse, String>,
    ) -> crate::Result<()> {
        let Some(expect) = self.expect.take() else {
            return Err(crate::Error::Invalid(
                "no sync request is waiting for an answer".into(),
            ));
        };
        let r = reply(expect, response);
        Ok(self.job.answer(store.device_mut(), r)?)
    }
}

impl Store {
    /// The next sync request as one live-channel message (§8.7, §12 wire
    /// format, zstd at 256 bytes or more): send it as a binary WebSocket
    /// message on `GET /v1/sync/live`. The socket starts pushing after the
    /// first one. Only one request is in flight per device (§8.5): wait for
    /// its reply, or run [`Store::sync`], before the next.
    pub fn live_request(&mut self) -> crate::Result<Vec<u8>> {
        let req = self.device_mut().build_request()?;
        Ok(wire::encode(&req).bytes)
    }

    /// Applies one live-channel message from the server: a reply to
    /// [`Store::live_request`] (a `SyncResponse`), or a push (a bare
    /// `SyncOk`, applied only if its `from_cursor` is the device cursor,
    /// §8.5). [`Next::Done`]: applied, nothing left. Else run one
    /// [`Store::sync`] over HTTP, which also handles snapshots, new device
    /// IDs, repairs, backoff ([`Next::Backoff`]), and a pulled kind that
    /// needs a newer app ([`Next::Blocked`]).
    pub fn live_message(&mut self, bytes: &[u8]) -> crate::Result<Next> {
        let ct = wire::message_content_type(bytes);
        let cbor = wire::decode_bytes(ct, bytes)?;
        let v = inza_sync::cbor::from_bytes(&cbor)?;
        // A reply has an integer at key 0; a push has the epoch (bytes).
        let reply = matches!(
            &v,
            Value::Map(m) if m.iter().any(|(k, v)| *k == Value::Integer(0.into()) && matches!(v, Value::Integer(_)))
        );
        let dev = self.device_mut();
        Ok(if reply {
            dev.handle_response(SyncResponse::from_value(v)?)?
        } else {
            dev.handle_live(SyncOk::from_value(v)?)?
        })
    }
}

/// The name of a [`Next`] for bindings: `done`, `again`, `snapshot`,
/// `reidentify`, `repair`, `backoff`, `blocked`.
pub fn next_name(n: Next) -> &'static str {
    match n {
        Next::Done => "done",
        Next::Again => "again",
        Next::Snapshot => "snapshot",
        Next::Reidentify(_) => "reidentify",
        Next::Repair => "repair",
        Next::Backoff => "backoff",
        Next::Blocked => "blocked",
    }
}
