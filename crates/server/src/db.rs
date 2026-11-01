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
            m(1, "init", include_str!("../migrations/0001_init.sql")),
            m(
                2,
                "entry points",
                include_str!("../migrations/0002_entry_points.sql"),
            ),
            m(
                3,
                "account media",
                include_str!("../migrations/0003_account_media.sql"),
            ),
            m(
                4,
                "snapshots",
                include_str!("../migrations/0004_snapshots.sql"),
            ),
            m(
                5,
                "events group id",
                include_str!("../migrations/0005_events_group_id.sql"),
            ),
            m(
                6,
                "events group end",
                include_str!("../migrations/0006_events_group_end.sql"),
            ),
            m(
                7,
                "idempotency created",
                include_str!("../migrations/0007_idempotency_created.sql"),
            ),
            m(
                8,
                "idempotency owner",
                include_str!("../migrations/0008_idempotency_owner.sql"),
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
    pub async fn accounts_on_other_epoch(
        &self,
        epoch: &Epoch,
    ) -> std::result::Result<Vec<AccountId>, sqlx_core::Error> {
        let ids: Vec<String> = query_scalar::<Postgres, String>(
            "SELECT account_id FROM accounts WHERE epoch IS NOT NULL AND epoch <> $1",
        )
        .bind(epoch.0.to_vec())
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().map(AccountId).collect())
    }

    /// Accounts with events older than `before` (candidates for log pruning).
    pub async fn accounts_with_events_before(
        &self,
        before: i64,
    ) -> std::result::Result<Vec<AccountId>, sqlx_core::Error> {
        let ids: Vec<String> = query_scalar::<Postgres, String>(
            "SELECT a.account_id FROM accounts a WHERE EXISTS (
               SELECT 1 FROM events e WHERE e.account_id = a.account_id AND e.seq > a.log_horizon
                 AND e.server_time < $1 AND e.body IS NOT NULL)",
        )
        .bind(before)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().map(AccountId).collect())
    }

    /// Sets or clears the push target of a device (§8.1). The sync path
    /// never writes these columns, so a registration cannot race with a sync.
    pub async fn set_push_target(
        &self,
        account: &AccountId,
        device: &DeviceId,
        target: Option<(crate::push::Platform, &str)>,
    ) -> std::result::Result<(), sqlx_core::Error> {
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
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Devices of an account with a push target: `(device, platform, token)`.
    /// Rows with an unknown platform are skipped.
    pub async fn push_targets(
        &self,
        account: &AccountId,
    ) -> std::result::Result<Vec<(DeviceId, crate::push::Platform, String)>, sqlx_core::Error> {
        let rows = query::<Postgres>(
            "SELECT device_id, push_platform, push_token FROM devices
             WHERE account_id = $1 AND push_token IS NOT NULL AND push_platform IS NOT NULL",
        )
        .bind(&account.0)
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::new();
        for r in rows {
            let d: Vec<u8> = r.try_get(0)?;
            let p: String = r.try_get(1)?;
            if let (Some(d), Some(p)) = (DeviceId::from_slice(&d), crate::push::Platform::parse(&p))
            {
                out.push((d, p, r.try_get(2)?));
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
        let mut tx = PgTx {
            rt,
            conn: Some(conn),
            slot: self.held.clone(),
            failed: false,
            account,
            card_type: self.card_type,
            write,
            row,
            digests: None,
            media: Vec::new(),
            saved: Vec::new(),
            c: Cache::default(),
        };
        let keys = std::mem::take(&mut self.prefetch);
        if write && !keys.is_empty() {
            tx.load_records(keys)?;
        }
        Ok(tx)
    }
}

struct Saved {
    name: String,
    media: usize,
    row: Option<AccountRow>,
    digests: Option<HashMap<u8, Digest>>,
}

/// What a transaction has read and written so far (see [`PgTx`]). The
/// maps hold reads and writes; the `dirty` sets name the writes that are
/// not yet sent to Postgres.
#[derive(Default)]
struct Cache {
    records: HashMap<RecordKey, Option<Record>>,
    dirty_records: HashSet<RecordKey>,
    /// What Postgres holds for the dirty records that the transaction
    /// read before it changed them, so the flush writes only the rows
    /// that differ.
    stored_records: HashMap<RecordKey, Option<Record>>,
    card_events: HashMap<EventId, Option<CardEvent>>,
    dirty_card_events: HashSet<EventId>,
    remaps: HashMap<RecordId, Option<Remap>>,
    dirty_remaps: HashSet<RecordId>,
    card_states: HashMap<RecordId, Option<CardState>>,
    dirty_card_states: HashSet<RecordId>,
    rejections: HashMap<EventId, Rejection>,
    devices: HashMap<DeviceId, Option<DeviceRow>>,
    dirty_devices: HashSet<DeviceId>,
    /// New events, in insert order, and their index by ID.
    events: Vec<StoredEvent>,
    event_index: HashMap<EventId, usize>,
    groups_ended: HashMap<GroupId, bool>,
    dirty_digests: BTreeSet<u8>,
    account: bool,
}

impl Cache {
    fn dirty(&self) -> bool {
        !(self.dirty_records.is_empty()
            && self.dirty_card_events.is_empty()
            && self.dirty_remaps.is_empty()
            && self.dirty_card_states.is_empty()
            && self.rejections.is_empty()
            && self.dirty_devices.is_empty()
            && self.events.is_empty()
            && self.dirty_digests.is_empty()
            && !self.account)
    }
}

/// A transaction on one account. Dropping it without [`ServerTx::commit`]
/// rolls it back.
///
/// A sync request of 1000 events made about 13 statements per event, each
/// one round trip while the transaction holds the account lock; under load
/// a large push took tens of seconds. So the transaction caches what it
/// reads and buffers what it writes ([`Cache`]): a read of a record,
/// device, card event, remap or card state that the transaction already
/// read or wrote needs no statement. The caches are exact: a write
/// transaction holds the account lock, so no other transaction changes
/// the account's rows, and a read transaction sees one snapshot. The
/// buffered writes go to Postgres in one statement per table
/// ([`PgTx::flush`]) before any statement that could read them, at a
/// savepoint, and at commit.
pub struct PgTx {
    rt: Rt,
    /// The connection with the open transaction. `None` only after commit.
    conn: Option<PoolConnection<Postgres>>,
    /// Where the connection goes back to after the transaction: the store
    /// that opened it uses it for its next call.
    slot: Slot,
    /// A statement failed: the connection does not go back to the store.
    failed: bool,

    account: String,
    card_type: RecordType,
    write: bool,
    /// The account row (read once, then kept current by `put_account`).
    row: Option<AccountRow>,
    /// All bucket digests of the account, loaded on first use.
    digests: Option<HashMap<u8, Digest>>,
    /// Media reference changes, applied at commit in `sha256` order (one
    /// global row per blob; a fixed order avoids deadlocks between accounts).
    media: Vec<(Hash, i64, i64)>,
    saved: Vec<Saved>,
    c: Cache,
}

impl Drop for PgTx {
    fn drop(&mut self) {
        // An open transaction rolls back: the `ROLLBACK` is queued on the
        // connection and goes before its next statement.
        if let Some(mut c) = self.conn.take() {
            PgTransactionManager::start_rollback(&mut c);
            if self.failed {
                // It may still be busy with a statement that timed out.
                c.close_on_drop();
                let _g = self.rt.handle.enter();
                drop(c);
            } else {
                self.give_back(c);
            }
        }
    }
}

impl PgTx {
    /// Returns the connection to the store that opened the transaction,
    /// or to the pool if that store is gone.
    fn give_back(&self, c: PoolConnection<Postgres>) {
        if Arc::strong_count(&self.slot) > 1 {
            *self.slot.lock().unwrap() = Some(c);
        } else {
            let _g = self.rt.handle.enter();
            drop(c);
        }
    }
}

fn ver_cols(v: &Version) -> (Option<i64>, Option<Vec<u8>>) {
    match v {
        Version::Seq(s) => (Some(*s as i64), None),
        Version::Event(e) => (None, Some(e.to_bytes().to_vec())),
    }
}

fn ver_from(seq: Option<i64>, ev: Option<Vec<u8>>) -> Result<Version> {
    match (seq, ev) {
        (Some(s), None) => Ok(Version::Seq(s as u64)),
        (None, Some(e)) => Ok(Version::Event(
            EventId::from_bytes(&e).ok_or_else(|| Error::Decode("version event".into()))?,
        )),
        _ => Err(Error::Decode("version columns".into())),
    }
}

fn ev_from(b: Option<Vec<u8>>) -> Result<Option<EventId>> {
    b.map(|b| EventId::from_bytes(&b).ok_or_else(|| Error::Decode("event id".into())))
        .transpose()
}

fn ev_col(e: &Option<EventId>) -> Option<Vec<u8>> {
    e.map(|e| e.to_bytes().to_vec())
}

fn event_id_from(b: Vec<u8>) -> Result<EventId> {
    EventId::from_bytes(&b).ok_or_else(|| Error::Decode("event id".into()))
}

const EVENT_COLS: &str = "seq, device_id, device_seq, kind, kind_version, group_id, group_end, device_time, server_time, body_hash, body, outcome";

fn stored_event_from(r: &PgRow) -> Result<StoredEvent> {
    let g = |e| pg(e);
    let device: Vec<u8> = r.try_get(1).map_err(g)?;
    let group: Option<Vec<u8>> = r.try_get(5).map_err(g)?;
    let hash: Vec<u8> = r.try_get(9).map_err(g)?;
    let body: Option<Vec<u8>> = r.try_get(10).map_err(g)?;
    let outcome: Vec<u8> = r.try_get(11).map_err(g)?;
    Ok(StoredEvent {
        seq: r.try_get::<i64, _>(0).map_err(g)? as u64,
        id: EventId::new(
            DeviceId::from_slice(&device).ok_or_else(|| Error::Decode("device id".into()))?,
            r.try_get::<i64, _>(2).map_err(g)? as u64,
        ),
        kind: r.try_get::<i32, _>(3).map_err(g)? as u16,
        kind_version: r.try_get::<i16, _>(4).map_err(g)? as u8,
        group_id: group
            .map(|g| GroupId::try_from(g.as_slice()).map_err(|_| Error::Decode("group id".into())))
            .transpose()?,
        group_end: r.try_get(6).map_err(g)?,
        device_time: r.try_get(7).map_err(g)?,
        server_time: r.try_get(8).map_err(g)?,
        body_hash: hash
            .try_into()
            .map_err(|_| Error::Decode("body hash".into()))?,
        bytes: body.map(Into::into),
        outcome: Outcome::from_bytes(&outcome)?,
    })
}

/// `groups(id)`: the distinct group IDs of account `$1`, one index probe
/// each (a loose index scan of `events_group`), so a query for the open
/// groups does not read every member of every closed group. The last row
/// is `NULL`.
const GROUP_IDS: &str = "WITH RECURSIVE groups(id) AS (
       (SELECT group_id FROM events WHERE account_id = $1 AND group_id IS NOT NULL
        ORDER BY group_id LIMIT 1)
       UNION ALL
       SELECT (SELECT e.group_id FROM events e
               WHERE e.account_id = $1 AND e.group_id > groups.id
               ORDER BY e.group_id LIMIT 1)
       FROM groups WHERE groups.id IS NOT NULL)";

const CARD_EVENT_COLS: &str =
    "event_id, card, seq, kind, time, grade, duration, state_before, state, live";

fn card_event_from(r: &PgRow) -> Result<CardEvent> {
    let g = |e| pg(e);
    Ok(CardEvent {
        id: event_id_from(r.try_get(0).map_err(g)?)?,
        card: RecordId(r.try_get(1).map_err(g)?),
        seq: r.try_get::<i64, _>(2).map_err(g)? as u64,
        kind: CardEventKind::from_code(r.try_get::<i16, _>(3).map_err(g)? as u8)
            .ok_or_else(|| Error::Decode("card event kind".into()))?,
        time: r.try_get(4).map_err(g)?,
        grade: r.try_get::<i16, _>(5).map_err(g)? as u8,
        duration_ms: r.try_get::<i64, _>(6).map_err(g)? as u32,
        state_before: r.try_get(7).map_err(g)?,
        state: r.try_get(8).map_err(g)?,
        live: r.try_get(9).map_err(g)?,
    })
}

fn record_head_from(r: &PgRow, off: usize) -> Result<Record> {
    let g = |e| pg(e);
    Ok(Record {
        status: Status::from_u8(r.try_get::<i16, _>(off).map_err(g)? as u8)
            .ok_or_else(|| Error::Decode("status".into()))?,
        version: ver_from(
            r.try_get(off + 1).map_err(g)?,
            r.try_get(off + 2).map_err(g)?,
        )?,
        last_event: ev_from(r.try_get(off + 3).map_err(g)?)?,
        ..Record::new()
    })
}

fn field_from(r: &PgRow, off: usize) -> Result<(u32, Field)> {
    let g = |e| pg(e);
    Ok((
        r.try_get::<i64, _>(off).map_err(g)? as u32,
        Field {
            value: r.try_get(off + 1).map_err(g)?,
            version: ver_from(
                r.try_get(off + 2).map_err(g)?,
                r.try_get(off + 3).map_err(g)?,
            )?,
            last_event: ev_from(r.try_get(off + 4).map_err(g)?)?,
        },
    ))
}

impl PgTx {
    fn check_write(&self) -> Result<()> {
        if self.write {
            Ok(())
        } else {
            Err(Error::Storage("write in a read-only transaction".into()))
        }
    }

    fn cb(&self, card: &RecordId) -> i16 {
        card_bucket(self.card_type, &card.0) as i16
    }

    fn conn(&mut self) -> &mut sqlx_postgres::PgConnection {
        self.conn.as_mut().expect("open transaction")
    }

    /// Runs one call on the connection; a failure keeps the connection
    /// from going back to the store.
    fn on_conn<T>(
        &mut self,
        f: impl AsyncFnOnce(
            &mut sqlx_postgres::PgConnection,
        ) -> std::result::Result<T, sqlx_core::Error>,
    ) -> Result<T> {
        let rt = self.rt.clone();
        let r = run(&rt, f(self.conn()));
        self.failed |= r.is_err();
        r
    }

    /// One statement, without flushing the buffered writes first.
    fn q_exec(&mut self, q: PgQuery<'_>) -> Result<u64> {
        self.on_conn(async |c| q.execute(c).await)
            .map(|r| r.rows_affected())
    }

    fn q_all(&mut self, q: PgQuery<'_>) -> Result<Vec<PgRow>> {
        self.on_conn(async |c| q.fetch_all(c).await)
    }

    fn q_opt(&mut self, q: PgQuery<'_>) -> Result<Option<PgRow>> {
        self.on_conn(async |c| q.fetch_optional(c).await)
    }

    /// Runs one statement in this transaction. Returns the rows affected.
    /// For the tables that the server keeps next to the replica
    /// (snapshots), which must change in the same transaction. The
    /// buffered writes go first, and the caches are dropped after.
    pub fn execute(&mut self, q: PgQuery<'_>) -> Result<u64> {
        self.flush()?;
        let n = self.q_exec(q)?;
        self.invalidate();
        Ok(n)
    }

    pub fn fetch_optional(&mut self, q: PgQuery<'_>) -> Result<Option<PgRow>> {
        self.flush()?;
        let r = self.q_opt(q)?;
        self.invalidate();
        Ok(r)
    }

    /// The account ID of this transaction.
    pub fn account_id(&self) -> &str {
        &self.account
    }

    /// Drops the read caches. Only after a flush: nothing may be dirty.
    fn invalidate(&mut self) {
        debug_assert!(!self.c.dirty());
        self.c = Cache::default();
    }

    /// True when the event cannot be stored: its device has no row, or a
    /// lower `high_seq` (an event is stored only with `high_seq + 1`,
    /// §8.3). Only from what the transaction already knows.
    fn known_absent(&self, id: &EventId) -> bool {
        match self.c.devices.get(&id.device) {
            Some(None) => true,
            Some(Some(d)) => id.seq > d.high_seq,
            None => false,
        }
    }

    fn load_digests(&mut self) -> Result<&mut HashMap<u8, Digest>> {
        if self.digests.is_none() {
            let rows = self.q_all(
                query::<Postgres>(
                    "SELECT bucket, digest FROM digest_buckets WHERE account_id = $1",
                )
                .bind(self.account.clone()),
            )?;
            let mut m = HashMap::new();
            for r in rows {
                let b: i16 = r.try_get(0).map_err(pg)?;
                let d: Vec<u8> = r.try_get(1).map_err(pg)?;
                m.insert(
                    b as u8,
                    Digest(d.try_into().map_err(|_| Error::Decode("digest".into()))?),
                );
            }
            self.digests = Some(m);
        }
        Ok(self.digests.as_mut().expect("loaded"))
    }

    /// Reads records into the cache in one statement. A key without a row
    /// is cached as absent.
    fn load_records(&mut self, mut keys: Vec<RecordKey>) -> Result<()> {
        keys.sort();
        keys.dedup();
        keys.retain(|k| !self.c.records.contains_key(k));
        if keys.is_empty() {
            return Ok(());
        }
        let rows = self.q_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "{} AND (r.rtype, r.id) IN (SELECT * FROM UNNEST($2::int4[], $3::bytea[]))",
                RECORD_SQL
                    .replacen("t.tags", "t.tags, r.rtype, r.id", 1)
                    .replace(" AND r.rtype = $2 AND r.id = $3", "")
            )))
            .bind(self.account.clone())
            .bind(keys.iter().map(|k| k.rtype as i32).collect::<Vec<_>>())
            .bind(keys.iter().map(|k| k.id.0.clone()).collect::<Vec<_>>()),
        )?;
        for k in keys {
            self.c.records.insert(k, None);
        }
        for r in &rows {
            let key = RecordKey {
                rtype: r.try_get::<i32, _>(10).map_err(pg)? as RecordType,
                id: RecordId(r.try_get(11).map_err(pg)?),
            };
            self.c.records.insert(key, Some(record_from(r)?));
        }
        Ok(())
    }

    /// Sends the buffered writes: one statement per table and kind of
    /// change.
    fn flush(&mut self) -> Result<()> {
        if !self.c.dirty() {
            return Ok(());
        }
        let c = &mut self.c;
        let records = take_dirty(&mut c.dirty_records, &c.records);
        let stored_records = std::mem::take(&mut c.stored_records);
        let card_events = take_dirty(&mut c.dirty_card_events, &c.card_events);
        let remaps = take_dirty(&mut c.dirty_remaps, &c.remaps);
        let card_states = take_dirty(&mut c.dirty_card_states, &c.card_states);
        let rejections: Vec<Rejection> = c.rejections.drain().map(|(_, r)| r).collect();
        let devices: Vec<DeviceRow> = take_dirty(&mut c.dirty_devices, &c.devices)
            .into_iter()
            .filter_map(|(_, d)| d)
            .collect();
        let events = std::mem::take(&mut c.events);
        c.event_index.clear();
        let digests = std::mem::take(&mut c.dirty_digests);
        let account = std::mem::take(&mut c.account);

        self.flush_records(records, stored_records)?;
        self.flush_card_events(card_events)?;
        self.flush_remaps(remaps)?;
        self.flush_card_states(card_states)?;
        self.flush_rejections(rejections)?;
        self.flush_events(events)?;
        self.flush_devices(devices)?;
        self.flush_digests(digests)?;
        if account {
            self.flush_account()?;
        }
        Ok(())
    }

    /// `DELETE FROM {table} WHERE account_id = $1 AND {col} = ANY($2)`.
    fn delete_any(&mut self, table: &str, col: &str, ids: Vec<Vec<u8>>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE account_id = $1 AND {col} = ANY($2)"
            )))
            .bind(self.account.clone())
            .bind(ids),
        )
        .map(|_| ())
    }

    /// Records: only the rows that differ from what Postgres holds
    /// ([`Cache::stored_records`]). A record that the transaction did not
    /// read first has its fields and tags replaced as a whole.
    ///
    /// Rows go in key order, the order of the primary keys: Postgres then
    /// adds index entries side by side instead of all over the index (the
    /// 190 000 field rows of 10 000 new notes: 40% less time).
    fn flush_records(
        &mut self,
        mut recs: Vec<(RecordKey, Option<Record>)>,
        mut stored: HashMap<RecordKey, Option<Record>>,
    ) -> Result<()> {
        if recs.is_empty() {
            return Ok(());
        }
        recs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        // Records deleted, and records whose stored rows are unknown.
        let (mut gone, mut unknown) = (KeyCols::default(), KeyCols::default());
        let mut heads = RecordCols::default();
        // New fields are inserted, changed ones updated: an upsert of every
        // row costs half as much again as an insert (10 000 new notes:
        // 190 000 field rows).
        let mut fields = FieldCols::default();
        let (mut changed, mut gone_fields) = (FieldCols::default(), FieldCols::default());
        let (mut tags, mut gone_tags) = (TagCols::default(), TagCols::default());
        for (k, new) in &recs {
            let Some(new) = new else {
                gone.push(k);
                continue;
            };
            let old = match stored.remove(k) {
                Some(old) => old,
                None => {
                    unknown.push(k);
                    None
                }
            };
            let old = old.as_ref();
            if old.is_none_or(|o| {
                (o.status, &o.version, o.last_event) != (new.status, &new.version, new.last_event)
            }) {
                heads.push(k, new);
            }
            for (fid, f) in &new.fields {
                match old.and_then(|o| o.fields.get(fid)) {
                    None => fields.push(k, *fid, f),
                    Some(x) if x != f => changed.push(k, *fid, f),
                    Some(_) => {}
                }
            }
            for tag in &new.tags {
                if !old.is_some_and(|o| o.tags.contains(tag)) {
                    tags.push(k, tag);
                }
            }
            if let Some(o) = old {
                for (fid, f) in o
                    .fields
                    .iter()
                    .filter(|(fid, _)| !new.fields.contains_key(fid))
                {
                    gone_fields.push(k, *fid, f);
                }
                for tag in o.tags.difference(&new.tags) {
                    gone_tags.push(k, tag);
                }
            }
        }
        for keys in [&gone, &unknown] {
            self.delete_keys("fields", keys)?;
            self.delete_keys("tags", keys)?;
        }
        self.delete_keys("records", &gone)?;
        if !gone_fields.rtype.is_empty() {
            self.q_exec(
                query::<Postgres>(
                    "DELETE FROM fields WHERE account_id = $1 AND (rtype, id, field) IN
                     (SELECT * FROM UNNEST($2::int4[], $3::bytea[], $4::int8[]))",
                )
                .bind(self.account.clone())
                .bind(gone_fields.rtype)
                .bind(gone_fields.id)
                .bind(gone_fields.field),
            )?;
        }
        if !gone_tags.rtype.is_empty() {
            self.q_exec(
                query::<Postgres>(
                    "DELETE FROM tags WHERE account_id = $1 AND (rtype, id, tag) IN
                     (SELECT * FROM UNNEST($2::int4[], $3::bytea[], $4::text[]))",
                )
                .bind(self.account.clone())
                .bind(gone_tags.rtype)
                .bind(gone_tags.id)
                .bind(gone_tags.tag),
            )?;
        }
        self.upsert_heads(heads)?;
        self.insert_fields(fields)?;
        self.update_fields(changed)?;
        self.insert_tags(tags)
    }

    /// `DELETE FROM {table}` the rows of the records `keys`.
    fn delete_keys(&mut self, table: &str, keys: &KeyCols) -> Result<()> {
        if keys.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE account_id = $1 AND (rtype, id) IN
                 (SELECT * FROM UNNEST($2::int4[], $3::bytea[]))"
            )))
            .bind(self.account.clone())
            .bind(keys.rtype.clone())
            .bind(keys.id.clone()),
        )
        .map(|_| ())
    }

    fn upsert_heads(&mut self, r: RecordCols) -> Result<()> {
        if r.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO records (account_id, rtype, id, bucket, status, ver, ver_ev, last_ev)
                 SELECT $1, * FROM UNNEST($2::int4[], $3::bytea[], $4::int2[], $5::int2[], $6::int8[], $7::bytea[], $8::bytea[])
                 ON CONFLICT (account_id, rtype, id) DO UPDATE SET
                   status = EXCLUDED.status, ver = EXCLUDED.ver, ver_ev = EXCLUDED.ver_ev, last_ev = EXCLUDED.last_ev",
            )
            .bind(self.account.clone())
            .bind(r.rtype)
            .bind(r.id)
            .bind(r.bucket)
            .bind(r.status)
            .bind(r.ver)
            .bind(r.ver_ev)
            .bind(r.last_ev),
        )
        .map(|_| ())
    }

    /// From [`COPY_MIN_ROWS`] rows on, by `COPY`: it costs a fifth less per
    /// row than `INSERT … UNNEST` (the 190 000 field rows of 10 000 new
    /// notes), but one more round trip, which a small flush keeps.
    fn insert_fields(&mut self, f: FieldCols) -> Result<()> {
        if f.rtype.len() >= COPY_MIN_ROWS {
            let mut rows = CopyRows::default();
            for i in 0..f.rtype.len() {
                rows.row(9)
                    .bytes(self.account.as_bytes())
                    .bytes(&f.rtype[i].to_be_bytes())
                    .bytes(&f.id[i])
                    .bytes(&f.field[i].to_be_bytes())
                    .bytes(&f.bucket[i].to_be_bytes())
                    .bytes(&f.value[i])
                    .opt(f.ver[i].map(i64::to_be_bytes).as_ref().map(|b| &b[..]))
                    .opt(f.ver_ev[i].as_deref())
                    .opt(f.last_ev[i].as_deref());
            }
            let data = rows.finish();
            return self
                .on_conn(async |c| {
                    let mut copy = c
                        .copy_in_raw(
                            "COPY fields (account_id, rtype, id, field, bucket, value, ver, ver_ev, last_ev)
                             FROM STDIN (FORMAT binary)",
                        )
                        .await?;
                    copy.send(data).await?;
                    copy.finish().await
                })
                .map(|_| ());
        }
        if f.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO fields (account_id, rtype, id, field, bucket, value, ver, ver_ev, last_ev)
                 SELECT $1, * FROM UNNEST($2::int4[], $3::bytea[], $4::int8[], $5::int2[], $6::bytea[], $7::int8[], $8::bytea[], $9::bytea[])",
            )
            .bind(self.account.clone())
            .bind(f.rtype)
            .bind(f.id)
            .bind(f.field)
            .bind(f.bucket)
            .bind(f.value)
            .bind(f.ver)
            .bind(f.ver_ev)
            .bind(f.last_ev),
        )
        .map(|_| ())
    }

    fn update_fields(&mut self, f: FieldCols) -> Result<()> {
        if f.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "UPDATE fields f SET value = u.value, ver = u.ver, ver_ev = u.ver_ev, last_ev = u.last_ev
                 FROM UNNEST($2::int4[], $3::bytea[], $4::int8[], $5::bytea[], $6::int8[], $7::bytea[], $8::bytea[])
                   AS u(rtype, id, field, value, ver, ver_ev, last_ev)
                 WHERE f.account_id = $1 AND f.rtype = u.rtype AND f.id = u.id AND f.field = u.field",
            )
            .bind(self.account.clone())
            .bind(f.rtype)
            .bind(f.id)
            .bind(f.field)
            .bind(f.value)
            .bind(f.ver)
            .bind(f.ver_ev)
            .bind(f.last_ev),
        )
        .map(|_| ())
    }

    fn insert_tags(&mut self, t: TagCols) -> Result<()> {
        if t.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO tags (account_id, rtype, id, tag, bucket)
                 SELECT $1, * FROM UNNEST($2::int4[], $3::bytea[], $4::text[], $5::int2[])",
            )
            .bind(self.account.clone())
            .bind(t.rtype)
            .bind(t.id)
            .bind(t.tag)
            .bind(t.bucket),
        )
        .map(|_| ())
    }

    fn flush_card_events(&mut self, events: Vec<(EventId, Option<CardEvent>)>) -> Result<()> {
        let (gone, live): (Vec<_>, Vec<_>) = events.into_iter().partition(|(_, e)| e.is_none());
        let gone = gone.iter().map(|(id, _)| id.to_bytes().to_vec()).collect();
        self.delete_any("card_events", "event_id", gone)?;
        let es: Vec<CardEvent> = live.into_iter().filter_map(|(_, e)| e).collect();
        if es.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO card_events (account_id, event_id, card, bucket, seq, kind, time, grade, duration, state_before, state, live)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::bytea[], $4::int2[], $5::int8[], $6::int2[], $7::int8[], $8::int2[], $9::int8[], $10::bytea[], $11::bytea[], $12::bool[])
                 ON CONFLICT (account_id, event_id) DO UPDATE SET
                   card = EXCLUDED.card, bucket = EXCLUDED.bucket, seq = EXCLUDED.seq, kind = EXCLUDED.kind,
                   time = EXCLUDED.time, grade = EXCLUDED.grade, duration = EXCLUDED.duration,
                   state_before = EXCLUDED.state_before, state = EXCLUDED.state, live = EXCLUDED.live",
            )
            .bind(self.account.clone())
            .bind(es.iter().map(|e| e.id.to_bytes().to_vec()).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.card.0.clone()).collect::<Vec<_>>())
            .bind(es.iter().map(|e| self.cb(&e.card)).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.seq as i64).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.kind.code() as i16).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.time).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.grade as i16).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.duration_ms as i64).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.state_before.clone()).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.state.clone()).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.live).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    fn flush_remaps(&mut self, remaps: Vec<(RecordId, Option<Remap>)>) -> Result<()> {
        let (gone, live): (Vec<_>, Vec<_>) = remaps.into_iter().partition(|(_, r)| r.is_none());
        self.delete_any(
            "remaps",
            "old",
            gone.into_iter().map(|(o, _)| o.0).collect(),
        )?;
        let rs: Vec<(RecordId, Remap)> = live
            .into_iter()
            .filter_map(|(o, r)| Some((o, r?)))
            .collect();
        if rs.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO remaps (account_id, old, new, bucket, seq)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::bytea[], $4::int2[], $5::int8[])
                 ON CONFLICT (account_id, old) DO UPDATE SET new = EXCLUDED.new, bucket = EXCLUDED.bucket, seq = EXCLUDED.seq",
            )
            .bind(self.account.clone())
            .bind(rs.iter().map(|(o, _)| o.0.clone()).collect::<Vec<_>>())
            .bind(rs.iter().map(|(_, r)| r.new.0.clone()).collect::<Vec<_>>())
            .bind(rs.iter().map(|(o, _)| self.cb(o)).collect::<Vec<_>>())
            .bind(rs.iter().map(|(_, r)| r.seq as i64).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    fn flush_card_states(&mut self, states: Vec<(RecordId, Option<CardState>)>) -> Result<()> {
        let (gone, live): (Vec<_>, Vec<_>) = states.into_iter().partition(|(_, s)| s.is_none());
        self.delete_any(
            "card_state",
            "card",
            gone.into_iter().map(|(c, _)| c.0).collect(),
        )?;
        let ss: Vec<(RecordId, CardState)> = live
            .into_iter()
            .filter_map(|(c, s)| Some((c, s?)))
            .collect();
        if ss.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO card_state (account_id, card, bucket, schedule, memory, answered)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::int2[], $4::bytea[], $5::bytea[], $6::bool[])
                 ON CONFLICT (account_id, card) DO UPDATE SET
                   bucket = EXCLUDED.bucket, schedule = EXCLUDED.schedule, memory = EXCLUDED.memory, answered = EXCLUDED.answered",
            )
            .bind(self.account.clone())
            .bind(ss.iter().map(|(c, _)| c.0.clone()).collect::<Vec<_>>())
            .bind(ss.iter().map(|(c, _)| self.cb(c)).collect::<Vec<_>>())
            .bind(ss.iter().map(|(_, s)| s.schedule.clone()).collect::<Vec<_>>())
            .bind(ss.iter().map(|(_, s)| s.memory.clone()).collect::<Vec<_>>())
            .bind(ss.iter().map(|(_, s)| s.answered).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    fn flush_rejections(&mut self, rs: Vec<Rejection>) -> Result<()> {
        if rs.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO rejections (account_id, event_id, bucket, seq, kind, reason)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::int2[], $4::int8[], $5::int4[], $6::text[])
                 ON CONFLICT (account_id, event_id) DO UPDATE SET
                   bucket = EXCLUDED.bucket, seq = EXCLUDED.seq, kind = EXCLUDED.kind, reason = EXCLUDED.reason",
            )
            .bind(self.account.clone())
            .bind(rs.iter().map(|r| r.event.to_bytes().to_vec()).collect::<Vec<_>>())
            .bind(rs.iter().map(|r| rejection_bucket(&r.event) as i16).collect::<Vec<_>>())
            .bind(rs.iter().map(|r| r.seq as i64).collect::<Vec<_>>())
            .bind(rs.iter().map(|r| r.kind as i32).collect::<Vec<_>>())
            .bind(rs.iter().map(|r| r.reason.clone()).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    fn flush_events(&mut self, e: Vec<StoredEvent>) -> Result<()> {
        if e.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO events (account_id, seq, device_id, device_seq, kind, kind_version, body, body_hash, outcome,
                                     pending, group_id, group_end, device_time, server_time)
                 SELECT $1, * FROM UNNEST($2::int8[], $3::bytea[], $4::int8[], $5::int4[], $6::int2[], $7::bytea[], $8::bytea[],
                                          $9::bytea[], $10::bool[], $11::bytea[], $12::bool[], $13::int8[], $14::int8[])",
            )
            .bind(self.account.clone())
            .bind(e.iter().map(|e| e.seq as i64).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.id.device.0.to_vec()).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.id.seq as i64).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.kind as i32).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.kind_version as i16).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.bytes.as_ref().map(|b| b.to_vec())).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.body_hash.to_vec()).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.outcome.to_bytes()).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.outcome.is_pending()).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.group_id.map(|g| g.to_vec())).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.group_end).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.device_time).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.server_time).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    /// Push columns belong to the registration endpoint.
    fn flush_devices(&mut self, ds: Vec<DeviceRow>) -> Result<()> {
        if ds.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO devices (account_id, device_id, high_seq, last_seen)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::int8[], $4::int8[])
                 ON CONFLICT (account_id, device_id) DO UPDATE SET high_seq = EXCLUDED.high_seq, last_seen = EXCLUDED.last_seen",
            )
            .bind(self.account.clone())
            .bind(ds.iter().map(|d| d.device_id.0.to_vec()).collect::<Vec<_>>())
            .bind(ds.iter().map(|d| d.high_seq as i64).collect::<Vec<_>>())
            .bind(ds.iter().map(|d| d.last_seen).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    /// A bucket digest of zero has no row.
    fn flush_digests(&mut self, buckets: BTreeSet<u8>) -> Result<()> {
        let m = self.digests.clone().unwrap_or_default();
        let (zero, set): (Vec<u8>, Vec<u8>) = buckets
            .into_iter()
            .partition(|b| m.get(b).is_none_or(|d| *d == Digest::ZERO));
        if !zero.is_empty() {
            self.q_exec(
                query::<Postgres>(
                    "DELETE FROM digest_buckets WHERE account_id = $1 AND bucket = ANY($2)",
                )
                .bind(self.account.clone())
                .bind(zero.iter().map(|b| *b as i16).collect::<Vec<_>>()),
            )?;
        }
        if !set.is_empty() {
            self.q_exec(
                query::<Postgres>(
                    "INSERT INTO digest_buckets (account_id, bucket, digest)
                     SELECT $1, * FROM UNNEST($2::int2[], $3::bytea[])
                     ON CONFLICT (account_id, bucket) DO UPDATE SET digest = EXCLUDED.digest",
                )
                .bind(self.account.clone())
                .bind(set.iter().map(|b| *b as i16).collect::<Vec<_>>())
                .bind(set.iter().map(|b| m[b].0.to_vec()).collect::<Vec<_>>()),
            )?;
        }
        Ok(())
    }

    fn flush_account(&mut self) -> Result<()> {
        let Some(row) = self.row.clone() else {
            return Ok(());
        };
        self.q_exec(
            query::<Postgres>(
                "UPDATE accounts SET epoch = $2, head_seq = $3, log_horizon = $4, event_count = $5, jumps = $6 WHERE account_id = $1",
            )
            .bind(self.account.clone())
            .bind(row.epoch.map(|e| e.0.to_vec()))
            .bind(row.head_seq as i64)
            .bind(row.log_horizon as i64)
            .bind(row.event_count as i64)
            .bind(jumps_to_bytes(&row.jumps)),
        )
        .map(|_| ())
    }
}

/// The entries of `map` that `dirty` names, with their new values;
/// empties `dirty`.
fn take_dirty<K: Clone + Eq + std::hash::Hash, V: Clone>(
    dirty: &mut HashSet<K>,
    map: &HashMap<K, Option<V>>,
) -> Vec<(K, Option<V>)> {
    dirty
        .drain()
        .map(|k| {
            let v = map.get(&k).cloned().flatten();
            (k, v)
        })
        .collect()
}

/// The keys of records, for one `… IN (SELECT * FROM UNNEST(…))`.
#[derive(Default)]
struct KeyCols {
    rtype: Vec<i32>,
    id: Vec<Vec<u8>>,
}

impl KeyCols {
    fn push(&mut self, k: &RecordKey) {
        self.rtype.push(k.rtype as i32);
        self.id.push(k.id.0.clone());
    }
}

/// Columns of `records` rows, for one `INSERT … UNNEST`.
#[derive(Default)]
struct RecordCols {
    rtype: Vec<i32>,
    id: Vec<Vec<u8>>,
    bucket: Vec<i16>,
    status: Vec<i16>,
    ver: Vec<Option<i64>>,
    ver_ev: Vec<Option<Vec<u8>>>,
    last_ev: Vec<Option<Vec<u8>>>,
}

impl RecordCols {
    fn push(&mut self, k: &RecordKey, rec: &Record) {
        let (v, ve) = ver_cols(&rec.version);
        self.rtype.push(k.rtype as i32);
        self.id.push(k.id.0.clone());
        self.bucket.push(k.bucket() as i16);
        self.status.push(rec.status as i16);
        self.ver.push(v);
        self.ver_ev.push(ve);
        self.last_ev.push(ev_col(&rec.last_event));
    }
}

/// Columns of `fields` rows.
#[derive(Default)]
struct FieldCols {
    rtype: Vec<i32>,
    id: Vec<Vec<u8>>,
    field: Vec<i64>,
    bucket: Vec<i16>,
    value: Vec<Vec<u8>>,
    ver: Vec<Option<i64>>,
    ver_ev: Vec<Option<Vec<u8>>>,
    last_ev: Vec<Option<Vec<u8>>>,
}

impl FieldCols {
    fn push(&mut self, k: &RecordKey, fid: u32, x: &Field) {
        let (v, ve) = ver_cols(&x.version);
        self.rtype.push(k.rtype as i32);
        self.id.push(k.id.0.clone());
        self.field.push(fid as i64);
        self.bucket.push(k.bucket() as i16);
        self.value.push(x.value.clone());
        self.ver.push(v);
        self.ver_ev.push(ve);
        self.last_ev.push(ev_col(&x.last_event));
    }
}

/// New field rows from which [`PgTx::insert_fields`] uses `COPY`.
const COPY_MIN_ROWS: usize = 1000;

/// Rows for one `COPY … FROM STDIN (FORMAT binary)`, in the binary copy
/// format of Postgres: each row is its column count, then each value as
/// its length (-1 for NULL) and its big-endian bytes.
#[derive(Default)]
struct CopyRows {
    buf: Vec<u8>,
}

impl CopyRows {
    fn row(&mut self, columns: i16) -> &mut Self {
        if self.buf.is_empty() {
            // Signature, flags, header extension length.
            self.buf
                .extend_from_slice(b"PGCOPY\n\xff\r\n\0\0\0\0\0\0\0\0\0");
        }
        self.buf.extend_from_slice(&columns.to_be_bytes());
        self
    }

    fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(&(v.len() as i32).to_be_bytes());
        self.buf.extend_from_slice(v);
        self
    }

    fn opt(&mut self, v: Option<&[u8]>) -> &mut Self {
        match v {
            Some(v) => self.bytes(v),
            None => {
                self.buf.extend_from_slice(&(-1i32).to_be_bytes());
                self
            }
        }
    }

    /// The data with its trailer. At least one row.
    fn finish(mut self) -> Vec<u8> {
        self.buf.extend_from_slice(&(-1i16).to_be_bytes());
        self.buf
    }
}

/// Columns of `tags` rows.
#[derive(Default)]
struct TagCols {
    rtype: Vec<i32>,
    id: Vec<Vec<u8>>,
    tag: Vec<String>,
    bucket: Vec<i16>,
}

impl TagCols {
    fn push(&mut self, k: &RecordKey, tag: &str) {
        self.rtype.push(k.rtype as i32);
        self.id.push(k.id.0.clone());
        self.tag.push(tag.to_string());
        self.bucket.push(k.bucket() as i16);
    }
}

/// A record with its fields and tags, in one statement.
const RECORD_SQL: &str = "SELECT r.status, r.ver, r.ver_ev, r.last_ev, f.fs, f.vals, f.vers, f.vevs, f.levs, t.tags
     FROM records r
     LEFT JOIN LATERAL (
       SELECT array_agg(field ORDER BY field) fs, array_agg(value ORDER BY field) vals,
              array_agg(ver ORDER BY field) vers, array_agg(ver_ev ORDER BY field) vevs,
              array_agg(last_ev ORDER BY field) levs
       FROM fields x WHERE x.account_id = r.account_id AND x.rtype = r.rtype AND x.id = r.id) f ON true
     LEFT JOIN LATERAL (
       SELECT array_agg(tag) tags FROM tags y
       WHERE y.account_id = r.account_id AND y.rtype = r.rtype AND y.id = r.id) t ON true
     WHERE r.account_id = $1 AND r.rtype = $2 AND r.id = $3";

fn record_from(r: &PgRow) -> Result<Record> {
    let g = |e| pg(e);
    let mut rec = record_head_from(r, 0)?;
    let fs: Option<Vec<i64>> = r.try_get(4).map_err(g)?;
    let vals: Option<Vec<Vec<u8>>> = r.try_get(5).map_err(g)?;
    let vers: Option<Vec<Option<i64>>> = r.try_get(6).map_err(g)?;
    let vevs: Option<Vec<Option<Vec<u8>>>> = r.try_get(7).map_err(g)?;
    let levs: Option<Vec<Option<Vec<u8>>>> = r.try_get(8).map_err(g)?;
    let tags: Option<Vec<String>> = r.try_get(9).map_err(g)?;
    let fields = fs
        .unwrap_or_default()
        .into_iter()
        .zip(vals.unwrap_or_default())
        .zip(vers.unwrap_or_default())
        .zip(vevs.unwrap_or_default())
        .zip(levs.unwrap_or_default());
    for ((((f, value), v), ve), le) in fields {
        rec.fields.insert(
            f as u32,
            Field {
                value,
                version: ver_from(v, ve)?,
                last_event: ev_from(le)?,
            },
        );
    }
    rec.tags.extend(tags.unwrap_or_default());
    Ok(rec)
}

impl StateRead for PgTx {
    fn record(&mut self, key: &RecordKey) -> Result<Option<Record>> {
        if let Some(r) = self.c.records.get(key) {
            return Ok(r.clone());
        }
        let r = self.q_opt(
            query::<Postgres>(RECORD_SQL)
                .bind(self.account.clone())
                .bind(key.rtype as i32)
                .bind(key.id.0.clone()),
        )?;
        let rec = r.as_ref().map(record_from).transpose()?;
        self.c.records.insert(key.clone(), rec.clone());
        Ok(rec)
    }

    fn card_event(&mut self, id: &EventId) -> Result<Option<CardEvent>> {
        if let Some(e) = self.c.card_events.get(id) {
            return Ok(e.clone());
        }
        // A card event has the ID of a stored event.
        if self.known_absent(id) {
            return Ok(None);
        }
        let r = self.q_opt(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {CARD_EVENT_COLS} FROM card_events WHERE account_id = $1 AND event_id = $2"
            )))
            .bind(self.account.clone())
            .bind(id.to_bytes().to_vec()),
        )?;
        let e = r.as_ref().map(card_event_from).transpose()?;
        self.c.card_events.insert(*id, e.clone());
        Ok(e)
    }

    fn card_events(&mut self, card: &RecordId) -> Result<Vec<CardEvent>> {
        let rows = self.q_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {CARD_EVENT_COLS} FROM card_events WHERE account_id = $1 AND card = $2 ORDER BY event_id"
            )))
            .bind(self.account.clone())
            .bind(card.0.clone()),
        )?;
        // Stored rows, with what this transaction wrote or read on top.
        let mut out: Vec<CardEvent> = rows
            .iter()
            .map(card_event_from)
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|e| !self.c.card_events.contains_key(&e.id))
            .collect();
        out.extend(
            self.c
                .card_events
                .values()
                .flatten()
                .filter(|e| e.card == *card)
                .cloned(),
        );
        out.sort_by_key(|e| e.id);
        Ok(out)
    }

    fn remap(&mut self, old: &RecordId) -> Result<Option<Remap>> {
        if let Some(r) = self.c.remaps.get(old) {
            return Ok(r.clone());
        }
        let r = self.q_opt(
            query::<Postgres>("SELECT new, seq FROM remaps WHERE account_id = $1 AND old = $2")
                .bind(self.account.clone())
                .bind(old.0.clone()),
        )?;
        let r = r
            .map(|r| {
                Ok::<_, Error>(Remap {
                    old: old.clone(),
                    new: RecordId(r.try_get(0).map_err(pg)?),
                    seq: r.try_get::<i64, _>(1).map_err(pg)? as u64,
                })
            })
            .transpose()?;
        self.c.remaps.insert(old.clone(), r.clone());
        Ok(r)
    }

    fn card_state(&mut self, card: &RecordId) -> Result<Option<CardState>> {
        if let Some(s) = self.c.card_states.get(card) {
            return Ok(s.clone());
        }
        let r = self.q_opt(
            query::<Postgres>("SELECT schedule, memory, answered FROM card_state WHERE account_id = $1 AND card = $2")
                .bind(self.account.clone())
                .bind(card.0.clone()),
        )?;
        let s = r
            .map(|r| {
                Ok::<_, Error>(CardState {
                    schedule: r.try_get(0).map_err(pg)?,
                    memory: r.try_get(1).map_err(pg)?,
                    answered: r.try_get(2).map_err(pg)?,
                })
            })
            .transpose()?;
        self.c.card_states.insert(card.clone(), s.clone());
        Ok(s)
    }
}

impl StateStore for PgTx {
    fn put_record(&mut self, key: &RecordKey, rec: Option<&Record>) -> Result<()> {
        self.check_write()?;
        let c = &mut self.c;
        if let Some(old) = c.records.insert(key.clone(), rec.cloned())
            && !c.dirty_records.contains(key)
        {
            c.stored_records.insert(key.clone(), old);
        }
        c.dirty_records.insert(key.clone());
        Ok(())
    }

    fn put_card_event(&mut self, e: &CardEvent) -> Result<()> {
        self.check_write()?;
        self.c.card_events.insert(e.id, Some(e.clone()));
        self.c.dirty_card_events.insert(e.id);
        Ok(())
    }

    fn delete_card_event(&mut self, id: &EventId) -> Result<()> {
        self.check_write()?;
        self.c.card_events.insert(*id, None);
        self.c.dirty_card_events.insert(*id);
        Ok(())
    }

    fn put_remap(&mut self, old: &RecordId, r: Option<&Remap>) -> Result<()> {
        self.check_write()?;
        self.c.remaps.insert(old.clone(), r.cloned());
        self.c.dirty_remaps.insert(old.clone());
        Ok(())
    }

    fn put_rejection(&mut self, r: &Rejection) -> Result<()> {
        self.check_write()?;
        self.c.rejections.insert(r.event, r.clone());
        Ok(())
    }

    fn put_card_state(&mut self, card: &RecordId, s: Option<&CardState>) -> Result<()> {
        self.check_write()?;
        self.c.card_states.insert(card.clone(), s.cloned());
        self.c.dirty_card_states.insert(card.clone());
        Ok(())
    }

    fn bucket_digest(&mut self, b: u8) -> Result<Digest> {
        Ok(self.load_digests()?.get(&b).copied().unwrap_or_default())
    }

    fn put_bucket_digest(&mut self, b: u8, d: &Digest) -> Result<()> {
        self.check_write()?;
        let m = self.load_digests()?;
        if *d == Digest::ZERO {
            m.remove(&b);
        } else {
            m.insert(b, *d);
        }
        self.c.dirty_digests.insert(b);
        Ok(())
    }

    fn bucket_contents(&mut self, b: u8) -> Result<BucketContents> {
        self.flush()?;
        let acc = self.account.clone();
        let bb = b as i16;
        // Records with fields and tags, in key order (rtype, then id bytes).
        let heads = self.q_all(
            query::<Postgres>(
                "SELECT rtype, id, status, ver, ver_ev, last_ev FROM records WHERE account_id = $1 AND bucket = $2 ORDER BY rtype, id",
            )
            .bind(acc.clone())
            .bind(bb),
        )?;
        let mut records: Vec<(RecordKey, Record)> = Vec::with_capacity(heads.len());
        let mut index: HashMap<(i32, Vec<u8>), usize> = HashMap::new();
        for r in &heads {
            let rtype: i32 = r.try_get(0).map_err(pg)?;
            let id: Vec<u8> = r.try_get(1).map_err(pg)?;
            index.insert((rtype, id.clone()), records.len());
            records.push((
                RecordKey {
                    rtype: rtype as RecordType,
                    id: RecordId(id),
                },
                record_head_from(r, 2)?,
            ));
        }
        for r in self.q_all(
            query::<Postgres>(
                "SELECT rtype, id, field, value, ver, ver_ev, last_ev FROM fields WHERE account_id = $1 AND bucket = $2",
            )
            .bind(acc.clone())
            .bind(bb),
        )? {
            let k = (r.try_get::<i32, _>(0).map_err(pg)?, r.try_get::<Vec<u8>, _>(1).map_err(pg)?);
            let (f, x) = field_from(&r, 2)?;
            let i = *index.get(&k).ok_or_else(|| Error::Storage("field without record".into()))?;
            records[i].1.fields.insert(f, x);
        }
        for r in self.q_all(
            query::<Postgres>(
                "SELECT rtype, id, tag FROM tags WHERE account_id = $1 AND bucket = $2",
            )
            .bind(acc.clone())
            .bind(bb),
        )? {
            let k = (
                r.try_get::<i32, _>(0).map_err(pg)?,
                r.try_get::<Vec<u8>, _>(1).map_err(pg)?,
            );
            let i = *index
                .get(&k)
                .ok_or_else(|| Error::Storage("tag without record".into()))?;
            records[i].1.tags.insert(r.try_get(2).map_err(pg)?);
        }
        let card_events = self
            .q_all(
                query::<Postgres>(AssertSqlSafe(format!(
                    "SELECT {CARD_EVENT_COLS} FROM card_events WHERE account_id = $1 AND bucket = $2 ORDER BY event_id"
                )))
                .bind(acc.clone())
                .bind(bb),
            )?
            .iter()
            .map(card_event_from)
            .collect::<Result<Vec<_>>>()?;
        let remaps = self
            .q_all(
                query::<Postgres>("SELECT old, new, seq FROM remaps WHERE account_id = $1 AND bucket = $2 ORDER BY old")
                    .bind(acc.clone())
                    .bind(bb),
            )?
            .iter()
            .map(|r| {
                Ok(Remap {
                    old: RecordId(r.try_get(0).map_err(pg)?),
                    new: RecordId(r.try_get(1).map_err(pg)?),
                    seq: r.try_get::<i64, _>(2).map_err(pg)? as u64,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let rejections = self
            .q_all(
                query::<Postgres>(
                    "SELECT event_id, seq, kind, reason FROM rejections WHERE account_id = $1 AND bucket = $2 ORDER BY event_id",
                )
                .bind(acc)
                .bind(bb),
            )?
            .iter()
            .map(|r| {
                Ok(Rejection {
                    event: event_id_from(r.try_get(0).map_err(pg)?)?,
                    seq: r.try_get::<i64, _>(1).map_err(pg)? as u64,
                    kind: r.try_get::<i32, _>(2).map_err(pg)? as u16,
                    reason: r.try_get(3).map_err(pg)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(BucketContents {
            bucket: b,
            records,
            card_events,
            remaps,
            rejections,
        })
    }

    fn card_states(&mut self, b: u8) -> Result<Vec<(RecordId, CardState)>> {
        self.flush()?;
        let rows = self.q_all(
            query::<Postgres>(
                "SELECT card, schedule, memory, answered FROM card_state WHERE account_id = $1 AND bucket = $2 ORDER BY card",
            )
            .bind(self.account.clone())
            .bind(b as i16),
        )?;
        rows.iter()
            .map(|r| {
                Ok((
                    RecordId(r.try_get(0).map_err(pg)?),
                    CardState {
                        schedule: r.try_get(1).map_err(pg)?,
                        memory: r.try_get(2).map_err(pg)?,
                        answered: r.try_get(3).map_err(pg)?,
                    },
                ))
            })
            .collect()
    }

    fn clear_bucket(&mut self, b: u8) -> Result<()> {
        self.check_write()?;
        self.flush()?;
        for t in [
            "records",
            "fields",
            "tags",
            "card_events",
            "remaps",
            "card_state",
            "rejections",
            "digest_buckets",
        ] {
            self.q_exec(
                query::<Postgres>(AssertSqlSafe(format!(
                    "DELETE FROM {t} WHERE account_id = $1 AND bucket = $2"
                )))
                .bind(self.account.clone())
                .bind(b as i16),
            )?;
        }
        self.invalidate();
        self.load_digests()?.remove(&b);
        Ok(())
    }
}

impl ServerTx for PgTx {
    fn account(&mut self) -> Result<AccountRow> {
        if let Some(r) = &self.row {
            return Ok(r.clone());
        }
        let r = self.q_opt(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {ACCOUNT_COLS} FROM accounts WHERE account_id = $1"
            )))
            .bind(self.account.clone()),
        )?;
        let row = r
            .as_ref()
            .map(account_from)
            .transpose()?
            .unwrap_or_default();
        self.row = Some(row.clone());
        Ok(row)
    }

    fn put_account(&mut self, row: &AccountRow) -> Result<()> {
        self.check_write()?;
        self.row = Some(row.clone());
        self.c.account = true;
        Ok(())
    }

    fn device(&mut self, id: &DeviceId) -> Result<Option<DeviceRow>> {
        if let Some(d) = self.c.devices.get(id) {
            return Ok(d.clone());
        }
        let r = self.q_opt(
            query::<Postgres>("SELECT high_seq, last_seen, push_token FROM devices WHERE account_id = $1 AND device_id = $2")
                .bind(self.account.clone())
                .bind(id.0.to_vec()),
        )?;
        let d = r
            .map(|r| {
                Ok::<_, Error>(DeviceRow {
                    device_id: *id,
                    high_seq: r.try_get::<i64, _>(0).map_err(pg)? as u64,
                    last_seen: r.try_get::<Option<i64>, _>(1).map_err(pg)?.unwrap_or(0),
                    push_token: r.try_get(2).map_err(pg)?,
                })
            })
            .transpose()?;
        self.c.devices.insert(*id, d.clone());
        Ok(d)
    }

    fn put_device(&mut self, row: &DeviceRow) -> Result<()> {
        self.check_write()?;
        self.c.devices.insert(row.device_id, Some(row.clone()));
        self.c.dirty_devices.insert(row.device_id);
        Ok(())
    }

    fn event_by_id(&mut self, id: &EventId) -> Result<Option<StoredEvent>> {
        if let Some(i) = self.c.event_index.get(id) {
            return Ok(Some(self.c.events[*i].clone()));
        }
        if self.known_absent(id) {
            return Ok(None);
        }
        let r = self.q_opt(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events WHERE account_id = $1 AND device_id = $2 AND device_seq = $3"
            )))
            .bind(self.account.clone())
            .bind(id.device.0.to_vec())
            .bind(id.seq as i64),
        )?;
        r.as_ref().map(stored_event_from).transpose()
    }

    fn event_at(&mut self, seq: Seq) -> Result<Option<StoredEvent>> {
        // New events have the highest seqs, in order.
        if let Some(first) = self.c.events.first()
            && seq >= first.seq
        {
            return Ok(self.c.events.get((seq - first.seq) as usize).cloned());
        }
        let r = self.q_opt(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events WHERE account_id = $1 AND seq = $2"
            )))
            .bind(self.account.clone())
            .bind(seq as i64),
        )?;
        r.as_ref().map(stored_event_from).transpose()
    }

    fn events_after(&mut self, after: Seq, max_bytes: usize) -> Result<(Vec<StoredEvent>, bool)> {
        const CHUNK: i64 = 256;
        self.flush()?;
        let mut out: Vec<StoredEvent> = Vec::new();
        let mut size = 0;
        let mut from = after;
        loop {
            let rows = self.q_all(
                query::<Postgres>(AssertSqlSafe(format!(
                    "SELECT {EVENT_COLS} FROM events WHERE account_id = $1 AND seq > $2 ORDER BY seq LIMIT $3"
                )))
                .bind(self.account.clone())
                .bind(from as i64)
                .bind(CHUNK),
            )?;
            let n = rows.len() as i64;
            for r in &rows {
                let e = stored_event_from(r)?;
                if !out.is_empty() && size + e.size() > max_bytes {
                    return Ok((out, true));
                }
                size += e.size();
                from = e.seq;
                out.push(e);
            }
            if n < CHUNK {
                return Ok((out, false));
            }
        }
    }

    fn group_members(&mut self, group: &GroupId) -> Result<Vec<StoredEvent>> {
        self.flush()?;
        let rows = self.q_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events e
                 WHERE account_id = $1 AND group_id = $2 AND pending
                   AND NOT EXISTS (SELECT 1 FROM events x WHERE x.account_id = $1
                                   AND x.group_id = $2 AND x.group_end)
                 ORDER BY seq"
            )))
            .bind(self.account.clone())
            .bind(group.to_vec()),
        )?;
        let members: Vec<StoredEvent> =
            rows.iter().map(stored_event_from).collect::<Result<_>>()?;
        // The group is decided next, member by member (§5.3): read the
        // records that they name in one statement, not one each.
        let bodies: Vec<&[u8]> = members.iter().filter_map(|m| m.bytes.as_deref()).collect();
        self.load_records(batch_keys(&bodies, self.card_type))?;
        Ok(members)
    }

    fn group_ended(&mut self, group: &GroupId) -> Result<bool> {
        if let Some(e) = self.c.groups_ended.get(group) {
            return Ok(*e);
        }
        let row = self.q_opt(
            query::<Postgres>("SELECT 1 AS one FROM events WHERE account_id = $1 AND group_id = $2 AND group_end LIMIT 1")
                .bind(self.account.clone())
                .bind(group.to_vec()),
        )?;
        self.c.groups_ended.insert(*group, row.is_some());
        Ok(row.is_some())
    }

    /// The open groups first, one index probe per group, then the members
    /// of those only. In one statement, the planner joined every member
    /// of every group (members stay `pending` after their group ends) and
    /// only then dropped those of closed groups: the time grew with all
    /// grouped events of the account.
    fn open_group_members(&mut self) -> Result<Vec<StoredEvent>> {
        self.flush()?;
        let open: Vec<Vec<u8>> = self
            .q_all(
                query::<Postgres>(AssertSqlSafe(format!(
                    "{GROUP_IDS} SELECT g.id FROM groups g
                     WHERE g.id IS NOT NULL
                       AND NOT EXISTS (SELECT 1 FROM events x WHERE x.account_id = $1
                                       AND x.group_id = g.id AND x.group_end)"
                )))
                .bind(self.account.clone()),
            )?
            .iter()
            .map(|r| r.try_get(0).map_err(pg))
            .collect::<Result<_>>()?;
        if open.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.q_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events
                 WHERE account_id = $1 AND group_id = ANY($2) AND pending
                 ORDER BY seq"
            )))
            .bind(self.account.clone())
            .bind(open),
        )?;
        rows.iter().map(stored_event_from).collect()
    }

    fn insert_event(&mut self, ev: &StoredEvent) -> Result<()> {
        self.check_write()?;
        if let Some(last) = self.c.events.last()
            && ev.seq != last.seq + 1
        {
            return Err(Error::Storage(format!(
                "event seq {} after {}",
                ev.seq, last.seq
            )));
        }
        if let (Some(g), true) = (ev.group_id, ev.group_end) {
            self.c.groups_ended.insert(g, true);
        }
        self.c.event_index.insert(ev.id, self.c.events.len());
        self.c.events.push(ev.clone());
        Ok(())
    }

    fn drop_body(&mut self, seq: Seq) -> Result<()> {
        self.check_write()?;
        self.flush()?;
        self.q_exec(
            query::<Postgres>("UPDATE events SET body = NULL WHERE account_id = $1 AND seq = $2")
                .bind(self.account.clone())
                .bind(seq as i64),
        )
        .map(|_| ())
    }

    fn adjust_media_ref(&mut self, sha: &Hash, delta: i64, now: i64) -> Result<()> {
        self.check_write()?;
        self.media.push((*sha, delta, now));
        Ok(())
    }

    fn savepoint(&mut self) -> Result<()> {
        self.flush()?;
        let name = format!("sp{}", self.saved.len());
        self.q_exec(query::<Postgres>(AssertSqlSafe(format!(
            "SAVEPOINT {name}"
        ))))?;
        self.saved.push(Saved {
            name,
            media: self.media.len(),
            row: self.row.clone(),
            digests: self.digests.clone(),
        });
        Ok(())
    }

    fn rollback_to_savepoint(&mut self) -> Result<()> {
        let s = self
            .saved
            .pop()
            .ok_or_else(|| Error::Storage("no savepoint".into()))?;
        // Writes since the savepoint: unsent ones are dropped, sent ones
        // roll back; the caches may hold either, so they go too.
        self.c = Cache::default();
        self.q_exec(query::<Postgres>(AssertSqlSafe(format!(
            "ROLLBACK TO SAVEPOINT {}",
            s.name
        ))))?;
        self.q_exec(query::<Postgres>(AssertSqlSafe(format!(
            "RELEASE SAVEPOINT {}",
            s.name
        ))))?;
        self.media.truncate(s.media);
        self.row = s.row;
        self.digests = s.digests;
        Ok(())
    }

    fn release_savepoint(&mut self) -> Result<()> {
        let s = self
            .saved
            .pop()
            .ok_or_else(|| Error::Storage("no savepoint".into()))?;
        self.q_exec(query::<Postgres>(AssertSqlSafe(format!(
            "RELEASE SAVEPOINT {}",
            s.name
        ))))
        .map(|_| ())
    }

    fn commit(mut self) -> Result<()> {
        self.flush()?;
        let mut media = std::mem::take(&mut self.media);
        // Stable: the changes of one blob keep their order.
        media.sort_by_key(|m| m.0);
        for (sha, delta, now) in media {
            let q = query_scalar::<Postgres, i64>(ADJUST_REF_SQL)
                .bind(sha.to_vec())
                .bind(delta)
                .bind(now);
            let count: i64 = self.on_conn(async |c| q.fetch_one(c).await)?;
            if count < 0 {
                return Err(Error::Storage(format!(
                    "negative ref count for {}",
                    inza_sync::types::hex(&sha)
                )));
            }
            // The same change for this account: download access (§10).
            let account = self.account.clone();
            self.q_exec(
                query::<Postgres>(
                    "INSERT INTO account_media (account_id, sha256, ref_count) VALUES ($1, $2, $3)
                     ON CONFLICT (account_id, sha256) DO UPDATE SET ref_count = account_media.ref_count + EXCLUDED.ref_count",
                )
                .bind(account)
                .bind(sha.to_vec())
                .bind(delta),
            )?;
        }
        self.on_conn(async |c| PgTransactionManager::commit(c).await)?;
        // Back to the store: Drop sees no open transaction.
        let c = self.conn.take().expect("open transaction");
        self.give_back(c);
        Ok(())
    }
}

/// Changes the global reference count of a blob in one statement, so
/// concurrent transactions of different accounts never lose an update.
/// `$1` sha256, `$2` delta, `$3` now. Returns the new count.
const ADJUST_REF_SQL: &str = "INSERT INTO media_blobs (sha256, size, ref_count, zero_since)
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
    pool: PgPool,
    rt: Rt,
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
