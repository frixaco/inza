//! S3-compatible object storage: the [`ObjectStore`] of inza-sync (§10).
//!
//! Two clients share the credentials: one for the server's own calls (the
//! internal endpoint, for example `http://minio:9000` in Docker), one that
//! only signs presigned URLs for devices (the public endpoint, for example
//! `http://localhost:9000`). A presigned URL is bound to its host.
//!
//! Presigned URLs only ever name `uploads/…` keys for PUT; the server alone
//! writes `blobs/…` (by copy, only if absent).

use std::time::Duration;

use aws_sdk_s3::Client;
use aws_sdk_s3::config::{
    BehaviorVersion, Credentials, Region, RequestChecksumCalculation, ResponseChecksumValidation,
};
use aws_sdk_s3::error::SdkError;
use aws_sdk_s3::operation::copy_object::CopyObjectError;
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
use inza_sync::error::{Error, Result};
use inza_sync::media::ObjectStore;
use tokio::runtime::Handle;

use crate::config::S3Config;

#[derive(Clone)]
pub struct S3Store {
    client: Client,
    presign: Client,
    bucket: String,
    rt: Handle,
}

type Resp = aws_sdk_s3::config::http::HttpResponse;

fn err<E: std::error::Error + Send + Sync + 'static>(e: SdkError<E, Resp>) -> Error {
    Error::Storage(format!("s3: {}", aws_sdk_s3::error::DisplayErrorContext(e)))
}

fn status<E>(e: &SdkError<E, Resp>) -> Option<u16> {
    e.raw_response().map(|r| r.status().as_u16())
}

fn client(cfg: &S3Config, endpoint: Option<&str>, timeout: Duration) -> Client {
    let creds = Credentials::new(
        cfg.access_key_id.clone(),
        cfg.secret_access_key.clone(),
        None,
        None,
        "inza-server-env",
    );
    let mut b = aws_sdk_s3::Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new(cfg.region.clone()))
        .credentials_provider(creds)
        .force_path_style(cfg.force_path_style)
        // Checksums only where S3 requires them: presigned PUT and part
        // URLs then carry no checksum headers that a device would have to
        // send, and S3-compatible stores without the newer checksum
        // support keep working.
        .request_checksum_calculation(RequestChecksumCalculation::WhenRequired)
        .response_checksum_validation(ResponseChecksumValidation::WhenRequired)
        // A store that is down answers at once; one that hangs must not
        // hold a request (and the blocking thread under it) for ever.
        .timeout_config(
            aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                .connect_timeout(Duration::from_secs(5).min(timeout))
                .read_timeout(Duration::from_secs(60).min(timeout))
                .operation_attempt_timeout(timeout)
                .operation_timeout(timeout * 2)
                .build(),
        );
    if let Some(e) = endpoint {
        b = b.endpoint_url(e);
    }
    Client::from_conf(b.build())
}

impl S3Store {
    /// Must be called inside the tokio runtime that later drives the
    /// blocking calls.
    /// `timeout`: how long one request may take.
    pub fn new(cfg: &S3Config, timeout: Duration) -> S3Store {
        let internal = cfg.endpoint.as_deref();
        let public = cfg.public_endpoint.as_deref().or(internal);
        S3Store {
            client: client(cfg, internal, timeout),
            presign: client(cfg, public, timeout),
            bucket: cfg.bucket.clone(),
            rt: Handle::current(),
        }
    }

    /// Creates the bucket if it does not exist (local MinIO). Railway
    /// Buckets exist already.
    pub async fn ensure_bucket(&self) -> Result<()> {
        match self.client.head_bucket().bucket(&self.bucket).send().await {
            Ok(_) => Ok(()),
            Err(e) if status(&e) == Some(404) => {
                self.client
                    .create_bucket()
                    .bucket(&self.bucket)
                    .send()
                    .await
                    .map_err(err)?;
                tracing::info!(bucket = %self.bucket, "created bucket");
                Ok(())
            }
            Err(e) => Err(err(e)),
        }
    }

    pub async fn get_async(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(out) => {
                let b = out
                    .body
                    .collect()
                    .await
                    .map_err(|e| Error::Storage(format!("s3 body: {e}")))?;
                Ok(Some(b.into_bytes().to_vec()))
            }
            Err(e)
                if e.as_service_error().is_some_and(|s| s.is_no_such_key())
                    || status(&e) == Some(404) =>
            {
                Ok(None)
            }
            Err(e) => Err(err(e)),
        }
    }

    /// Bytes `lo..=hi` of an object. `None`: no such object.
    pub async fn get_range_async(&self, key: &str, lo: u64, hi: u64) -> Result<Option<Vec<u8>>> {
        match self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .range(format!("bytes={lo}-{hi}"))
            .send()
            .await
        {
            Ok(out) => {
                let b = out
                    .body
                    .collect()
                    .await
                    .map_err(|e| Error::Storage(format!("s3 body: {e}")))?;
                Ok(Some(b.into_bytes().to_vec()))
            }
            Err(e)
                if e.as_service_error().is_some_and(|s| s.is_no_such_key())
                    || status(&e) == Some(404) =>
            {
                Ok(None)
            }
            Err(e) => Err(err(e)),
        }
    }

    pub async fn exists_async(&self, key: &str) -> Result<bool> {
        match self
            .client
            .head_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(e)
                if e.as_service_error().is_some_and(|s| s.is_not_found())
                    || status(&e) == Some(404) =>
            {
                Ok(false)
            }
            Err(e) => Err(err(e)),
        }
    }

    /// At most the first `max` bytes of an object: the read stops there, so
    /// an object larger than expected never fills memory. `None`: no such
    /// object.
    pub async fn get_limited_async(&self, key: &str, max: u64) -> Result<Option<Vec<u8>>> {
        let mut out = match self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
        {
            Ok(out) => out,
            Err(e)
                if e.as_service_error().is_some_and(|s| s.is_no_such_key())
                    || status(&e) == Some(404) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(err(e)),
        };
        let mut bytes = Vec::new();
        while (bytes.len() as u64) < max {
            match out.body.try_next().await {
                Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(e) => return Err(Error::Storage(format!("s3 body: {e}"))),
            }
        }
        bytes.truncate(max as usize);
        Ok(Some(bytes))
    }

    /// Stores `bytes` at `key` only if `key` is absent: HEAD first, then a
    /// conditional PUT (`If-None-Match: *`) where the store supports it,
    /// else a plain PUT (see [`S3Store::copy_if_absent_async`]).
    pub async fn put_if_absent_async(&self, key: &str, bytes: Vec<u8>) -> Result<bool> {
        if self.exists_async(key).await? {
            return Ok(false);
        }
        let bytes = axum::body::Bytes::from(bytes);
        let put = |conditional: bool, bytes: axum::body::Bytes| {
            let mut req = self
                .client
                .put_object()
                .bucket(&self.bucket)
                .key(key)
                .body(bytes.into());
            if conditional {
                req = req.if_none_match("*");
            }
            req.send()
        };
        match put(true, bytes.clone()).await {
            Ok(_) => Ok(true),
            Err(e) if status(&e) == Some(412) => Ok(false),
            Err(e) if matches!(status(&e), Some(400 | 501)) => {
                put(false, bytes).await.map_err(err)?;
                Ok(true)
            }
            Err(e) => Err(err(e)),
        }
    }

    #[allow(clippy::result_large_err)]
    async fn copy(
        &self,
        from: &str,
        to: &str,
        if_none_match: bool,
    ) -> std::result::Result<(), SdkError<CopyObjectError, Resp>> {
        let mut req = self
            .client
            .copy_object()
            .bucket(&self.bucket)
            .key(to)
            .copy_source(format!("{}/{}", self.bucket, from));
        if if_none_match {
            req = req.if_none_match("*");
        }
        req.send().await.map(|_| ())
    }

    /// Copy only if `to` is absent: HEAD first, then a conditional copy
    /// (`If-None-Match: *`) where the store supports it, else a plain copy.
    ///
    /// The HEAD is needed: some S3-compatible stores (MinIO, checked in the
    /// tests) accept `If-None-Match` on CopyObject and ignore it. Blobs are
    /// content-addressed and checked before the copy, so in the remaining
    /// race (two commits of the same blob at once) both write the same bytes.
    pub async fn copy_if_absent_async(&self, from: &str, to: &str) -> Result<bool> {
        if self.exists_async(to).await? {
            return Ok(false);
        }
        match self.copy(from, to, true).await {
            Ok(()) => Ok(true),
            Err(e) if status(&e) == Some(412) => Ok(false),
            Err(e) if matches!(status(&e), Some(400 | 501)) => {
                tracing::debug!(
                    "conditional copy not supported, plain copy: {}",
                    aws_sdk_s3::error::DisplayErrorContext(&e)
                );
                self.copy(from, to, false).await.map_err(err)?;
                Ok(true)
            }
            Err(e) => Err(err(e)),
        }
    }

    /// Completes a multipart upload from the parts that the device uploaded
    /// (S3 `ListParts` + `CompleteMultipartUpload`), only when parts 1 to
    /// `parts` are all there. Else it leaves the upload open, so that the
    /// device can upload the missing parts and commit again (§10 step 3).
    pub async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts_expected: u32,
    ) -> Result<()> {
        let mut parts = Vec::new();
        let mut marker: Option<String> = None;
        loop {
            let mut req = self
                .client
                .list_parts()
                .bucket(&self.bucket)
                .key(key)
                .upload_id(upload_id);
            if let Some(m) = &marker {
                req = req.part_number_marker(m);
            }
            let out = req.send().await.map_err(err)?;
            for p in out.parts() {
                parts.push(
                    CompletedPart::builder()
                        .set_part_number(p.part_number())
                        .set_e_tag(p.e_tag().map(str::to_string))
                        .build(),
                );
            }
            if out.is_truncated() == Some(true) {
                marker = out.next_part_number_marker().map(str::to_string);
            } else {
                break;
            }
        }
        parts.sort_by_key(|p| p.part_number());
        let numbers: Vec<i32> = parts.iter().filter_map(|p| p.part_number()).collect();
        if numbers != (1..=parts_expected as i32).collect::<Vec<_>>() {
            return Err(Error::Storage(format!(
                "multipart upload has parts {numbers:?} of {parts_expected}"
            )));
        }
        self.client
            .complete_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .multipart_upload(
                CompletedMultipartUpload::builder()
                    .set_parts(Some(parts))
                    .build(),
            )
            .send()
            .await
            .map_err(err)?;
        Ok(())
    }

    /// Completes the multipart upload of a file of `size` bytes unless its
    /// object exists already (a retried commit). A failure (for example a
    /// missing part) is logged; the commit then reports the upload as
    /// missing, and the device uploads the missing parts and commits again.
    pub fn finish_multipart(&self, key: &str, upload_id: &str, size: u64) {
        let parts = size.div_ceil(inza_sync::media::PART_BYTES) as u32;
        let r = self.rt.block_on(async {
            if self.exists_async(key).await? {
                return Ok(());
            }
            self.complete_multipart(key, upload_id, parts).await
        });
        if let Err(e) = r {
            tracing::warn!(key, "multipart completion failed: {e}");
        }
    }

    /// [`S3Store::get_limited_async`], blocking.
    pub fn get_limited(&self, key: &str, max: u64) -> Result<Option<Vec<u8>>> {
        self.rt.block_on(self.get_limited_async(key, max))
    }

    /// [`S3Store::put_if_absent_async`], blocking.
    pub fn put_if_absent(&self, key: &str, bytes: Vec<u8>) -> Result<bool> {
        self.rt.block_on(self.put_if_absent_async(key, bytes))
    }

    /// Aborts a multipart upload (blocking).
    pub fn abort_multipart_blocking(&self, key: &str, upload_id: &str) -> Result<()> {
        self.rt.block_on(self.abort_multipart(key, upload_id))
    }

    pub async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<()> {
        match self
            .client
            .abort_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .send()
            .await
        {
            Ok(_) => Ok(()),
            Err(e) if status(&e) == Some(404) => Ok(()),
            Err(e) => Err(err(e)),
        }
    }

    pub async fn put_async(&self, key: &str, bytes: Vec<u8>) -> Result<()> {
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .body(bytes.into())
            .send()
            .await
            .map_err(err)?;
        Ok(())
    }

    fn ttl(ttl_s: u64) -> Result<PresigningConfig> {
        PresigningConfig::expires_in(Duration::from_secs(ttl_s))
            .map_err(|e| Error::Storage(format!("presign: {e}")))
    }
}

impl ObjectStore for S3Store {
    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        self.rt.block_on(self.get_async(key))
    }

    fn exists(&mut self, key: &str) -> Result<bool> {
        self.rt.block_on(self.exists_async(key))
    }

    fn delete(&mut self, key: &str) -> Result<()> {
        self.rt
            .block_on(
                self.client
                    .delete_object()
                    .bucket(&self.bucket)
                    .key(key)
                    .send(),
            )
            .map_err(err)?;
        Ok(())
    }

    fn copy_if_absent(&mut self, from: &str, to: &str) -> Result<bool> {
        self.rt.block_on(self.copy_if_absent_async(from, to))
    }

    fn presign_put(&mut self, key: &str, ttl_s: u64) -> Result<String> {
        let r = self
            .rt
            .block_on(
                self.presign
                    .put_object()
                    .bucket(&self.bucket)
                    .key(key)
                    .presigned(Self::ttl(ttl_s)?),
            )
            .map_err(err)?;
        Ok(r.uri().to_string())
    }

    fn presign_get(&mut self, key: &str, ttl_s: u64) -> Result<String> {
        let r = self
            .rt
            .block_on(
                self.presign
                    .get_object()
                    .bucket(&self.bucket)
                    .key(key)
                    .presigned(Self::ttl(ttl_s)?),
            )
            .map_err(err)?;
        Ok(r.uri().to_string())
    }

    fn create_multipart(&mut self, key: &str) -> Result<String> {
        let out = self
            .rt
            .block_on(
                self.client
                    .create_multipart_upload()
                    .bucket(&self.bucket)
                    .key(key)
                    .send(),
            )
            .map_err(err)?;
        out.upload_id()
            .map(str::to_string)
            .ok_or_else(|| Error::Storage("s3: no upload id".into()))
    }

    fn presign_part(
        &mut self,
        key: &str,
        upload_id: &str,
        part: u32,
        ttl_s: u64,
    ) -> Result<String> {
        let r = self
            .rt
            .block_on(
                self.presign
                    .upload_part()
                    .bucket(&self.bucket)
                    .key(key)
                    .upload_id(upload_id)
                    .part_number(part as i32)
                    .presigned(Self::ttl(ttl_s)?),
            )
            .map_err(err)?;
        Ok(r.uri().to_string())
    }

    fn list(&mut self, prefix: &str) -> Result<Vec<String>> {
        self.rt.block_on(async {
            let mut out = Vec::new();
            let mut token: Option<String> = None;
            loop {
                let mut req = self
                    .client
                    .list_objects_v2()
                    .bucket(&self.bucket)
                    .prefix(prefix);
                if let Some(t) = &token {
                    req = req.continuation_token(t);
                }
                let r = req.send().await.map_err(err)?;
                out.extend(
                    r.contents()
                        .iter()
                        .filter_map(|o| o.key().map(str::to_string)),
                );
                match r.next_continuation_token() {
                    Some(t) if r.is_truncated() == Some(true) => token = Some(t.to_string()),
                    _ => return Ok(out),
                }
            }
        })
    }
}
