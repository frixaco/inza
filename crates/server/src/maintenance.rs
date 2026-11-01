//! The hourly maintenance task: media GC (§10), snapshot pruning (§11),
//! log pruning (§11), and old idempotency results.

use std::collections::HashSet;
use std::time::Duration;

use inza_sync::media::{DELETE_DELAY_MS, MediaIndex, ObjectStore, STAGING_TTL_MS};
use inza_sync::server::{Server, ServerError};

use crate::app::AppState;
use crate::db::{PgStore, pg};
use crate::ops::{CLAIM_STALE_MS, IDEMPOTENCY_KEEP_MS, delete_old_idempotency};
use crate::s3::S3Store;
use crate::{now_ms, snapshot};

/// How often the maintenance task runs.
pub const MAINTENANCE_EVERY: Duration = Duration::from_secs(3600);

/// Runs [`run_maintenance`] once per [`MAINTENANCE_EVERY`], for the life of
/// the process.
pub(crate) async fn run_forever(st: AppState) {
    let mut tick = tokio::time::interval(MAINTENANCE_EVERY);
    loop {
        tick.tick().await;
        let mut obj = st.objects().clone();
        let r = st
            .blocking(move |mut s| {
                run_maintenance(&mut s, &mut obj, now_ms()).map_err(ServerError::Internal)
            })
            .await;
        if let Err(e) = r {
            tracing::warn!("maintenance failed: {e:?}");
        }
    }
}

/// One maintenance pass. Public for tests.
///
/// - Staged uploads older than 7 days: aborted (multipart) and deleted;
///   staged objects without an upload row: deleted.
/// - Blobs with no reference for 30 days: deleted (§10), one at a time
///   under a row lock, so a new reference cannot race with the delete.
/// - Snapshots replaced more than [`snapshot::KEEP_REPLACED_MS`] ago:
///   deleted with their media references.
/// - Event bodies older than the log retention: pruned (§11).
/// - Idempotency results older than [`IDEMPOTENCY_KEEP_MS`]: deleted.
pub fn run_maintenance(
    s: &mut Server<PgStore>,
    obj: &mut S3Store,
    now: i64,
) -> inza_sync::Result<()> {
    let mut idx = s.store.media();
    let mut uploads = 0;
    for u in idx.uploads_before(now - STAGING_TTL_MS)? {
        // Stale multipart uploads hold parts that a plain delete leaves.
        if let Some(id) = &u.multipart_id
            && let Err(e) = obj.abort_multipart_blocking(&u.staging_key, id)
        {
            tracing::warn!("abort multipart: {e}");
        }
        obj.delete(&u.staging_key)?;
        idx.delete_upload(&u.account, &u.staging_key)?;
        uploads += 1;
    }
    // Staged objects without an upload row: a device PUT again after its
    // commit (the presigned URL stays valid for an hour). The objects are
    // listed before the rows are read, and a row exists before its URL, so
    // a listed object whose row is gone is never one that is still needed.
    let staged = obj.list("uploads/")?;
    let rows: HashSet<String> = idx
        .uploads_before(i64::MAX)?
        .into_iter()
        .map(|u| u.staging_key)
        .collect();
    for key in staged.into_iter().filter(|k| !rows.contains(k)) {
        obj.delete(&key)?;
        uploads += 1;
    }
    let mut blobs = 0;
    for sha in idx.unreferenced_since(now - DELETE_DELAY_MS)? {
        if idx.collect_blob(&sha, now - DELETE_DELAY_MS, obj)? {
            blobs += 1;
        }
    }
    let snapshots = snapshot::prune(&mut s.store, obj, now - snapshot::KEEP_REPLACED_MS, now)?;
    const { assert!(IDEMPOTENCY_KEEP_MS > CLAIM_STALE_MS) };
    // By the database clock, as the claims are.
    let idempotency = s
        .store
        .block_on(delete_old_idempotency(&s.store.pool, IDEMPOTENCY_KEEP_MS))?;
    if blobs + uploads + snapshots + idempotency as usize > 0 {
        tracing::info!(
            blobs,
            uploads,
            snapshots,
            idempotency,
            "maintenance deleted"
        );
    }
    let before = now - s.cfg.log_retention_ms;
    let accounts = tokio::runtime::Handle::current()
        .block_on(s.store.accounts_with_events_before(before))
        .map_err(pg)?;
    for a in accounts {
        s.prune_log(&a, now)
            .map_err(|e| inza_sync::Error::Storage(format!("{e:?}")))?;
    }
    Ok(())
}
