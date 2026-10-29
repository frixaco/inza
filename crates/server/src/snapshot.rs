//! Snapshots (SYNC_DESIGN §11): `GET /v1/snapshot` and
//! `GET /v1/snapshot/{hash}`.
//!
//! The server builds a snapshot of an account's confirmed state with the
//! shared core ([`inza_sync::snapshot::build`]) and stores the file in
//! object storage at `snapshots/{hash}`. The `snapshots` table indexes the
//! files (`0004_snapshots.sql`). So every instance serves every snapshot,
//! a restart keeps them, and the server holds no snapshot in memory.
//!
//! - A snapshot is reused until the account has
//!   [`ServerConfig::snapshot_reuse_events`] newer events, the log horizon
//!   passes it, or the epoch changes.
//! - A new snapshot replaces the current one. The replaced file stays for
//!   [`KEEP_REPLACED_MS`], so that a device can finish a download in
//!   ranges; then [`prune`] deletes it.
//! - A snapshot counts as a reference to the blobs that it names (§10),
//!   for as long as its row exists.
//!
//! [`ServerConfig::snapshot_reuse_events`]: inza_sync::server::ServerConfig

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_RANGE, CONTENT_TYPE, ETAG, RANGE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use inza_sync::digest::Digest;
use inza_sync::error::{Error, Result};
use inza_sync::hooks::Hooks;
use inza_sync::protocol::SnapshotInfo;
use inza_sync::server::{ServerError, ServerStore, ServerTx, jump_hash};
use inza_sync::snapshot::{self, PendingEvent, SnapshotData};
use inza_sync::state::{StateStore, record_media_refs};
use inza_sync::types::{AccountId, Epoch, Hash, hex};
use sqlx_core::query::query;
use sqlx_core::row::Row;
use sqlx_postgres::{PgRow, Postgres};

use crate::app::{AppState, cbor_response, error_response, now_ms, parse_hash, srv};
use crate::auth::Authed;
use crate::db::{PgStore, PgTx};

/// How long a replaced snapshot stays downloadable.
pub const KEEP_REPLACED_MS: i64 = 24 * 3600 * 1000;

/// The object key of a snapshot file.
pub fn object_key(hash: &Hash) -> String {
    format!("snapshots/{}", hex(hash))
}

/// The confirmed state of an account at its head, as a snapshot builds it,
/// with the blobs that it references. `epoch`: the database epoch, for an
/// account that has no row yet.
pub fn read_state(
    tx: &mut PgTx,
    hooks: &Hooks,
    epoch: Epoch,
) -> Result<(SnapshotData, BTreeSet<Hash>)> {
    let row = tx.account()?;
    let seq = row.head_seq;
    // The hash that a device sends as `cursor_hash` at this seq (§8.3): the
    // event's body hash, or the jump hash after a restore (§9.2).
    let cursor_hash = if seq == 0 {
        [0; 32]
    } else if let Some(e) = tx.event_at(seq)? {
        e.body_hash
    } else {
        let (s, e) = row
            .jumps
            .iter()
            .find(|(s, _)| *s == seq)
            .ok_or_else(|| Error::Storage(format!("no event and no jump at head {seq}")))?;
        jump_hash(e, *s)
    };
    let ct = hooks.schema.card_type;
    let mut buckets = Vec::with_capacity(256);
    let mut digest = Digest::ZERO;
    let mut refs = BTreeSet::new();
    for b in 0..=255u8 {
        let c = tx.bucket_contents(b)?;
        digest.add_digest(&c.digest(ct));
        for (k, r) in &c.records {
            refs.extend(record_media_refs(hooks, k, r));
        }
        buckets.push(c);
    }
    let pending = tx
        .open_group_members()?
        .into_iter()
        .map(|e| {
            let bytes = e
                .bytes
                .ok_or_else(|| Error::Storage("pending group member without body".into()))?
                .to_vec();
            Ok(PendingEvent {
                seq: e.seq,
                id: e.id,
                body_hash: e.body_hash,
                bytes,
                outcome: e.outcome,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let data = SnapshotData {
        epoch: row.epoch.unwrap_or(epoch),
        seq,
        cursor_hash,
        digest,
        buckets,
        pending,
    };
    Ok((data, refs))
}

fn bytes32(r: &PgRow, i: usize) -> Result<[u8; 32]> {
    let b: Vec<u8> = r.try_get(i).map_err(pg)?;
    b.try_into()
        .map_err(|_| Error::Decode("snapshot column".into()))
}

fn pg(e: sqlx_core::Error) -> Error {
    Error::Storage(format!("postgres: {e}"))
}

fn info_from(r: &PgRow) -> Result<SnapshotInfo> {
    let epoch: Vec<u8> = r.try_get(1).map_err(pg)?;
    Ok(SnapshotInfo {
        hash: bytes32(r, 0)?,
        epoch: Epoch(
            epoch
                .try_into()
                .map_err(|_| Error::Decode("snapshot epoch".into()))?,
        ),
        seq: r.try_get::<i64, _>(2).map_err(pg)? as u64,
        cursor_hash: bytes32(r, 3)?,
        digest: Digest(bytes32(r, 4)?),
        size: r.try_get::<i64, _>(5).map_err(pg)? as u64,
    })
}

const COLS: &str = "hash, epoch, seq, cursor_hash, digest, size";

/// The current snapshot of the account, if any.
fn current(tx: &mut PgTx) -> Result<Option<SnapshotInfo>> {
    let account = tx.account_id().to_string();
    let r = tx.fetch_optional(
        query::<Postgres>(sqlx_core::sql_str::AssertSqlSafe(format!(
            "SELECT {COLS} FROM snapshots WHERE account_id = $1 AND replaced_at IS NULL"
        )))
        .bind(account),
    )?;
    r.as_ref().map(info_from).transpose()
}

/// Stores the row of a new snapshot, replaces the current one, and adds the
/// snapshot's media references, in one transaction.
fn store_row(tx: &mut PgTx, info: &SnapshotInfo, refs: &BTreeSet<Hash>, now: i64) -> Result<()> {
    let account = tx.account_id().to_string();
    tx.execute(
        query::<Postgres>("UPDATE snapshots SET replaced_at = $3 WHERE account_id = $1 AND hash <> $2 AND replaced_at IS NULL")
            .bind(account.clone())
            .bind(info.hash.to_vec())
            .bind(now),
    )?;
    let media: Vec<u8> = refs.iter().flatten().copied().collect();
    // The same file again (built twice): the row and its references exist.
    let inserted = tx.fetch_optional(
        query::<Postgres>(
            "INSERT INTO snapshots (account_id, hash, seq, epoch, cursor_hash, digest, size, media_refs, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (account_id, hash) DO UPDATE SET replaced_at = NULL
             RETURNING (xmax = 0)",
        )
        .bind(account)
        .bind(info.hash.to_vec())
        .bind(info.seq as i64)
        .bind(info.epoch.0.to_vec())
        .bind(info.cursor_hash.to_vec())
        .bind(info.digest.0.to_vec())
        .bind(info.size as i64)
        .bind(media)
        .bind(now),
    )?;
    let inserted: bool = inserted
        .ok_or_else(|| Error::Storage("snapshot insert".into()))?
        .try_get(0)
        .map_err(pg)?;
    if inserted {
        for h in refs {
            tx.adjust_media_ref(h, 1, now)?;
        }
    }
    Ok(())
}

/// Snapshot builds at once per instance. A build holds a connection for
/// its cross-instance lock and uses one or two more, and much CPU.
pub const MAX_BUILDS: usize = 4;

/// Snapshot builds: one at a time per account (in this process by a
/// mutex, across instances by a Postgres advisory lock), and at most
/// [`MAX_BUILDS`] at once in this process.
pub struct Builds {
    locks: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    permits: tokio::sync::Semaphore,
}

impl Default for Builds {
    fn default() -> Self {
        Builds {
            locks: Mutex::default(),
            permits: tokio::sync::Semaphore::new(MAX_BUILDS),
        }
    }
}

impl Builds {
    fn lock(&self, account: &AccountId) -> Arc<tokio::sync::Mutex<()>> {
        let mut l = self.locks.lock().unwrap();
        l.retain(|_, m| Arc::strong_count(m) > 1);
        l.entry(account.clone()).or_default().clone()
    }
}

/// `GET /v1/snapshot`: the current snapshot, or a new one (§11).
pub async fn info(
    st: &AppState,
    account: &AccountId,
) -> std::result::Result<SnapshotInfo, ServerError> {
    let lock = st.snapshot_builds().lock(account);
    let _g = lock.lock().await;
    let _permit = st
        .snapshot_builds()
        .permits
        .acquire()
        .await
        .map_err(|_| ServerError::Internal(Error::Storage("snapshot builds closed".into())))?;
    // Another instance that builds a snapshot of this account holds the
    // lock until its row is stored; then the check below reuses it. The
    // lock ends with this transaction (also when the request is dropped).
    let mut cross = st
        .store()
        .pool
        .begin()
        .await
        .map_err(|e| ServerError::Internal(pg(e)))?;
    query::<Postgres>("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("inza-snapshot:{}", account.0))
        .execute(&mut *cross)
        .await
        .map_err(|e| ServerError::Internal(pg(e)))?;
    let reuse = st.sync_config().snapshot_reuse_events;
    let a = account.clone();
    let hooks = st.hooks().clone();
    // A reusable snapshot, or the state for a new one. The epoch check
    // first moves the head of an account from an older epoch (§9.2), so
    // the snapshot is at the head that devices see.
    let built = st
        .blocking(move |mut s| {
            let epoch = s.store.current_epoch()?;
            if s.store
                .begin(&a, false)?
                .account()?
                .epoch
                .is_some_and(|e| e != epoch)
            {
                s.write(&a, Vec::new(), false, now_ms())?;
            }
            let mut tx = s.store.begin(&a, false)?;
            let row = tx.account()?;
            if let Some(c) = current(&mut tx)?
                && c.epoch == row.epoch.unwrap_or(epoch)
                && c.seq >= row.log_horizon
                && c.seq <= row.head_seq
                && row.head_seq - c.seq < reuse
            {
                return Ok(Err(c));
            }
            let (data, refs) = read_state(&mut tx, &hooks, epoch)?;
            drop(tx);
            let bytes = snapshot::build(&data, hooks.schema.card_type)?;
            let info = SnapshotInfo {
                epoch: data.epoch,
                seq: data.seq,
                cursor_hash: data.cursor_hash,
                size: bytes.len() as u64,
                hash: inza_sync::types::blake3_hash(&bytes),
                digest: data.digest,
            };
            Ok(Ok((info, bytes, refs)))
        })
        .await?;
    let (info, bytes, refs) = match built {
        Err(reused) => return Ok(reused),
        Ok(b) => b,
    };
    // The file first: a row always names a stored file.
    st.objects()
        .put_async(&object_key(&info.hash), bytes)
        .await?;
    let a = account.clone();
    let i2 = info.clone();
    st.blocking(move |mut s| {
        let mut tx = s.store.begin(&a, true)?;
        store_row(&mut tx, &i2, &refs, now_ms())?;
        tx.commit()?;
        Ok(())
    })
    .await?;
    Ok(info)
}

/// The size of a snapshot of the account, current or replaced. `None`: no
/// such snapshot for this account.
pub async fn size(
    store: &PgStore,
    account: &AccountId,
    hash: &Hash,
) -> std::result::Result<Option<u64>, ServerError> {
    let r = query::<Postgres>("SELECT size FROM snapshots WHERE account_id = $1 AND hash = $2")
        .bind(&account.0)
        .bind(hash.to_vec())
        .fetch_optional(&store.pool)
        .await
        .map_err(|e| ServerError::Internal(pg(e)))?;
    r.map(|r| r.try_get::<i64, _>(0).map(|s| s as u64))
        .transpose()
        .map_err(|e| ServerError::Internal(pg(e)))
}

/// Deletes snapshots replaced before `before`: the row and its media
/// references in one transaction, then the file. Returns how many.
pub fn prune(
    store: &mut PgStore,
    objects: &mut crate::s3::S3Store,
    before: i64,
    now: i64,
) -> Result<usize> {
    use inza_sync::media::ObjectStore;
    let rows = store.block_on(
        query::<Postgres>("SELECT account_id, hash FROM snapshots WHERE replaced_at < $1")
            .bind(before)
            .fetch_all(&store.pool),
    )?;
    let mut n = 0;
    for r in rows {
        let account = AccountId(r.try_get(0).map_err(pg)?);
        let hash = bytes32(&r, 1)?;
        let mut tx = store.begin(&account, true)?;
        let refs = tx.fetch_optional(
            query::<Postgres>("DELETE FROM snapshots WHERE account_id = $1 AND hash = $2 AND replaced_at IS NOT NULL RETURNING media_refs")
                .bind(account.0.clone())
                .bind(hash.to_vec()),
        )?;
        let Some(refs) = refs else { continue };
        let refs: Vec<u8> = refs.try_get(0).map_err(pg)?;
        for h in refs.as_chunks::<32>().0 {
            tx.adjust_media_ref(h, -1, now)?;
        }
        tx.commit()?;
        // The same file can be current for another account only if both
        // states are equal; then it has its own row, so keep the file.
        let shared = store.block_on(
            query::<Postgres>("SELECT 1 FROM snapshots WHERE hash = $1")
                .bind(hash.to_vec())
                .fetch_optional(&store.pool),
        )?;
        if shared.is_none() {
            objects.delete(&object_key(&hash))?;
        }
        n += 1;
    }
    Ok(n)
}

// ---- handlers ----

/// `GET /v1/snapshot`.
pub async fn info_handler(State(st): State<AppState>, Authed(c): Authed) -> Response {
    let info = srv!(info(&st, &c.account).await);
    cbor_response(&info)
}

/// Parses a single `Range: bytes=…` against `size`. `Ok(None)`: no range.
/// `Err(())`: unsatisfiable or unsupported (multiple ranges).
#[allow(clippy::result_unit_err)]
pub fn parse_range(h: &str, size: u64) -> std::result::Result<Option<(u64, u64)>, ()> {
    let spec = h.trim().strip_prefix("bytes=").ok_or(())?;
    if spec.contains(',') {
        return Err(());
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (a, b) = (a.trim(), b.trim());
    let last = size.checked_sub(1).ok_or(())?;
    let (lo, hi) = if a.is_empty() {
        // The last `n` bytes.
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        (size.saturating_sub(n), last)
    } else {
        let lo: u64 = a.parse().map_err(|_| ())?;
        let hi = if b.is_empty() {
            last
        } else {
            b.parse::<u64>().map_err(|_| ())?.min(last)
        };
        (lo, hi)
    };
    if lo > hi {
        return Err(());
    }
    Ok(Some((lo, hi)))
}

/// `GET /v1/snapshot/{hash}`, with HTTP `Range` (206), so a download can
/// continue after a failure.
pub async fn file_handler(
    State(st): State<AppState>,
    Authed(c): Authed,
    Path(hash): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(h) = parse_hash(&hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(size) = srv!(size(st.store(), &c.account, &h).await) else {
        return (
            StatusCode::NOT_FOUND,
            "unknown snapshot; GET /v1/snapshot first",
        )
            .into_response();
    };
    let range = match headers.get(RANGE).and_then(|v| v.to_str().ok()) {
        None => None,
        Some(r) => match parse_range(r, size) {
            Ok(r) => r,
            Err(()) => {
                return (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(CONTENT_RANGE, format!("bytes */{size}"))],
                )
                    .into_response();
            }
        },
    };
    let bytes = match (range, size) {
        (_, 0) => Some(Vec::new()),
        (Some((lo, hi)), _) => srv!(
            st.objects()
                .get_range_async(&object_key(&h), lo, hi)
                .await
                .map_err(ServerError::Internal)
        ),
        (None, _) => srv!(
            st.objects()
                .get_async(&object_key(&h))
                .await
                .map_err(ServerError::Internal)
        ),
    };
    let Some(bytes) = bytes else {
        return error_response(ServerError::Internal(Error::Storage(format!(
            "snapshot file {} is missing",
            hex(&h)
        ))));
    };
    let mut r = bytes.into_response();
    let hd = r.headers_mut();
    hd.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.sqlite3"),
    );
    hd.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(v) = HeaderValue::from_str(&format!("\"{}\"", hex(&h))) {
        hd.insert(ETAG, v);
    }
    if let Some((lo, hi)) = range {
        *r.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {lo}-{hi}/{size}")) {
            r.headers_mut().insert(CONTENT_RANGE, v);
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-9", 100), Ok(Some((0, 9))));
        assert_eq!(parse_range("bytes=90-", 100), Ok(Some((90, 99))));
        assert_eq!(parse_range("bytes=-10", 100), Ok(Some((90, 99))));
        assert_eq!(parse_range("bytes=-500", 100), Ok(Some((0, 99))));
        assert_eq!(parse_range("bytes=95-200", 100), Ok(Some((95, 99))));
        assert_eq!(parse_range("bytes=99-99", 100), Ok(Some((99, 99))));
        assert_eq!(parse_range("bytes=100-", 100), Err(()));
        assert_eq!(parse_range("bytes=5-1", 100), Err(()));
        assert_eq!(parse_range("bytes=0-1,5-6", 100), Err(()));
        assert_eq!(parse_range("items=0-1", 100), Err(()));
        assert_eq!(parse_range("bytes=0-0", 0), Err(()));
    }
}
