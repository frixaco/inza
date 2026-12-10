//! Media (SYNC_DESIGN §10): content-addressed blobs in object storage.
//!
//! | Route | Use |
//! |---|---|
//! | `POST /v1/media/missing` | Which blobs are missing, with presigned PUT URLs to staging keys. |
//! | `POST /v1/media/commit` | Checks and stores staged uploads. |
//! | `POST /v1/media/urls` | Presigned GET URLs. Body: CBOR `{0: [sha256, ...]}`; response `{0: [[sha256, url or null], ...]}`. |
//! | `GET /v1/media/{sha256}` | 302 redirect to a presigned GET URL. |
//!
//! Access (`0003_account_media.sql`): an account may read a blob only when
//! it references the blob and has shown that it has the bytes (it uploaded
//! them, or the server stored them for it). Any other hash gets `null` or
//! 404, the same answer as a blob that does not exist, so an account cannot
//! learn whether another account has a blob.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use inza_core::media::{UrlsRequest, UrlsResponse};
use inza_sync::media::{
    self, CommitRequest, CommitResult, MAX_BLOB_BYTES, MediaIndex, MissingRequest, ObjectStore,
};
use inza_sync::server::ServerError;
use inza_sync::types::{AccountId, Hash};

use crate::app::{AppState, cbor_response, decode_body, parse_hash, srv, too_many, tri};
use crate::auth::Authed;
use crate::db::{AccountMediaView, PgMediaIndex};
use crate::now_ms;
use crate::s3::S3Store;

/// Items per request (SYNC_DESIGN sets no limit; these bound the work of
/// one request).
const MAX_MISSING: usize = 10_000;
const MAX_COMMIT: usize = 1000;
const MAX_URLS: usize = 1000;

fn storage<T>(r: inza_sync::Result<T>) -> Result<T, ServerError> {
    r.map_err(ServerError::Internal)
}

pub async fn missing(
    State(st): State<AppState>,
    Authed(c): Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    srv!(st.check_rate(&c.account));
    let req: MissingRequest = tri!(decode_body(&headers, &body));
    if req.items.len() > MAX_MISSING {
        return too_many();
    }
    let (mut idx, mut obj) = (st.store().media(), st.objects().clone());
    let r = srv!(
        st.blocking(move |_| {
            let mut uuid = || *uuid::Uuid::new_v4().as_bytes();
            // "Present" only for blobs that this account uploaded.
            let mut view = AccountMediaView {
                idx: &mut idx,
                account: c.account.clone(),
            };
            storage(media::missing(
                &mut view,
                &mut obj,
                &c.account,
                &req,
                now_ms(),
                &mut uuid,
            ))
        })
        .await
    );
    cbor_response(&r)
}

/// The object store as [`media::commit`] uses it (§10 upload step 4). A
/// staged object stays writable through its presigned PUT URL until the URL
/// expires, and the URL does not limit the size, so the commit does not
/// trust the staged object from one step to the next:
///
/// - `get` reads at most one byte more than the declared size: a larger
///   object never fills memory, and it fails the hash check;
/// - `copy_if_absent` stores the bytes that `get` returned and the commit
///   checked, not what the staging key holds by then. So a wrong file never
///   becomes a blob. First it restarts the blob's delete delay
///   ([`PgMediaIndex::touch`]), so that the blob is not collected while the
///   commit records it as stored.
struct CommitStore<'a> {
    obj: &'a mut S3Store,
    idx: PgMediaIndex,
    now: i64,
    /// SHA-256 per staging key.
    shas: &'a HashMap<String, Hash>,
    /// Declared size per staging key.
    sizes: HashMap<String, u64>,
    /// The bytes that `get` returned, per staging key.
    read: HashMap<String, Vec<u8>>,
}

impl ObjectStore for CommitStore<'_> {
    fn get(&mut self, key: &str) -> inza_sync::Result<Option<Vec<u8>>> {
        let max = self
            .sizes
            .get(key)
            .copied()
            .unwrap_or(MAX_BLOB_BYTES)
            .min(MAX_BLOB_BYTES)
            + 1;
        let bytes = self.obj.get_limited(key, max)?;
        if let Some(b) = &bytes {
            self.read.insert(key.to_string(), b.clone());
        }
        Ok(bytes)
    }

    fn exists(&mut self, key: &str) -> inza_sync::Result<bool> {
        self.obj.exists(key)
    }

    fn delete(&mut self, key: &str) -> inza_sync::Result<()> {
        self.obj.delete(key)
    }

    fn copy_if_absent(&mut self, from: &str, to: &str) -> inza_sync::Result<bool> {
        let bytes = self.read.remove(from).ok_or_else(|| {
            inza_sync::Error::Storage(format!("commit: {from} was not read before the copy"))
        })?;
        if let Some(sha) = self.shas.get(from) {
            self.idx.touch(sha, self.now)?;
        }
        self.obj.put_if_absent(to, bytes)
    }

    fn presign_put(&mut self, key: &str, ttl_s: u64) -> inza_sync::Result<String> {
        self.obj.presign_put(key, ttl_s)
    }

    fn presign_get(&mut self, key: &str, ttl_s: u64) -> inza_sync::Result<String> {
        self.obj.presign_get(key, ttl_s)
    }

    fn create_multipart(&mut self, key: &str) -> inza_sync::Result<String> {
        self.obj.create_multipart(key)
    }

    fn presign_part(
        &mut self,
        key: &str,
        upload_id: &str,
        part: u32,
        ttl_s: u64,
    ) -> inza_sync::Result<String> {
        self.obj.presign_part(key, upload_id, part, ttl_s)
    }

    fn list(&mut self, prefix: &str) -> inza_sync::Result<Vec<String>> {
        self.obj.list(prefix)
    }
}

pub async fn commit(
    State(st): State<AppState>,
    Authed(c): Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    srv!(st.check_rate(&c.account));
    let req: CommitRequest = tri!(decode_body(&headers, &body));
    if req.staging_keys.len() > MAX_COMMIT {
        return too_many();
    }
    let (mut idx, mut obj) = (st.store().media(), st.objects().clone());
    let r = srv!(
        st.blocking(move |_| {
            // A device cannot sign CompleteMultipartUpload; the server
            // completes multipart uploads before the check.
            let mut shas = HashMap::new();
            let mut sizes = HashMap::new();
            for key in &req.staging_keys {
                if let Some(up) = storage(idx.upload(&c.account, key))? {
                    if let Some(id) = &up.multipart_id {
                        obj.finish_multipart(key, id, up.size);
                    }
                    shas.insert(key.clone(), up.sha256);
                    sizes.insert(key.clone(), up.size);
                }
            }
            let now = now_ms();
            let mut store = CommitStore {
                obj: &mut obj,
                idx: idx.clone(),
                now,
                shas: &shas,
                sizes,
                read: HashMap::new(),
            };
            let r = storage(media::commit(&mut idx, &mut store, &c.account, &req, now))?;
            // The account showed that it has these bytes: it may read the blob.
            for (key, res) in &r.results {
                if *res == CommitResult::Stored
                    && let Some(sha) = shas.get(key)
                {
                    storage(idx.mark_uploaded(&c.account, sha))?;
                }
            }
            Ok(r)
        })
        .await
    );
    cbor_response(&r)
}

/// Presigned GET URLs for the blobs of `hashes` that the account may read;
/// `None` for the others.
fn readable_urls(
    idx: &mut PgMediaIndex,
    obj: &mut S3Store,
    account: &AccountId,
    hashes: Vec<Hash>,
) -> Result<Vec<(Hash, Option<String>)>, ServerError> {
    let ok = storage(idx.readable_by(account, &hashes))?;
    let mut out = Vec::with_capacity(hashes.len());
    for h in hashes {
        let url = if ok.contains(&h) {
            storage(media::download_url(idx, obj, &h))?
        } else {
            None
        };
        out.push((h, url));
    }
    Ok(out)
}

pub async fn urls(
    State(st): State<AppState>,
    Authed(c): Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    srv!(st.check_rate(&c.account));
    let UrlsRequest(hashes) = tri!(decode_body(&headers, &body));
    if hashes.len() > MAX_URLS {
        return too_many();
    }
    let (mut idx, mut obj) = (st.store().media(), st.objects().clone());
    let r = srv!(
        st.blocking(move |_| Ok(UrlsResponse(readable_urls(
            &mut idx, &mut obj, &c.account, hashes
        )?)))
        .await
    );
    cbor_response(&r)
}

pub async fn get(
    State(st): State<AppState>,
    Authed(c): Authed,
    Path(sha): Path<String>,
) -> Response {
    srv!(st.check_rate(&c.account));
    let Some(h) = parse_hash(&sha) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (mut idx, mut obj) = (st.store().media(), st.objects().clone());
    let url = srv!(
        st.blocking(
            move |_| Ok(readable_urls(&mut idx, &mut obj, &c.account, vec![h])?
                .pop()
                .and_then(|(_, u)| u))
        )
        .await
    );
    match url {
        Some(u) => (StatusCode::FOUND, [(LOCATION, u)]).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
