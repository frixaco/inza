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
use inza_sync::device::{Next, Transport};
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

    fn send(&mut self, req: HttpRequest) -> Result<HttpResponse> {
        let r = self.client.request(req).map_err(Error::Network)?;
        if !matches!(r.status, 200 | 204 | 206) {
            return Err(Error::Http {
                status: r.status,
                retry_after_ms: r.retry_after_ms,
            });
        }
        Ok(r)
    }

    fn post(&mut self, path: &str, cbor: Vec<u8>) -> Result<HttpResponse> {
        let b = wire::encode_bytes(cbor);
        self.send(HttpRequest {
            method: "POST",
            path: path.to_string(),
            content_type: Some(b.content_type),
            range: None,
            body: b.bytes,
        })
    }

    fn get(&mut self, path: String, range: Option<String>) -> Result<HttpResponse> {
        self.send(HttpRequest {
            method: "GET",
            path,
            content_type: None,
            range,
            body: Vec::new(),
        })
    }

    fn decode<M: Message>(r: HttpResponse) -> Result<M> {
        wire::decode(&r.content_type, &r.body)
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

impl<C: HttpClient> Transport for HttpTransport<C> {
    fn sync(&mut self, req: &SyncRequest) -> Result<SyncResponse> {
        let r = self.post("/v1/sync", req.to_cbor())?;
        Self::decode(r)
    }

    fn snapshot_info(&mut self) -> Result<SnapshotInfo> {
        let r = self.get("/v1/snapshot".into(), None)?;
        Self::decode(r)
    }

    fn snapshot_range(&mut self, hash: &Hash, offset: u64, len: u64) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        let range = format!("bytes={}-{}", offset, offset + len - 1);
        Ok(self.get(format!("/v1/snapshot/{hex}"), Some(range))?.body)
    }

    fn bucket_digests(&mut self) -> Result<BucketDigests> {
        let r = self.get("/v1/sync/buckets".into(), None)?;
        Self::decode(r)
    }

    fn bucket_items(&mut self, buckets: &[u8]) -> Result<BucketItems> {
        let v = Value::Map(vec![(
            Value::Integer(0.into()),
            Value::Array(
                buckets
                    .iter()
                    .map(|b| Value::Integer((*b).into()))
                    .collect(),
            ),
        )]);
        let r = self.post("/v1/sync/buckets", inza_sync::cbor::to_bytes(&v))?;
        Self::decode(r)
    }

    fn report_repair(&mut self, report: &RepairReport) -> Result<()> {
        self.post("/v1/sync/repair", report.to_cbor()).map(|_| ())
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
