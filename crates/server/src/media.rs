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

use std::collections::{HashMap, HashSet};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use inza_core::media::{UrlsRequest, UrlsResponse};
use inza_sync::media::{
    self, CommitRequest, CommitResponse, CommitResult, MediaIndex, MissingRequest, ObjectStore,
};
use inza_sync::server::ServerError;
use inza_sync::types::{AccountId, Hash};

use crate::app::{AppState, cbor_response, decode_body, now_ms, parse_hash, srv, tri};
use crate::auth::Authed;
use crate::db::{AccountMediaView, PgMediaIndex};
use crate::s3::S3Store;

/// Items per request.
const MAX_MISSING: usize = 10_000;
const MAX_COMMIT: usize = 1000;
const MAX_URLS: usize = 1000;

fn storage<T>(r: inza_sync::Result<T>) -> Result<T, ServerError> {
    r.map_err(ServerError::Internal)
}

fn too_many() -> Response {
    (StatusCode::PAYLOAD_TOO_LARGE, "too many items").into_response()
}

pub async fn missing(
    State(st): State<AppState>,
    Authed(c): Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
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

pub async fn commit(
    State(st): State<AppState>,
    Authed(c): Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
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
            // A presigned PUT does not limit the size of the body: a staged
            // object of another size than the device declared is refused
            // before the server reads it into memory.
            let mut wrong_size = HashSet::new();
            for key in &req.staging_keys {
                if let Some(up) = storage(idx.upload(&c.account, key))? {
                    if let Some(id) = &up.multipart_id {
                        obj.finish_multipart(key, id, up.size);
                    }
                    if storage(obj.size(key))?.is_some_and(|n| n != up.size) {
                        storage(obj.delete(key))?;
                        storage(idx.delete_upload(&c.account, key))?;
                        wrong_size.insert(key.clone());
                    }
                    shas.insert(key.clone(), up.sha256);
                }
            }
            let rest = CommitRequest {
                staging_keys: req
                    .staging_keys
                    .iter()
                    .filter(|k| !wrong_size.contains(*k))
                    .cloned()
                    .collect(),
            };
            let mut done = storage(media::commit(
                &mut idx,
                &mut obj,
                &c.account,
                &rest,
                now_ms(),
            ))?
            .results
            .into_iter();
            let r = CommitResponse {
                results: req
                    .staging_keys
                    .iter()
                    .map(|k| match wrong_size.contains(k) {
                        true => (k.clone(), CommitResult::HashMismatch),
                        false => done.next().unwrap_or((k.clone(), CommitResult::Missing)),
                    })
                    .collect(),
            };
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
