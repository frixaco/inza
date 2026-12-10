//! Postgres storage: the [`ServerStore`] of inza-sync (SYNC_DESIGN §8.3,
//! §9.2, §13), the media tables ([`MediaIndex`]), and a few account queries
//! that the HTTP layer needs.
//!
//! The inza-sync traits are synchronous. Every call here runs on a blocking
//! thread (`tokio::task::spawn_blocking`) and drives the async sqlx client
//! with [`Handle::block_on`]. A sync request is one transaction that holds the
//! account lock, so one blocking thread per request costs nothing extra.
//!
//! - A write transaction creates the account row if needed and takes the
//!   account lock with `SELECT … FOR UPDATE` (§8.3 step 2).
//! - A read transaction is `REPEATABLE READ READ ONLY` (§8.3 step 6).
//! - The epoch comes from `pg_control_system()` and the timeline ID (§9.2).

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ciborium::value::Value;
use inza_sync::cbor::{self, as_array, as_bytes, as_u64, uint};
use inza_sync::digest::{Digest, card_bucket, rejection_bucket};
use inza_sync::error::{Error, Result};
use inza_sync::media::{BlobRow, MediaIndex, UploadRow};
use inza_sync::outcome::Outcome;
use inza_sync::record::{
    BucketContents, CardEvent, CardEventKind, CardState, Field, Record, Rejection, Remap,
};
use inza_sync::server::{AccountRow, DeviceRow, ServerStore, ServerTx, StoredEvent};
use inza_sync::state::{StateRead, StateStore};
use inza_sync::types::{
    AccountId, DeviceId, Epoch, EventId, GroupId, Hash, RecordId, RecordKey, RecordType, Seq,
    Status, Version,
};
use sqlx_core::migrate::{Migration, MigrationType, Migrator};
use sqlx_core::pool::PoolConnection;
use sqlx_core::query::query;
use sqlx_core::query_scalar::query_scalar;
use sqlx_core::row::Row;
use sqlx_core::sql_str::{AssertSqlSafe, SqlSafeStr};
use sqlx_core::transaction::TransactionManager;
use sqlx_postgres::{PgPool, PgPoolOptions, PgRow, PgTransactionManager, Postgres};
use tokio::runtime::Handle;

use crate::now_ms;

mod media;
mod tx;

pub use media::{AccountMediaView, PgMediaIndex};
pub use tx::PgTx;

/// The embedded migrations (`crates/server/migrations`).
pub fn migrator() -> Migrator {
    let m = |version, description: &'static str, sql: &'static str| {
        Migration::new(
            version,
            Cow::Borrowed(description),
            MigrationType::Simple,
            sql.into_sql_str(),
            false,
        )
    };
    Migrator {
        migrations: Cow::Owned(vec![
            m(1, "init", include_str!("../../migrations/0001_init.sql")),
            m(
                2,
                "entry points",
                include_str!("../../migrations/0002_entry_points.sql"),
            ),
            m(
                3,
                "account media",
                include_str!("../../migrations/0003_account_media.sql"),
            ),
            m(
                4,
                "snapshots",
                include_str!("../../migrations/0004_snapshots.sql"),
            ),
            m(
                5,
                "events group id",
                include_str!("../../migrations/0005_events_group_id.sql"),
            ),
            m(
                6,
                "events group end",
                include_str!("../../migrations/0006_events_group_end.sql"),
            ),
            m(
                7,
                "idempotency created",
                include_str!("../../migrations/0007_idempotency_created.sql"),
            ),
            m(
                8,
                "idempotency owner",
                include_str!("../../migrations/0008_idempotency_owner.sql"),
            ),
            m(
                9,
                "undo log every change",
                include_str!("../../migrations/0009_undo_log_every_change.sql"),
            ),
        ]),
        ..Migrator::DEFAULT
    }
}

/// Connects with retries (the database may still be starting), then runs
/// the migrations.
pub async fn connect(url: &str, max_connections: u32) -> std::result::Result<PgPool, String> {
    let mut wait = std::time::Duration::from_millis(250);
    let mut last = None;
    for _ in 0..12 {
        // One more: the LISTEN task of the live channel takes a pooled
        // connection and keeps it (`PgListener::connect_with`), so requests
        // get `max_connections`.
        match PgPoolOptions::new()
            .max_connections(max_connections + 1)
            .connect(url)
            .await
        {
            Ok(pool) => {
                migrator()
                    .run(&pool)
                    .await
                    .map_err(|e| format!("migrations: {e}"))?;
                return Ok(pool);
            }
            Err(e) => {
                tracing::warn!("postgres not ready: {e}");
                last = Some(e);
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(std::time::Duration::from_secs(5));
            }
        }
    }
    Err(format!(
        "cannot connect to postgres: {}",
        last.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// A Postgres error as a storage error.
pub(crate) fn pg(e: sqlx_core::Error) -> Error {
    Error::Storage(format!("postgres: {e}"))
}

/// How long one statement may take by default ([`PgStore::with_query_timeout`]).
pub const DEFAULT_QUERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// The runtime that drives the async client from blocking code, and how
/// long one statement may take. A hung database (a frozen host, a network
/// that drops packets) keeps the connection open and never answers; the
/// timeout ends the request instead of holding a blocking thread and the
/// account lock for ever.
#[derive(Clone)]
struct Rt {
    handle: Handle,
    timeout: std::time::Duration,
    timing: Option<Arc<Timing>>,
}

/// Where the database time of one request went ([`PgStore::set_timing`]):
/// waiting for a pooled connection, waiting for the account lock, and all
/// statements (the first two included). The HTTP layer reports it in the
/// `Server-Timing` header of `POST /v1/sync`.
#[derive(Debug, Default)]
pub struct Timing {
    pool: AtomicU64,
    lock: AtomicU64,
    db: AtomicU64,
}

impl Timing {
    fn add(c: &AtomicU64, d: std::time::Duration) {
        c.fetch_add(d.as_nanos() as u64, Ordering::Relaxed);
    }

    fn get(c: &AtomicU64) -> std::time::Duration {
        std::time::Duration::from_nanos(c.load(Ordering::Relaxed))
    }

    /// Waiting for a connection from the pool.
    pub fn pool(&self) -> std::time::Duration {
        Self::get(&self.pool)
    }

    /// Waiting for the account lock (`SELECT … FOR UPDATE`, §8.3 step 2).
    pub fn lock(&self) -> std::time::Duration {
        Self::get(&self.lock)
    }

    /// All database calls, pool and lock waits included.
    pub fn db(&self) -> std::time::Duration {
        Self::get(&self.db)
    }
}

/// Which part of [`Timing`] a timed future counts as.
#[derive(Clone, Copy)]
enum Wait {
    Pool,
    Lock,
}

async fn timed<T>(timing: &Option<Arc<Timing>>, w: Wait, f: impl Future<Output = T>) -> T {
    let t0 = std::time::Instant::now();
    let r = f.await;
    if let Some(t) = timing {
        Timing::add(
            match w {
                Wait::Pool => &t.pool,
                Wait::Lock => &t.lock,
            },
            t0.elapsed(),
        );
    }
    r
}

async fn within<T>(
    limit: std::time::Duration,
    f: impl Future<Output = std::result::Result<T, sqlx_core::Error>>,
) -> Result<T> {
    match tokio::time::timeout(limit, f).await {
        Ok(r) => r.map_err(pg),
        Err(_) => Err(Error::Storage(format!(
            "postgres: no answer within {limit:?}"
        ))),
    }
}

fn run<T>(rt: &Rt, f: impl Future<Output = std::result::Result<T, sqlx_core::Error>>) -> Result<T> {
    let t0 = std::time::Instant::now();
    let r = rt.handle.block_on(within(rt.timeout, f));
    if let Some(t) = &rt.timing {
        Timing::add(&t.db, t0.elapsed());
    }
    r
}

/// The current epoch of the database (§9.2): the system identifier and the
/// timeline ID. The timeline is the higher of the last checkpoint's
/// timeline and the timeline of the current WAL insert position, so a
/// promoted standby reports its new timeline before its first checkpoint.
pub async fn current_epoch(
    conn: impl sqlx_core::executor::Executor<'_, Database = Postgres>,
) -> std::result::Result<Epoch, sqlx_core::Error> {
    let row = query::<Postgres>(
        "SELECT (SELECT system_identifier FROM pg_control_system()),
                GREATEST((SELECT timeline_id FROM pg_control_checkpoint()),
                         ('x' || substr(pg_walfile_name(pg_current_wal_lsn()), 1, 8))::bit(32)::int)",
    )
    .fetch_one(conn)
    .await?;
    let sys: i64 = row.try_get(0)?;
    let tl: i32 = row.try_get(1)?;
    Ok(Epoch::from_postgres(sys as u64, tl as u32))
}

fn jumps_to_bytes(j: &[(Seq, Epoch)]) -> Vec<u8> {
    cbor::to_bytes(&Value::Array(
        j.iter()
            .map(|(s, e)| Value::Array(vec![uint(*s), Value::Bytes(e.0.to_vec())]))
            .collect(),
    ))
}

fn jumps_from_bytes(b: &[u8]) -> Result<Vec<(Seq, Epoch)>> {
    let mut out = Vec::new();
    for item in as_array(cbor::from_bytes(b)?)? {
        let mut a = as_array(item)?.into_iter();
        let (Some(s), Some(e)) = (a.next(), a.next()) else {
            return Err(Error::Decode("jump".into()));
        };
        let e: [u8; 16] = as_bytes(e)?
            .try_into()
            .map_err(|_| Error::Decode("jump epoch".into()))?;
        out.push((as_u64(&s)?, Epoch(e)));
    }
    Ok(out)
}

fn epoch_from(b: Option<Vec<u8>>) -> Result<Option<Epoch>> {
    b.map(|b| {
        Ok(Epoch(
            b.try_into().map_err(|_| Error::Decode("epoch".into()))?,
        ))
    })
    .transpose()
}

fn account_from(r: &PgRow) -> Result<AccountRow> {
    Ok(AccountRow {
        epoch: epoch_from(r.try_get(0).map_err(pg)?)?,
        head_seq: r.try_get::<i64, _>(1).map_err(pg)? as u64,
        log_horizon: r.try_get::<i64, _>(2).map_err(pg)? as u64,
        event_count: r.try_get::<i64, _>(3).map_err(pg)? as u64,
        jumps: jumps_from_bytes(&r.try_get::<Vec<u8>, _>(4).map_err(pg)?)?,
    })
}

/// The records that the events of a batch name: their targets and cards.
/// Events that do not decode name nothing (the sync logic rejects them).
pub fn batch_keys<B: AsRef<[u8]>>(batch: &[B], card_type: RecordType) -> Vec<RecordKey> {
    let mut keys = Vec::new();
    for b in batch {
        if let Ok(ev) = inza_sync::event::Event::decode(b.as_ref()) {
            body_keys(&ev.body, card_type, &mut keys);
        }
    }
    keys
}

/// The records that one event body names.
pub fn body_keys(body: &inza_sync::event::Body, card_type: RecordType, keys: &mut Vec<RecordKey>) {
    use inza_sync::event::Body as B;
    let card = |c: &RecordId| RecordKey {
        rtype: card_type,
        id: c.clone(),
    };
    match body {
        B::RecordCreate { key, .. }
        | B::RecordEdit { key, .. }
        | B::RecordDelete { key, .. }
        | B::RecordArchive { key, .. }
        | B::RecordRestore { key, .. }
        | B::TagsChange { key, .. } => keys.push(key.clone()),
        B::Review { card: c, .. } | B::ScheduleSet { card: c, .. } => keys.push(card(c)),
        B::CardRemap { old, new } => keys.extend([card(old), card(new)]),
        _ => {}
    }
}

/// One statement with bound arguments.
pub type PgQuery<'q> = sqlx_core::query::Query<'q, Postgres, sqlx_postgres::PgArguments>;

const ACCOUNT_COLS: &str = "epoch, head_seq, log_horizon, event_count, jumps";

/// A pooled connection that a [`PgStore`] keeps between its calls.
type Slot = Arc<std::sync::Mutex<Option<PoolConnection<Postgres>>>>;

/// Postgres server storage. Cheap to clone (a pool handle).
///
/// One store keeps the connection of its last call and uses it for the
/// next one: a sync request reads the epoch, writes in one transaction and
/// reads in another (§8.3), all on one connection from the pool instead of
/// three. A clone starts without a connection; dropping the store returns
/// it to the pool.
pub struct PgStore {
    pub pool: PgPool,
    rt: Rt,
    card_type: RecordType,
    /// Records that the next write transaction reads in one statement
    /// when it starts ([`PgStore::prefetch`]).
    prefetch: Vec<RecordKey>,
    held: Slot,
}

impl Drop for PgStore {
    fn drop(&mut self) {
        // The kept connection goes back to the pool, which needs the
        // runtime context; the caller may be a plain thread.
        let kept = self.held.lock().unwrap().take();
        if let Some(c) = kept {
            let _g = self.rt.handle.enter();
            drop(c);
        }
    }
}

impl Clone for PgStore {
    fn clone(&self) -> PgStore {
        PgStore {
            pool: self.pool.clone(),
            rt: self.rt.clone(),
            card_type: self.card_type,
            prefetch: self.prefetch.clone(),
            held: Slot::default(),
        }
    }
}

impl PgStore {
    /// Must be called inside the tokio runtime that later drives the
    /// blocking calls.
    pub fn new(pool: PgPool, card_type: RecordType) -> PgStore {
        PgStore {
            pool,
            rt: Rt {
                handle: Handle::current(),
                timeout: DEFAULT_QUERY_TIMEOUT,
                timing: None,
            },
            card_type,
            prefetch: Vec::new(),
            held: Slot::default(),
        }
    }

    /// The kept connection, or one from the pool.
    async fn acquire(&self) -> std::result::Result<PoolConnection<Postgres>, sqlx_core::Error> {
        let kept = self.held.lock().unwrap().take();
        match kept {
            Some(c) => Ok(c),
            None => timed(&self.rt.timing, Wait::Pool, self.pool.acquire()).await,
        }
    }

    /// How long one statement may take.
    pub fn with_query_timeout(mut self, d: std::time::Duration) -> PgStore {
        self.rt.timeout = d;
        self
    }

    /// Counts the database time of the calls that follow in `t`.
    pub fn set_timing(&mut self, t: Arc<Timing>) {
        self.rt.timing = Some(t);
    }

    /// The records that a batch names (its events' targets and cards):
    /// the next write transaction reads them in one statement instead of
    /// one statement each.
    pub fn prefetch(&mut self, keys: Vec<RecordKey>) {
        self.prefetch = keys;
    }

    /// Runs one async query from blocking code.
    pub fn block_on<T>(
        &self,
        f: impl Future<Output = std::result::Result<T, sqlx_core::Error>>,
    ) -> Result<T> {
        run(&self.rt, f)
    }

    /// Runs one async query from async code, with the same timeout as
    /// every statement of the store: a hung database must not hold the
    /// caller for ever.
    pub async fn bounded<T>(
        &self,
        f: impl Future<Output = std::result::Result<T, sqlx_core::Error>>,
    ) -> Result<T> {
        within(self.rt.timeout, f).await
    }

    /// The media tables over the same pool.
    pub fn media(&self) -> PgMediaIndex {
        PgMediaIndex {
            pool: self.pool.clone(),
            rt: self.rt.clone(),
        }
    }

    /// Accounts whose stored epoch differs from `epoch` (they need the head
    /// jump of §9.2).
    pub fn accounts_on_other_epoch(&self, epoch: &Epoch) -> Result<Vec<AccountId>> {
        let ids = self.block_on(
            query_scalar::<Postgres, String>(
                "SELECT account_id FROM accounts WHERE epoch IS NOT NULL AND epoch <> $1",
            )
            .bind(epoch.0.to_vec())
            .fetch_all(&self.pool),
        )?;
        Ok(ids.into_iter().map(AccountId).collect())
    }

    /// Accounts with events older than `before` (candidates for log pruning).
    pub fn accounts_with_events_before(&self, before: i64) -> Result<Vec<AccountId>> {
        let ids = self.block_on(
            query_scalar::<Postgres, String>(
                "SELECT a.account_id FROM accounts a WHERE EXISTS (
                   SELECT 1 FROM events e WHERE e.account_id = a.account_id AND e.seq > a.log_horizon
                     AND e.server_time < $1 AND e.body IS NOT NULL)",
            )
            .bind(before)
            .fetch_all(&self.pool),
        )?;
        Ok(ids.into_iter().map(AccountId).collect())
    }

    /// Sets or clears the push target of a device (§8.1). The sync path
    /// never writes these columns, so a registration cannot race with a sync.
    pub async fn set_push_target(
        &self,
        account: &AccountId,
        device: &DeviceId,
        target: Option<(crate::push::Platform, &str)>,
    ) -> Result<()> {
        self.bounded(
            query::<Postgres>(
                "INSERT INTO devices (account_id, device_id, high_seq, last_seen, push_platform, push_token)
                 VALUES ($1, $2, 0, $3, $4, $5)
                 ON CONFLICT (account_id, device_id) DO UPDATE SET push_platform = $4, push_token = $5",
            )
            .bind(&account.0)
            .bind(device.0.to_vec())
            .bind(now_ms())
            .bind(target.map(|t| t.0.as_str()))
            .bind(target.map(|t| t.1.to_string()))
            .execute(&self.pool),
        )
        .await?;
        Ok(())
    }

    /// Devices of an account with a push target: `(device, platform, token)`.
    /// Rows with an unknown platform are skipped.
    pub async fn push_targets(
        &self,
        account: &AccountId,
    ) -> Result<Vec<(DeviceId, crate::push::Platform, String)>> {
        let rows = self
            .bounded(
                query::<Postgres>(
                    "SELECT device_id, push_platform, push_token FROM devices
                     WHERE account_id = $1 AND push_token IS NOT NULL AND push_platform IS NOT NULL",
                )
                .bind(&account.0)
                .fetch_all(&self.pool),
            )
            .await?;
        let mut out = Vec::new();
        for r in rows {
            let d: Vec<u8> = r.try_get(0).map_err(pg)?;
            let p: String = r.try_get(1).map_err(pg)?;
            if let (Some(d), Some(p)) = (DeviceId::from_slice(&d), crate::push::Platform::parse(&p))
            {
                out.push((d, p, r.try_get(2).map_err(pg)?));
            }
        }
        Ok(out)
    }
}

impl ServerStore for PgStore {
    type Tx<'a> = PgTx;

    fn current_epoch(&mut self) -> Result<Epoch> {
        run(&self.rt, async {
            let mut c = self.acquire().await?;
            let e = current_epoch(&mut *c).await?;
            *self.held.lock().unwrap() = Some(c);
            Ok(e)
        })
    }

    fn begin(&mut self, account: &AccountId, write: bool) -> Result<PgTx> {
        let rt = self.rt.clone();
        let account = account.0.clone();
        let timing = rt.timing.clone();
        let (conn, row) = run(&rt, async {
            let mut conn = self.acquire().await?;
            if write {
                PgTransactionManager::begin(&mut conn, None).await?;
                let lock = || {
                    query::<Postgres>(AssertSqlSafe(format!(
                        "SELECT {ACCOUNT_COLS} FROM accounts WHERE account_id = $1 FOR UPDATE"
                    )))
                    .bind(account.clone())
                };
                // The account row exists from the account's first write on;
                // only a new account needs the insert.
                let r = match timed(&timing, Wait::Lock, lock().fetch_optional(&mut *conn)).await? {
                    Some(r) => r,
                    None => {
                        query::<Postgres>(
                            "INSERT INTO accounts (account_id, jumps, created_at) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                        )
                        .bind(&account)
                        .bind(jumps_to_bytes(&[]))
                        .bind(now_ms())
                        .execute(&mut *conn)
                        .await?;
                        timed(&timing, Wait::Lock, lock().fetch_one(&mut *conn)).await?
                    }
                };
                Ok::<_, sqlx_core::Error>((conn, Some(r)))
            } else {
                PgTransactionManager::begin(
                    &mut conn,
                    Some("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY".into_sql_str()),
                )
                .await?;
                Ok((conn, None))
            }
        })?;
        let row = row.as_ref().map(account_from).transpose()?;
        let mut tx = PgTx::new(
            rt,
            conn,
            self.held.clone(),
            account,
            self.card_type,
            write,
            row,
        );
        let keys = std::mem::take(&mut self.prefetch);
        if write && !keys.is_empty() {
            tx.load_records(keys)?;
        }
        Ok(tx)
    }
}
