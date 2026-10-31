//! Media (§10): content-addressed blobs, staged uploads with SHA-256 check,
//! reference counting with a 30-day delete delay.
//!
//! The logic runs over two traits: [`ObjectStore`] (S3-compatible storage)
//! and [`MediaIndex`] (the `media_blobs` and `media_uploads` tables). The
//! in-memory implementations serve tests and the simulation.

use std::collections::BTreeMap;

use ciborium::value::Value;

use crate::cbor::{self, MapR, MapW, as_array, uint};
use crate::error::{Error, Result, decode_err};
use crate::protocol::Message;
use crate::types::{AccountId, Hash, hex, sha256};

/// Maximum size of one media file.
pub const MAX_BLOB_BYTES: u64 = 100 * 1024 * 1024;
/// Files larger than this use multipart upload.
pub const MULTIPART_MIN_BYTES: u64 = 16 * 1024 * 1024;
/// Part size of a multipart upload.
pub const PART_BYTES: u64 = 8 * 1024 * 1024;
/// A blob is deleted when its reference count has been 0 this long.
pub const DELETE_DELAY_MS: i64 = 30 * 24 * 3600 * 1000;
/// Staged uploads older than this are deleted.
pub const STAGING_TTL_MS: i64 = 7 * 24 * 3600 * 1000;
/// Lifetime of a presigned URL.
pub const URL_TTL_S: u64 = 3600;
/// Parallel uploads and downloads per device.
pub const PARALLEL_TRANSFERS: usize = 6;
/// The device prefetches media for cards due within this time, on Wi-Fi.
pub const PREFETCH_MS: i64 = 7 * 24 * 3600 * 1000;

/// Object key of a blob.
pub fn blob_key(sha: &Hash) -> String {
    format!("blobs/{}", hex(sha))
}

/// Object key of a staged upload.
pub fn staging_key(account: &AccountId, uuid: &[u8; 16]) -> String {
    format!("uploads/{}/{}", account.0, uuid::Uuid::from_bytes(*uuid))
}

/// S3-compatible object storage.
pub trait ObjectStore {
    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>>;
    fn exists(&mut self, key: &str) -> Result<bool>;
    fn delete(&mut self, key: &str) -> Result<()>;
    /// Copies `from` to `to` only if `to` does not exist. Returns true when
    /// it copied.
    fn copy_if_absent(&mut self, from: &str, to: &str) -> Result<bool>;
    fn presign_put(&mut self, key: &str, ttl_s: u64) -> Result<String>;
    fn presign_get(&mut self, key: &str, ttl_s: u64) -> Result<String>;
    fn create_multipart(&mut self, key: &str) -> Result<String>;
    fn presign_part(&mut self, key: &str, upload_id: &str, part: u32, ttl_s: u64)
    -> Result<String>;
    /// Keys under a prefix.
    fn list(&mut self, prefix: &str) -> Result<Vec<String>>;
}

/// A row of `media_blobs(sha256, size, ref_count, zero_since)`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BlobRow {
    pub sha256: Hash,
    /// Set when the blob is stored under `blobs/`.
    pub size: Option<u64>,
    pub ref_count: i64,
    /// Time when `ref_count` became 0.
    pub zero_since: Option<i64>,
}

/// A row of `media_uploads(account_id, staging_key, sha256, created_at)`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UploadRow {
    pub account: AccountId,
    pub staging_key: String,
    pub sha256: Hash,
    pub size: u64,
    pub created_at: i64,
    pub multipart_id: Option<String>,
}

/// The media tables.
pub trait MediaIndex {
    fn blob(&mut self, sha: &Hash) -> Result<Option<BlobRow>>;
    fn put_blob(&mut self, row: &BlobRow) -> Result<()>;
    fn delete_blob(&mut self, sha: &Hash) -> Result<()>;
    /// Blobs with `ref_count = 0` and `zero_since <= before`.
    fn unreferenced(&mut self, before: i64) -> Result<Vec<BlobRow>>;
    fn put_upload(&mut self, row: &UploadRow) -> Result<()>;
    fn upload(&mut self, account: &AccountId, key: &str) -> Result<Option<UploadRow>>;
    fn delete_upload(&mut self, account: &AccountId, key: &str) -> Result<()>;
    fn uploads_before(&mut self, before: i64) -> Result<Vec<UploadRow>>;

    /// Changes a reference count. In Postgres this is one `UPDATE … SET
    /// ref_count = ref_count + $1, zero_since = CASE …` in the sync
    /// transaction.
    fn adjust_ref(&mut self, sha: &Hash, delta: i64, now: i64) -> Result<()> {
        let mut row = self.blob(sha)?.unwrap_or(BlobRow {
            sha256: *sha,
            size: None,
            ref_count: 0,
            zero_since: Some(now),
        });
        row.ref_count += delta;
        if row.ref_count < 0 {
            return Err(Error::Storage(format!(
                "negative ref count for {}",
                hex(sha)
            )));
        }
        if row.ref_count > 0 {
            row.zero_since = None;
        } else if delta != 0 || row.zero_since.is_none() {
            row.zero_since = Some(now);
        }
        self.put_blob(&row)
    }
}

/// In-memory [`MediaIndex`].
#[derive(Clone, Debug, Default)]
pub struct MemMediaIndex {
    pub blobs: BTreeMap<Hash, BlobRow>,
    pub uploads: BTreeMap<(AccountId, String), UploadRow>,
}

impl MediaIndex for MemMediaIndex {
    fn blob(&mut self, sha: &Hash) -> Result<Option<BlobRow>> {
        Ok(self.blobs.get(sha).cloned())
    }

    fn put_blob(&mut self, row: &BlobRow) -> Result<()> {
        self.blobs.insert(row.sha256, row.clone());
        Ok(())
    }

    fn delete_blob(&mut self, sha: &Hash) -> Result<()> {
        self.blobs.remove(sha);
        Ok(())
    }

    fn unreferenced(&mut self, before: i64) -> Result<Vec<BlobRow>> {
        Ok(self
            .blobs
            .values()
            .filter(|b| b.ref_count == 0 && b.zero_since.is_some_and(|z| z <= before))
            .cloned()
            .collect())
    }

    fn put_upload(&mut self, row: &UploadRow) -> Result<()> {
        self.uploads
            .insert((row.account.clone(), row.staging_key.clone()), row.clone());
        Ok(())
    }

    fn upload(&mut self, account: &AccountId, key: &str) -> Result<Option<UploadRow>> {
        Ok(self
            .uploads
            .get(&(account.clone(), key.to_string()))
            .cloned())
    }

    fn delete_upload(&mut self, account: &AccountId, key: &str) -> Result<()> {
        self.uploads.remove(&(account.clone(), key.to_string()));
        Ok(())
    }

    fn uploads_before(&mut self, before: i64) -> Result<Vec<UploadRow>> {
        Ok(self
            .uploads
            .values()
            .filter(|u| u.created_at < before)
            .cloned()
            .collect())
    }
}

/// In-memory [`ObjectStore`]. Presigned URLs are `mem://put/{key}` and
/// `mem://get/{key}`; [`MemObjectStore::put_url`] plays the device's upload.
#[derive(Clone, Debug, Default)]
pub struct MemObjectStore {
    pub objects: BTreeMap<String, Vec<u8>>,
    parts: BTreeMap<(String, String), BTreeMap<u32, Vec<u8>>>,
    next_upload: u64,
}

impl MemObjectStore {
    /// A device's PUT to a presigned URL.
    pub fn put_url(&mut self, url: &str, bytes: &[u8]) -> Result<()> {
        if let Some(key) = url.strip_prefix("mem://put/") {
            if key.starts_with("blobs/") {
                return Err(Error::Storage("no URL writes to blobs/".into()));
            }
            self.objects.insert(key.to_string(), bytes.to_vec());
            return Ok(());
        }
        if let Some(rest) = url.strip_prefix("mem://part/") {
            let mut it = rest.splitn(3, '/');
            let (Some(id), Some(part), Some(key)) = (it.next(), it.next(), it.next()) else {
                return Err(Error::Storage("bad part URL".into()));
            };
            let part: u32 = part
                .parse()
                .map_err(|_| Error::Storage("bad part".into()))?;
            self.parts
                .get_mut(&(key.to_string(), id.to_string()))
                .ok_or_else(|| Error::Storage("no such multipart upload".into()))?
                .insert(part, bytes.to_vec());
            return Ok(());
        }
        Err(Error::Storage("not a PUT URL".into()))
    }

    /// A device's GET from a presigned URL.
    pub fn get_url(&self, url: &str) -> Option<Vec<u8>> {
        self.objects.get(url.strip_prefix("mem://get/")?).cloned()
    }

    /// Completes a multipart upload (S3 CompleteMultipartUpload).
    pub fn complete_multipart(&mut self, key: &str, upload_id: &str) -> Result<()> {
        let parts = self
            .parts
            .remove(&(key.to_string(), upload_id.to_string()))
            .ok_or_else(|| Error::Storage("no such multipart upload".into()))?;
        let mut all = Vec::new();
        for (_, p) in parts {
            all.extend(p);
        }
        self.objects.insert(key.to_string(), all);
        Ok(())
    }
}

impl ObjectStore for MemObjectStore {
    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.objects.get(key).cloned())
    }

    fn exists(&mut self, key: &str) -> Result<bool> {
        Ok(self.objects.contains_key(key))
    }

    fn delete(&mut self, key: &str) -> Result<()> {
        self.objects.remove(key);
        Ok(())
    }

    fn copy_if_absent(&mut self, from: &str, to: &str) -> Result<bool> {
        if self.objects.contains_key(to) {
            return Ok(false);
        }
        let b = self
            .objects
            .get(from)
            .cloned()
            .ok_or_else(|| Error::Storage("no source".into()))?;
        self.objects.insert(to.to_string(), b);
        Ok(true)
    }

    fn presign_put(&mut self, key: &str, _: u64) -> Result<String> {
        Ok(format!("mem://put/{key}"))
    }

    fn presign_get(&mut self, key: &str, _: u64) -> Result<String> {
        Ok(format!("mem://get/{key}"))
    }

    fn create_multipart(&mut self, key: &str) -> Result<String> {
        self.next_upload += 1;
        let id = format!("mp{}", self.next_upload);
        self.parts
            .insert((key.to_string(), id.clone()), BTreeMap::new());
        Ok(id)
    }

    fn presign_part(&mut self, key: &str, upload_id: &str, part: u32, _: u64) -> Result<String> {
        Ok(format!("mem://part/{upload_id}/{part}/{key}"))
    }

    fn list(&mut self, prefix: &str) -> Result<Vec<String>> {
        Ok(self
            .objects
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }
}

/// How a device uploads one file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum UploadPlan {
    Single {
        url: String,
    },
    Multipart {
        upload_id: String,
        part_bytes: u64,
        part_urls: Vec<String>,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MissingItem {
    /// The blob exists; nothing to upload.
    Present,
    Upload {
        staging_key: String,
        plan: UploadPlan,
    },
    TooLarge,
}

/// Request: which of these blobs are missing? (§10 upload step 1)
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MissingRequest {
    pub items: Vec<(Hash, u64)>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MissingResponse {
    pub items: Vec<(Hash, MissingItem)>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommitRequest {
    pub staging_keys: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum CommitResult {
    Stored = 0,
    /// The staged object does not match its SHA-256. It was deleted.
    HashMismatch = 1,
    /// No staged object or no upload row.
    Missing = 2,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommitResponse {
    pub results: Vec<(String, CommitResult)>,
}

/// What [`gc`] removed.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GcReport {
    pub blobs_deleted: Vec<Hash>,
    pub uploads_deleted: Vec<String>,
}

/// Upload step 1 and 2: returns, per blob, whether it is present or where
/// to upload it. `uuid` gives a fresh random UUID per staging key.
pub fn missing(
    idx: &mut dyn MediaIndex,
    obj: &mut dyn ObjectStore,
    account: &AccountId,
    req: &MissingRequest,
    now: i64,
    uuid: &mut dyn FnMut() -> [u8; 16],
) -> Result<MissingResponse> {
    let mut items = Vec::new();
    for (sha, size) in &req.items {
        if *size > MAX_BLOB_BYTES {
            items.push((*sha, MissingItem::TooLarge));
            continue;
        }
        if idx.blob(sha)?.is_some_and(|b| b.size.is_some()) {
            items.push((*sha, MissingItem::Present));
            continue;
        }
        let key = staging_key(account, &uuid());
        let (plan, multipart_id) = if *size > MULTIPART_MIN_BYTES {
            let id = obj.create_multipart(&key)?;
            let parts = size.div_ceil(PART_BYTES) as u32;
            let urls = (1..=parts)
                .map(|p| obj.presign_part(&key, &id, p, URL_TTL_S))
                .collect::<Result<Vec<_>>>()?;
            (
                UploadPlan::Multipart {
                    upload_id: id.clone(),
                    part_bytes: PART_BYTES,
                    part_urls: urls,
                },
                Some(id),
            )
        } else {
            (
                UploadPlan::Single {
                    url: obj.presign_put(&key, URL_TTL_S)?,
                },
                None,
            )
        };
        idx.put_upload(&UploadRow {
            account: account.clone(),
            staging_key: key.clone(),
            sha256: *sha,
            size: *size,
            created_at: now,
            multipart_id,
        })?;
        items.push((
            *sha,
            MissingItem::Upload {
                staging_key: key,
                plan,
            },
        ));
    }
    Ok(MissingResponse { items })
}

/// Upload step 4 (`POST /v1/media/commit`): checks the SHA-256 of each
/// staged object, copies it to `blobs/{sha256}` only if absent, and deletes
/// the staged object.
pub fn commit(
    idx: &mut dyn MediaIndex,
    obj: &mut dyn ObjectStore,
    account: &AccountId,
    req: &CommitRequest,
    now: i64,
) -> Result<CommitResponse> {
    let mut results = Vec::new();
    for key in &req.staging_keys {
        let Some(up) = idx.upload(account, key)? else {
            results.push((key.clone(), CommitResult::Missing));
            continue;
        };
        let Some(bytes) = obj.get(key)? else {
            results.push((key.clone(), CommitResult::Missing));
            continue;
        };
        if sha256(&bytes) != up.sha256 || bytes.len() as u64 > MAX_BLOB_BYTES {
            obj.delete(key)?;
            idx.delete_upload(account, key)?;
            results.push((key.clone(), CommitResult::HashMismatch));
            continue;
        }
        obj.copy_if_absent(key, &blob_key(&up.sha256))?;
        let mut row = idx.blob(&up.sha256)?.unwrap_or(BlobRow {
            sha256: up.sha256,
            size: None,
            ref_count: 0,
            zero_since: Some(now),
        });
        row.size = Some(bytes.len() as u64);
        if row.ref_count == 0 && row.zero_since.is_none() {
            row.zero_since = Some(now);
        }
        idx.put_blob(&row)?;
        obj.delete(key)?;
        idx.delete_upload(account, key)?;
        results.push((key.clone(), CommitResult::Stored));
    }
    Ok(CommitResponse { results })
}

/// A presigned GET URL for a stored blob.
pub fn download_url(
    idx: &mut dyn MediaIndex,
    obj: &mut dyn ObjectStore,
    sha: &Hash,
) -> Result<Option<String>> {
    if !idx.blob(sha)?.is_some_and(|b| b.size.is_some()) {
        return Ok(None);
    }
    Ok(Some(obj.presign_get(&blob_key(sha), URL_TTL_S)?))
}

/// The device's check after a download.
pub fn verify_download(sha: &Hash, bytes: &[u8]) -> bool {
    sha256(bytes) == *sha
}

/// Deletes blobs whose reference count has been 0 for 30 days, and staged
/// uploads older than 7 days.
pub fn gc(idx: &mut dyn MediaIndex, obj: &mut dyn ObjectStore, now: i64) -> Result<GcReport> {
    let mut rep = GcReport::default();
    for b in idx.unreferenced(now - DELETE_DELAY_MS)? {
        if b.size.is_some() {
            obj.delete(&blob_key(&b.sha256))?;
        }
        idx.delete_blob(&b.sha256)?;
        rep.blobs_deleted.push(b.sha256);
    }
    for u in idx.uploads_before(now - STAGING_TTL_MS)? {
        obj.delete(&u.staging_key)?;
        idx.delete_upload(&u.account, &u.staging_key)?;
        rep.uploads_deleted.push(u.staging_key);
    }
    Ok(rep)
}

impl Message for MissingRequest {
    fn to_value(&self) -> Value {
        MapW::new()
            .v(
                0,
                Value::Array(
                    self.items
                        .iter()
                        .map(|(h, s)| Value::Array(vec![Value::Bytes(h.to_vec()), uint(*s)]))
                        .collect(),
                ),
            )
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        let mut items = Vec::new();
        for i in as_array(m.req(0)?)? {
            let a = as_array(i)?;
            let [h, s]: [Value; 2] = a.try_into().map_err(|_| decode_err("missing item"))?;
            items.push((cbor::as_hash(h)?, cbor::as_u64(&s)?));
        }
        Ok(MissingRequest { items })
    }
}

impl Message for MissingResponse {
    fn to_value(&self) -> Value {
        let items = self
            .items
            .iter()
            .map(|(h, it)| {
                let mut a = vec![Value::Bytes(h.to_vec())];
                match it {
                    MissingItem::Present => a.push(uint(0)),
                    MissingItem::TooLarge => a.push(uint(2)),
                    MissingItem::Upload { staging_key, plan } => {
                        a.push(uint(1));
                        a.push(Value::Text(staging_key.clone()));
                        match plan {
                            UploadPlan::Single { url } => a.push(Value::Text(url.clone())),
                            UploadPlan::Multipart {
                                upload_id,
                                part_bytes,
                                part_urls,
                            } => a.push(Value::Array(vec![
                                Value::Text(upload_id.clone()),
                                uint(*part_bytes),
                                Value::Array(
                                    part_urls.iter().map(|u| Value::Text(u.clone())).collect(),
                                ),
                            ])),
                        }
                    }
                }
                Value::Array(a)
            })
            .collect();
        MapW::new().v(0, Value::Array(items)).build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        let mut items = Vec::new();
        for i in as_array(m.req(0)?)? {
            let mut a = as_array(i)?.into_iter();
            let h = cbor::as_hash(a.next().ok_or_else(|| decode_err("item"))?)?;
            let it = match cbor::as_u64(&a.next().ok_or_else(|| decode_err("item"))?)? {
                0 => MissingItem::Present,
                2 => MissingItem::TooLarge,
                1 => {
                    let key = cbor::as_text(a.next().ok_or_else(|| decode_err("key"))?)?;
                    let plan = match a.next().ok_or_else(|| decode_err("plan"))? {
                        Value::Text(url) => UploadPlan::Single { url },
                        v => {
                            let a = as_array(v)?;
                            let [id, pb, urls]: [Value; 3] =
                                a.try_into().map_err(|_| decode_err("multipart"))?;
                            UploadPlan::Multipart {
                                upload_id: cbor::as_text(id)?,
                                part_bytes: cbor::as_u64(&pb)?,
                                part_urls: as_array(urls)?
                                    .into_iter()
                                    .map(cbor::as_text)
                                    .collect::<Result<_>>()?,
                            }
                        }
                    };
                    MissingItem::Upload {
                        staging_key: key,
                        plan,
                    }
                }
                x => return Err(decode_err(format!("missing item kind {x}"))),
            };
            items.push((h, it));
        }
        Ok(MissingResponse { items })
    }
}

impl Message for CommitRequest {
    fn to_value(&self) -> Value {
        MapW::new()
            .v(
                0,
                Value::Array(
                    self.staging_keys
                        .iter()
                        .map(|k| Value::Text(k.clone()))
                        .collect(),
                ),
            )
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        Ok(CommitRequest {
            staging_keys: as_array(m.req(0)?)?
                .into_iter()
                .map(cbor::as_text)
                .collect::<Result<_>>()?,
        })
    }
}

impl Message for CommitResponse {
    fn to_value(&self) -> Value {
        MapW::new()
            .v(
                0,
                Value::Array(
                    self.results
                        .iter()
                        .map(|(k, r)| Value::Array(vec![Value::Text(k.clone()), uint(*r as u64)]))
                        .collect(),
                ),
            )
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        let mut results = Vec::new();
        for r in as_array(m.req(0)?)? {
            let a = as_array(r)?;
            let [k, c]: [Value; 2] = a.try_into().map_err(|_| decode_err("commit result"))?;
            let c = match cbor::as_u64(&c)? {
                0 => CommitResult::Stored,
                1 => CommitResult::HashMismatch,
                2 => CommitResult::Missing,
                x => return Err(decode_err(format!("commit result {x}"))),
            };
            results.push((cbor::as_text(k)?, c));
        }
        Ok(CommitResponse { results })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The object key that a presigned PUT or part URL of
    /// [`MemObjectStore`] writes.
    fn url_key(url: &str) -> &str {
        if let Some(k) = url.strip_prefix("mem://put/") {
            return k;
        }
        let rest = url.strip_prefix("mem://part/").expect("a PUT or part URL");
        rest.splitn(3, '/').nth(2).expect("part URL key")
    }

    /// §10: no URL ever writes to `blobs/`. Every URL that `missing`
    /// returns writes a staging key of the account, and that key is the
    /// item's staging key.
    fn assert_upload_urls(r: &MissingResponse, acc: &AccountId) {
        let prefix = format!("uploads/{}/", acc.0);
        for (_, it) in &r.items {
            let MissingItem::Upload { staging_key, plan } = it else {
                continue;
            };
            assert!(staging_key.starts_with(&prefix), "{staging_key}");
            let urls: Vec<&String> = match plan {
                UploadPlan::Single { url } => vec![url],
                UploadPlan::Multipart { part_urls, .. } => part_urls.iter().collect(),
            };
            assert!(!urls.is_empty());
            for u in urls {
                let k = url_key(u);
                assert!(k.starts_with(&prefix) && !k.starts_with("blobs/"), "{u}");
                assert_eq!(k, staging_key, "{u}");
            }
        }
    }

    fn uuids() -> impl FnMut() -> [u8; 16] {
        let mut n = 0u8;
        move || {
            n += 1;
            [n; 16]
        }
    }

    #[test]
    fn upload_commit_and_dedup() {
        let mut idx = MemMediaIndex::default();
        let mut obj = MemObjectStore::default();
        let acc = AccountId("a".into());
        let data = b"hello image".to_vec();
        let sha = sha256(&data);
        let mut u = uuids();
        let r = missing(
            &mut idx,
            &mut obj,
            &acc,
            &MissingRequest {
                items: vec![(sha, data.len() as u64)],
            },
            0,
            &mut u,
        )
        .unwrap();
        let MissingItem::Upload {
            staging_key,
            plan: UploadPlan::Single { url },
        } = &r.items[0].1
        else {
            panic!()
        };
        assert!(staging_key.starts_with("uploads/a/"));
        assert_upload_urls(&r, &acc);
        obj.put_url(url, &data).unwrap();
        let c = commit(
            &mut idx,
            &mut obj,
            &acc,
            &CommitRequest {
                staging_keys: vec![staging_key.clone()],
            },
            1,
        )
        .unwrap();
        assert_eq!(c.results[0].1, CommitResult::Stored);
        assert_eq!(obj.objects.get(&blob_key(&sha)), Some(&data));
        assert!(!obj.objects.contains_key(staging_key));
        // Second ask: present.
        let r = missing(
            &mut idx,
            &mut obj,
            &acc,
            &MissingRequest {
                items: vec![(sha, data.len() as u64)],
            },
            2,
            &mut u,
        )
        .unwrap();
        assert_eq!(r.items[0].1, MissingItem::Present);
        let url = download_url(&mut idx, &mut obj, &sha).unwrap().unwrap();
        assert!(verify_download(&sha, &obj.get_url(&url).unwrap()));
    }

    #[test]
    fn wrong_file_never_becomes_available() {
        let mut idx = MemMediaIndex::default();
        let mut obj = MemObjectStore::default();
        let acc = AccountId("a".into());
        let sha = sha256(b"right");
        let r = missing(
            &mut idx,
            &mut obj,
            &acc,
            &MissingRequest {
                items: vec![(sha, 5)],
            },
            0,
            &mut uuids(),
        )
        .unwrap();
        let MissingItem::Upload {
            staging_key,
            plan: UploadPlan::Single { url },
        } = &r.items[0].1
        else {
            panic!()
        };
        obj.put_url(url, b"wrong").unwrap();
        let c = commit(
            &mut idx,
            &mut obj,
            &acc,
            &CommitRequest {
                staging_keys: vec![staging_key.clone()],
            },
            1,
        )
        .unwrap();
        assert_eq!(c.results[0].1, CommitResult::HashMismatch);
        assert!(!obj.objects.contains_key(&blob_key(&sha)));
        assert!(obj.objects.is_empty());
    }

    #[test]
    fn multipart_and_size_limit() {
        let mut idx = MemMediaIndex::default();
        let mut obj = MemObjectStore::default();
        let acc = AccountId("a".into());
        let big = vec![7u8; (MULTIPART_MIN_BYTES + 3) as usize];
        let sha = sha256(&big);
        let r = missing(
            &mut idx,
            &mut obj,
            &acc,
            &MissingRequest {
                items: vec![(sha, big.len() as u64), ([1; 32], MAX_BLOB_BYTES + 1)],
            },
            0,
            &mut uuids(),
        )
        .unwrap();
        assert_eq!(r.items[1].1, MissingItem::TooLarge);
        assert_upload_urls(&r, &acc);
        let MissingItem::Upload {
            staging_key,
            plan:
                UploadPlan::Multipart {
                    upload_id,
                    part_bytes,
                    part_urls,
                },
        } = &r.items[0].1
        else {
            panic!()
        };
        assert_eq!(part_urls.len(), 3);
        for (i, url) in part_urls.iter().enumerate() {
            let lo = i * *part_bytes as usize;
            let hi = (lo + *part_bytes as usize).min(big.len());
            obj.put_url(url, &big[lo..hi]).unwrap();
        }
        obj.complete_multipart(staging_key, upload_id).unwrap();
        let c = commit(
            &mut idx,
            &mut obj,
            &acc,
            &CommitRequest {
                staging_keys: vec![staging_key.clone()],
            },
            1,
        )
        .unwrap();
        assert_eq!(c.results[0].1, CommitResult::Stored);
    }

    #[test]
    fn refcount_delete_delay() {
        let mut idx = MemMediaIndex::default();
        let mut obj = MemObjectStore::default();
        let sha = [9u8; 32];
        obj.objects.insert(blob_key(&sha), b"x".to_vec());
        idx.put_blob(&BlobRow {
            sha256: sha,
            size: Some(1),
            ref_count: 0,
            zero_since: Some(0),
        })
        .unwrap();
        idx.adjust_ref(&sha, 1, 10).unwrap();
        assert_eq!(idx.blob(&sha).unwrap().unwrap().zero_since, None);
        idx.adjust_ref(&sha, -1, 1000).unwrap();
        assert_eq!(idx.blob(&sha).unwrap().unwrap().zero_since, Some(1000));
        assert!(
            gc(&mut idx, &mut obj, 1000 + DELETE_DELAY_MS - 1)
                .unwrap()
                .blobs_deleted
                .is_empty()
        );
        let rep = gc(&mut idx, &mut obj, 1000 + DELETE_DELAY_MS).unwrap();
        assert_eq!(rep.blobs_deleted, vec![sha]);
        assert!(obj.objects.is_empty());
        assert!(idx.adjust_ref(&[1; 32], -1, 0).is_err());
    }

    #[test]
    fn stale_uploads_are_deleted() {
        let mut idx = MemMediaIndex::default();
        let mut obj = MemObjectStore::default();
        let acc = AccountId("a".into());
        let r = missing(
            &mut idx,
            &mut obj,
            &acc,
            &MissingRequest {
                items: vec![([3; 32], 4)],
            },
            0,
            &mut uuids(),
        )
        .unwrap();
        let MissingItem::Upload {
            staging_key,
            plan: UploadPlan::Single { url },
        } = &r.items[0].1
        else {
            panic!()
        };
        obj.put_url(url, b"abcd").unwrap();
        let rep = gc(&mut idx, &mut obj, STAGING_TTL_MS + 1).unwrap();
        assert_eq!(rep.uploads_deleted, vec![staging_key.clone()]);
        assert!(obj.objects.is_empty());
    }

    #[test]
    fn messages_roundtrip() {
        let r = MissingResponse {
            items: vec![
                ([1; 32], MissingItem::Present),
                (
                    [2; 32],
                    MissingItem::Upload {
                        staging_key: "k".into(),
                        plan: UploadPlan::Single { url: "u".into() },
                    },
                ),
                (
                    [3; 32],
                    MissingItem::Upload {
                        staging_key: "k2".into(),
                        plan: UploadPlan::Multipart {
                            upload_id: "i".into(),
                            part_bytes: 5,
                            part_urls: vec!["a".into()],
                        },
                    },
                ),
                ([4; 32], MissingItem::TooLarge),
            ],
        };
        assert_eq!(MissingResponse::from_cbor(&r.to_cbor()).unwrap(), r);
        let c = CommitResponse {
            results: vec![("k".into(), CommitResult::HashMismatch)],
        };
        assert_eq!(CommitResponse::from_cbor(&c.to_cbor()).unwrap(), c);
    }
}
