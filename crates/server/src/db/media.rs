//! The media tables (SYNC_DESIGN §10): `media_blobs`, `media_uploads`,
//! `account_media`.

use super::*;

/// Changes the global reference count of a blob in one statement, so
/// concurrent transactions of different accounts never lose an update.
/// `$1` sha256, `$2` delta, `$3` now. Returns the new count.
pub(super) const ADJUST_REF_SQL: &str =
    "INSERT INTO media_blobs (sha256, size, ref_count, zero_since)
     VALUES ($1, NULL, $2::bigint, CASE WHEN $2::bigint > 0 THEN NULL ELSE $3::bigint END)
     ON CONFLICT (sha256) DO UPDATE SET
       ref_count = media_blobs.ref_count + $2::bigint,
       zero_since = CASE WHEN media_blobs.ref_count + $2::bigint > 0 THEN NULL
                         WHEN $2::bigint <> 0 OR media_blobs.zero_since IS NULL THEN $3::bigint
                         ELSE media_blobs.zero_since END
     RETURNING ref_count";

/// The `media_blobs`, `media_uploads` and `account_media` tables (§10).
/// Each call is its own statement.
///
/// Reference counts change only in sync transactions ([`PgTx`] at commit,
/// with [`ADJUST_REF_SQL`]). [`MediaIndex::put_blob`] therefore sets only
/// `size` on an existing row: a count that it read earlier may be stale.
#[derive(Clone)]
pub struct PgMediaIndex {
    pub(super) pool: PgPool,
    pub(super) rt: Rt,
}

fn blob_from(r: &PgRow) -> Result<BlobRow> {
    let sha: Vec<u8> = r.try_get(0).map_err(pg)?;
    Ok(BlobRow {
        sha256: sha.try_into().map_err(|_| Error::Decode("sha256".into()))?,
        size: r
            .try_get::<Option<i64>, _>(1)
            .map_err(pg)?
            .map(|s| s as u64),
        ref_count: r.try_get(2).map_err(pg)?,
        zero_since: r.try_get(3).map_err(pg)?,
    })
}

fn upload_from(r: &PgRow) -> Result<UploadRow> {
    let sha: Vec<u8> = r.try_get(2).map_err(pg)?;
    Ok(UploadRow {
        account: AccountId(r.try_get(0).map_err(pg)?),
        staging_key: r.try_get(1).map_err(pg)?,
        sha256: sha.try_into().map_err(|_| Error::Decode("sha256".into()))?,
        size: r.try_get::<i64, _>(3).map_err(pg)? as u64,
        created_at: r.try_get(4).map_err(pg)?,
        multipart_id: r.try_get(5).map_err(pg)?,
    })
}

const UPLOAD_COLS: &str = "account_id, staging_key, sha256, size, created_at, multipart_id";

impl PgMediaIndex {
    /// Records that `account` has the bytes of a blob (a committed upload
    /// with the right SHA-256, or bytes the server stored for it).
    pub fn mark_uploaded(&self, account: &AccountId, sha: &Hash) -> Result<()> {
        run(
            &self.rt,
            query::<Postgres>(
                "INSERT INTO account_media (account_id, sha256, uploaded) VALUES ($1, $2, true)
                 ON CONFLICT (account_id, sha256) DO UPDATE SET uploaded = true",
            )
            .bind(account.0.clone())
            .bind(sha.to_vec())
            .execute(&self.pool),
        )
        .map(|_| ())
    }

    /// Records that the bytes of a blob are stored under `blobs/` (the
    /// server stored them itself). Leaves the reference count alone.
    pub fn set_stored(&self, sha: &Hash, size: u64, now: i64) -> Result<()> {
        run(
            &self.rt,
            query::<Postgres>(
                "INSERT INTO media_blobs (sha256, size, ref_count, zero_since) VALUES ($1, $2, 0, $3)
                 ON CONFLICT (sha256) DO UPDATE SET size = EXCLUDED.size",
            )
            .bind(sha.to_vec())
            .bind(size as i64)
            .bind(now)
            .execute(&self.pool),
        )
        .map(|_| ())
    }

    /// Restarts the delete delay of a blob with no reference (§10), because
    /// a commit stores its bytes again. It waits for a running
    /// [`PgMediaIndex::collect_blob`] of the blob, which holds the row lock:
    /// after it, the blob is either kept 30 more days or already deleted
    /// (and the caller stores it again). Without it, a commit could see the
    /// blob, the collection delete it, and the commit then record a stored
    /// blob that is gone.
    pub fn touch(&self, sha: &Hash, now: i64) -> Result<()> {
        run(
            &self.rt,
            query::<Postgres>(
                "UPDATE media_blobs SET zero_since = $2 WHERE sha256 = $1 AND ref_count = 0",
            )
            .bind(sha.to_vec())
            .bind(now)
            .execute(&self.pool),
        )
        .map(|_| ())
    }

    /// Blobs with no reference since `before` or earlier (GC candidates).
    pub fn unreferenced_since(&self, before: i64) -> Result<Vec<Hash>> {
        let rows: Vec<Vec<u8>> = run(
            &self.rt,
            query_scalar::<Postgres, Vec<u8>>(
                "SELECT sha256 FROM media_blobs WHERE ref_count = 0 AND zero_since <= $1",
            )
            .bind(before)
            .fetch_all(&self.pool),
        )?;
        Ok(rows
            .into_iter()
            .filter_map(|h| Hash::try_from(h.as_slice()).ok())
            .collect())
    }

    /// Deletes a blob (§10 Delete) if it still has no reference since
    /// `before`: locks its row, deletes the object while it holds the lock,
    /// then the rows. A sync that adds a reference meanwhile waits for the
    /// lock and then creates a new row without bytes, so the blob is never
    /// gone while a row counts a reference to it. Returns whether it
    /// deleted the blob.
    pub fn collect_blob(
        &self,
        sha: &Hash,
        before: i64,
        objects: &mut dyn inza_sync::media::ObjectStore,
    ) -> Result<bool> {
        let rt = self.rt.clone();
        let mut tx = run(&rt, self.pool.begin())?;
        let row = run(
            &rt,
            query::<Postgres>("SELECT size FROM media_blobs WHERE sha256 = $1 AND ref_count = 0 AND zero_since <= $2 FOR UPDATE")
                .bind(sha.to_vec())
                .bind(before)
                .fetch_optional(&mut *tx),
        )?;
        let Some(row) = row else { return Ok(false) };
        if row.try_get::<Option<i64>, _>(0).map_err(pg)?.is_some() {
            objects.delete(&inza_sync::media::blob_key(sha))?;
        }
        run(
            &rt,
            query::<Postgres>("DELETE FROM account_media WHERE sha256 = $1")
                .bind(sha.to_vec())
                .execute(&mut *tx),
        )?;
        run(
            &rt,
            query::<Postgres>("DELETE FROM media_blobs WHERE sha256 = $1")
                .bind(sha.to_vec())
                .execute(&mut *tx),
        )?;
        run(&rt, tx.commit())?;
        Ok(true)
    }

    /// The blobs of `shas` that `account` has uploaded and that are stored.
    pub fn uploaded_by(
        &self,
        account: &AccountId,
        shas: &[Hash],
    ) -> Result<std::collections::HashSet<Hash>> {
        self.select_hashes(
            "SELECT a.sha256 FROM account_media a JOIN media_blobs b ON b.sha256 = a.sha256
             WHERE a.account_id = $1 AND a.sha256 = ANY($2) AND a.uploaded AND b.size IS NOT NULL",
            account,
            shas,
        )
    }

    /// The blobs of `shas` that `account` may download: stored, referenced
    /// by the account, and uploaded by it (§10, `0003_account_media.sql`).
    pub fn readable_by(
        &self,
        account: &AccountId,
        shas: &[Hash],
    ) -> Result<std::collections::HashSet<Hash>> {
        self.select_hashes(
            "SELECT a.sha256 FROM account_media a JOIN media_blobs b ON b.sha256 = a.sha256
             WHERE a.account_id = $1 AND a.sha256 = ANY($2) AND a.uploaded AND a.ref_count > 0 AND b.size IS NOT NULL",
            account,
            shas,
        )
    }

    fn select_hashes(
        &self,
        sql: &'static str,
        account: &AccountId,
        shas: &[Hash],
    ) -> Result<std::collections::HashSet<Hash>> {
        if shas.is_empty() {
            return Ok(Default::default());
        }
        let list: Vec<Vec<u8>> = shas.iter().map(|h| h.to_vec()).collect();
        let rows: Vec<Vec<u8>> = run(
            &self.rt,
            query_scalar::<Postgres, Vec<u8>>(sql)
                .bind(account.0.clone())
                .bind(list)
                .fetch_all(&self.pool),
        )?;
        Ok(rows
            .into_iter()
            .filter_map(|h| Hash::try_from(h.as_slice()).ok())
            .collect())
    }
}

/// The media index as one account sees it in `POST /v1/media/missing`: a
/// blob is present only if this account uploaded it. Any other blob gets a
/// staging URL, so an account proves it has the bytes before it can read a
/// shared blob. Only [`crate::app`] uses it, and only for
/// [`inza_sync::media::missing`], which reads blobs and writes uploads.
pub struct AccountMediaView<'a> {
    pub idx: &'a mut PgMediaIndex,
    pub account: AccountId,
}

impl MediaIndex for AccountMediaView<'_> {
    fn blob(&mut self, sha: &Hash) -> Result<Option<BlobRow>> {
        if self.idx.uploaded_by(&self.account, &[*sha])?.is_empty() {
            return Ok(None);
        }
        self.idx.blob(sha)
    }

    fn put_blob(&mut self, row: &BlobRow) -> Result<()> {
        self.idx.put_blob(row)
    }

    fn delete_blob(&mut self, sha: &Hash) -> Result<()> {
        self.idx.delete_blob(sha)
    }

    fn unreferenced(&mut self, before: i64) -> Result<Vec<BlobRow>> {
        self.idx.unreferenced(before)
    }

    fn put_upload(&mut self, row: &UploadRow) -> Result<()> {
        self.idx.put_upload(row)
    }

    fn upload(&mut self, account: &AccountId, key: &str) -> Result<Option<UploadRow>> {
        self.idx.upload(account, key)
    }

    fn delete_upload(&mut self, account: &AccountId, key: &str) -> Result<()> {
        self.idx.delete_upload(account, key)
    }

    fn uploads_before(&mut self, before: i64) -> Result<Vec<UploadRow>> {
        self.idx.uploads_before(before)
    }

    fn adjust_ref(&mut self, sha: &Hash, delta: i64, now: i64) -> Result<()> {
        self.idx.adjust_ref(sha, delta, now)
    }
}

impl MediaIndex for PgMediaIndex {
    fn blob(&mut self, sha: &Hash) -> Result<Option<BlobRow>> {
        let r = run(
            &self.rt,
            query::<Postgres>(
                "SELECT sha256, size, ref_count, zero_since FROM media_blobs WHERE sha256 = $1",
            )
            .bind(sha.to_vec())
            .fetch_optional(&self.pool),
        )?;
        r.as_ref().map(blob_from).transpose()
    }

    fn put_blob(&mut self, row: &BlobRow) -> Result<()> {
        run(
            &self.rt,
            query::<Postgres>(
                "INSERT INTO media_blobs (sha256, size, ref_count, zero_since) VALUES ($1, $2, $3, $4)
                 ON CONFLICT (sha256) DO UPDATE SET size = EXCLUDED.size",
            )
            .bind(row.sha256.to_vec())
            .bind(row.size.map(|s| s as i64))
            .bind(row.ref_count)
            .bind(row.zero_since)
            .execute(&self.pool),
        )
        .map(|_| ())
    }

    /// Only for a blob that nothing references; see
    /// [`PgMediaIndex::collect_blob`] for the safe form.
    fn delete_blob(&mut self, sha: &Hash) -> Result<()> {
        let rt = self.rt.clone();
        run(&rt, async {
            let mut tx = self.pool.begin().await?;
            query::<Postgres>("DELETE FROM account_media WHERE sha256 = $1")
                .bind(sha.to_vec())
                .execute(&mut *tx)
                .await?;
            query::<Postgres>("DELETE FROM media_blobs WHERE sha256 = $1 AND ref_count = 0")
                .bind(sha.to_vec())
                .execute(&mut *tx)
                .await?;
            tx.commit().await
        })
    }

    fn adjust_ref(&mut self, sha: &Hash, delta: i64, now: i64) -> Result<()> {
        let n = run(
            &self.rt,
            query_scalar::<Postgres, i64>(ADJUST_REF_SQL)
                .bind(sha.to_vec())
                .bind(delta)
                .bind(now)
                .fetch_one(&self.pool),
        )?;
        if n < 0 {
            return Err(Error::Storage(format!(
                "negative ref count for {}",
                inza_sync::types::hex(sha)
            )));
        }
        Ok(())
    }

    fn unreferenced(&mut self, before: i64) -> Result<Vec<BlobRow>> {
        let rows = run(
            &self.rt,
            query::<Postgres>(
                "SELECT sha256, size, ref_count, zero_since FROM media_blobs WHERE ref_count = 0 AND zero_since <= $1",
            )
            .bind(before)
            .fetch_all(&self.pool),
        )?;
        rows.iter().map(blob_from).collect()
    }

    fn put_upload(&mut self, row: &UploadRow) -> Result<()> {
        run(
            &self.rt,
            query::<Postgres>(AssertSqlSafe(format!(
                "INSERT INTO media_uploads ({UPLOAD_COLS}) VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (account_id, staging_key) DO UPDATE SET
                   sha256 = EXCLUDED.sha256, size = EXCLUDED.size, created_at = EXCLUDED.created_at,
                   multipart_id = EXCLUDED.multipart_id"
            )))
            .bind(row.account.0.clone())
            .bind(row.staging_key.clone())
            .bind(row.sha256.to_vec())
            .bind(row.size as i64)
            .bind(row.created_at)
            .bind(row.multipart_id.clone())
            .execute(&self.pool),
        )
        .map(|_| ())
    }

    fn upload(&mut self, account: &AccountId, key: &str) -> Result<Option<UploadRow>> {
        let r = run(
            &self.rt,
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {UPLOAD_COLS} FROM media_uploads WHERE account_id = $1 AND staging_key = $2"
            )))
            .bind(account.0.clone())
            .bind(key.to_string())
            .fetch_optional(&self.pool),
        )?;
        r.as_ref().map(upload_from).transpose()
    }

    fn delete_upload(&mut self, account: &AccountId, key: &str) -> Result<()> {
        run(
            &self.rt,
            query::<Postgres>(
                "DELETE FROM media_uploads WHERE account_id = $1 AND staging_key = $2",
            )
            .bind(account.0.clone())
            .bind(key.to_string())
            .execute(&self.pool),
        )
        .map(|_| ())
    }

    fn uploads_before(&mut self, before: i64) -> Result<Vec<UploadRow>> {
        let rows = run(
            &self.rt,
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {UPLOAD_COLS} FROM media_uploads WHERE created_at < $1"
            )))
            .bind(before)
            .fetch_all(&self.pool),
        )?;
        rows.iter().map(upload_from).collect()
    }
}
