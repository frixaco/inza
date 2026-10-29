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
//! The live socket (`GET /v1/sync/live`) and the media endpoints are not
//! wired here.

use ciborium::value::Value;
use inza_sync::device::Transport;
use inza_sync::protocol::{
    BucketDigests, BucketItems, Message, RepairReport, SnapshotInfo, SyncRequest, SyncResponse,
};
use inza_sync::types::Hash;
use inza_sync::{Error, Result, wire};

/// One HTTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// `Retry-After`, in milliseconds (429).
    pub retry_after_ms: Option<u64>,
}

/// One HTTP request to the sync server. The app adds the base URL and the
/// JWT. For `GET`, `body` is empty and `content_type` is `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    /// `GET` or `POST`.
    pub method: &'static str,
    pub path: String,
    pub content_type: Option<&'static str>,
    /// A `Range` header value (`bytes=a-b`), for snapshot downloads.
    pub range: Option<String>,
    pub body: Vec<u8>,
}

/// The app's HTTP stack: one blocking request. A failure to reach the
/// server is `Err(message)`.
pub trait HttpClient {
    fn request(&mut self, req: HttpRequest) -> std::result::Result<HttpResponse, String>;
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
