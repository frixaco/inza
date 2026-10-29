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
use std::collections::HashMap;
use std::future::Future;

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
use sqlx_core::query::query;
use sqlx_core::query_scalar::query_scalar;
use sqlx_core::row::Row;
use sqlx_core::sql_str::{AssertSqlSafe, SqlSafeStr};
use sqlx_core::transaction::Transaction;
use sqlx_postgres::{PgPool, PgPoolOptions, PgRow, Postgres};
use tokio::runtime::Handle;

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
        match PgPoolOptions::new()
            .max_connections(max_connections)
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

fn db(e: sqlx_core::Error) -> Error {
    Error::Storage(format!("postgres: {e}"))
}

fn run<T>(
    rt: &Handle,
    f: impl Future<Output = std::result::Result<T, sqlx_core::Error>>,
) -> Result<T> {
    rt.block_on(f).map_err(db)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// The current epoch of the database (§9.2): the system identifier and the
/// timeline ID. The timeline is the higher of the last checkpoint's
/// timeline and the timeline of the current WAL insert position, so a
/// promoted standby reports its new timeline before its first checkpoint.
pub async fn current_epoch(pool: &PgPool) -> std::result::Result<Epoch, sqlx_core::Error> {
    let row = query::<Postgres>(
        "SELECT (SELECT system_identifier FROM pg_control_system()),
                GREATEST((SELECT timeline_id FROM pg_control_checkpoint()),
                         ('x' || substr(pg_walfile_name(pg_current_wal_lsn()), 1, 8))::bit(32)::int)",
    )
    .fetch_one(pool)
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
        epoch: epoch_from(r.try_get(0).map_err(db)?)?,
        head_seq: r.try_get::<i64, _>(1).map_err(db)? as u64,
        log_horizon: r.try_get::<i64, _>(2).map_err(db)? as u64,
        event_count: r.try_get::<i64, _>(3).map_err(db)? as u64,
        jumps: jumps_from_bytes(&r.try_get::<Vec<u8>, _>(4).map_err(db)?)?,
    })
}

/// One statement with bound arguments.
pub type PgQuery<'q> = sqlx_core::query::Query<'q, Postgres, sqlx_postgres::PgArguments>;

const ACCOUNT_COLS: &str = "epoch, head_seq, log_horizon, event_count, jumps";

/// Postgres server storage. Cheap to clone (a pool handle).
#[derive(Clone)]
pub struct PgStore {
    pub pool: PgPool,
    rt: Handle,
    card_type: RecordType,
}

impl PgStore {
    /// Must be called inside the tokio runtime that later drives the
    /// blocking calls.
    pub fn new(pool: PgPool, card_type: RecordType) -> PgStore {
        PgStore {
            pool,
            rt: Handle::current(),
            card_type,
        }
    }

    /// Runs one async query from blocking code.
    pub fn block_on<T>(
        &self,
        f: impl Future<Output = std::result::Result<T, sqlx_core::Error>>,
    ) -> Result<T> {
        run(&self.rt, f)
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
        run(&self.rt, current_epoch(&self.pool))
    }

    fn begin(&mut self, account: &AccountId, write: bool) -> Result<PgTx> {
        let rt = self.rt.clone();
        let account = account.0.clone();
        let (tx, row) = rt
            .block_on(async {
                if write {
                    let mut tx = self.pool.begin().await?;
                    query::<Postgres>(
                        "INSERT INTO accounts (account_id, jumps, created_at) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
                    )
                    .bind(&account)
                    .bind(jumps_to_bytes(&[]))
                    .bind(now_ms())
                    .execute(&mut *tx)
                    .await?;
                    let r = query::<Postgres>(AssertSqlSafe(format!(
                        "SELECT {ACCOUNT_COLS} FROM accounts WHERE account_id = $1 FOR UPDATE"
                    )))
                    .bind(&account)
                    .fetch_one(&mut *tx)
                    .await?;
                    Ok::<_, sqlx_core::Error>((tx, Some(r)))
                } else {
                    let tx = self.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
                    Ok((tx, None))
                }
            })
            .map_err(db)?;
        let row = row.as_ref().map(account_from).transpose()?;
        Ok(PgTx {
            rt,
            tx: Some(tx),
            account,
            card_type: self.card_type,
            write,
            row,
            digests: None,
            media: Vec::new(),
            saved: Vec::new(),
        })
    }
}

struct Saved {
    name: String,
    media: usize,
    row: Option<AccountRow>,
    digests: Option<HashMap<u8, Digest>>,
}

/// A transaction on one account. Dropping it without [`ServerTx::commit`]
/// rolls it back.
pub struct PgTx {
    rt: Handle,
    /// `None` only after commit.
    tx: Option<Transaction<'static, Postgres>>,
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
}

impl Drop for PgTx {
    fn drop(&mut self) {
        // Dropping an open transaction queues its rollback on the pooled
        // connection, which needs the runtime context; the caller may be a
        // plain thread.
        if let Some(tx) = self.tx.take() {
            let _g = self.rt.enter();
            drop(tx);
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
    let g = |e| db(e);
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

const CARD_EVENT_COLS: &str =
    "event_id, card, seq, kind, time, grade, duration, state_before, state, live";

fn card_event_from(r: &PgRow) -> Result<CardEvent> {
    let g = |e| db(e);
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
    let g = |e| db(e);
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
    let g = |e| db(e);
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

    /// Runs one statement that returns nothing.
    fn exec(&mut self, q: PgQuery<'_>) -> Result<()> {
        self.execute(q).map(|_| ())
    }

    /// Runs one statement in this transaction. Returns the rows affected.
    /// For the tables that the server keeps next to the replica
    /// (snapshots), which must change in the same transaction.
    pub fn execute(&mut self, q: PgQuery<'_>) -> Result<u64> {
        run(
            &self.rt,
            q.execute(&mut **self.tx.as_mut().expect("open transaction")),
        )
        .map(|r| r.rows_affected())
    }

    pub fn fetch_all(&mut self, q: PgQuery<'_>) -> Result<Vec<PgRow>> {
        run(
            &self.rt,
            q.fetch_all(&mut **self.tx.as_mut().expect("open transaction")),
        )
    }

    pub fn fetch_optional(&mut self, q: PgQuery<'_>) -> Result<Option<PgRow>> {
        run(
            &self.rt,
            q.fetch_optional(&mut **self.tx.as_mut().expect("open transaction")),
        )
    }

    /// The account ID of this transaction.
    pub fn account_id(&self) -> &str {
        &self.account
    }

    fn load_digests(&mut self) -> Result<&mut HashMap<u8, Digest>> {
        if self.digests.is_none() {
            let rows = self.fetch_all(
                query::<Postgres>(
                    "SELECT bucket, digest FROM digest_buckets WHERE account_id = $1",
                )
                .bind(self.account.clone()),
            )?;
            let mut m = HashMap::new();
            for r in rows {
                let b: i16 = r.try_get(0).map_err(db)?;
                let d: Vec<u8> = r.try_get(1).map_err(db)?;
                m.insert(
                    b as u8,
                    Digest(d.try_into().map_err(|_| Error::Decode("digest".into()))?),
                );
            }
            self.digests = Some(m);
        }
        Ok(self.digests.as_mut().expect("loaded"))
    }
}

impl StateRead for PgTx {
    fn record(&mut self, key: &RecordKey) -> Result<Option<Record>> {
        let acc = self.account.clone();
        let Some(r) = self.fetch_optional(
            query::<Postgres>("SELECT status, ver, ver_ev, last_ev FROM records WHERE account_id = $1 AND rtype = $2 AND id = $3")
                .bind(acc.clone())
                .bind(key.rtype as i32)
                .bind(key.id.0.clone()),
        )?
        else {
            return Ok(None);
        };
        let mut rec = record_head_from(&r, 0)?;
        for r in self.fetch_all(
            query::<Postgres>(
                "SELECT field, value, ver, ver_ev, last_ev FROM fields WHERE account_id = $1 AND rtype = $2 AND id = $3",
            )
            .bind(acc.clone())
            .bind(key.rtype as i32)
            .bind(key.id.0.clone()),
        )? {
            let (f, x) = field_from(&r, 0)?;
            rec.fields.insert(f, x);
        }
        for r in self.fetch_all(
            query::<Postgres>(
                "SELECT tag FROM tags WHERE account_id = $1 AND rtype = $2 AND id = $3",
            )
            .bind(acc)
            .bind(key.rtype as i32)
            .bind(key.id.0.clone()),
        )? {
            rec.tags.insert(r.try_get(0).map_err(db)?);
        }
        Ok(Some(rec))
    }

    fn card_event(&mut self, id: &EventId) -> Result<Option<CardEvent>> {
        let r = self.fetch_optional(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {CARD_EVENT_COLS} FROM card_events WHERE account_id = $1 AND event_id = $2"
            )))
            .bind(self.account.clone())
            .bind(id.to_bytes().to_vec()),
        )?;
        r.as_ref().map(card_event_from).transpose()
    }

    fn card_events(&mut self, card: &RecordId) -> Result<Vec<CardEvent>> {
        let rows = self.fetch_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {CARD_EVENT_COLS} FROM card_events WHERE account_id = $1 AND card = $2 ORDER BY event_id"
            )))
            .bind(self.account.clone())
            .bind(card.0.clone()),
        )?;
        rows.iter().map(card_event_from).collect()
    }

    fn remap(&mut self, old: &RecordId) -> Result<Option<Remap>> {
        let r = self.fetch_optional(
            query::<Postgres>("SELECT new, seq FROM remaps WHERE account_id = $1 AND old = $2")
                .bind(self.account.clone())
                .bind(old.0.clone()),
        )?;
        r.map(|r| {
            Ok(Remap {
                old: old.clone(),
                new: RecordId(r.try_get(0).map_err(db)?),
                seq: r.try_get::<i64, _>(1).map_err(db)? as u64,
            })
        })
        .transpose()
    }

    fn card_state(&mut self, card: &RecordId) -> Result<Option<CardState>> {
        let r = self.fetch_optional(
            query::<Postgres>("SELECT schedule, memory, answered FROM card_state WHERE account_id = $1 AND card = $2")
                .bind(self.account.clone())
                .bind(card.0.clone()),
        )?;
        r.map(|r| {
            Ok(CardState {
                schedule: r.try_get(0).map_err(db)?,
                memory: r.try_get(1).map_err(db)?,
                answered: r.try_get(2).map_err(db)?,
            })
        })
        .transpose()
    }
}

impl StateStore for PgTx {
    fn put_record(&mut self, key: &RecordKey, rec: Option<&Record>) -> Result<()> {
        self.check_write()?;
        let acc = self.account.clone();
        let rtype = key.rtype as i32;
        let id = key.id.0.clone();
        let b = key.bucket() as i16;
        self.exec(
            query::<Postgres>(
                "DELETE FROM fields WHERE account_id = $1 AND rtype = $2 AND id = $3",
            )
            .bind(acc.clone())
            .bind(rtype)
            .bind(id.clone()),
        )?;
        self.exec(
            query::<Postgres>("DELETE FROM tags WHERE account_id = $1 AND rtype = $2 AND id = $3")
                .bind(acc.clone())
                .bind(rtype)
                .bind(id.clone()),
        )?;
        let Some(r) = rec else {
            return self.exec(
                query::<Postgres>(
                    "DELETE FROM records WHERE account_id = $1 AND rtype = $2 AND id = $3",
                )
                .bind(acc)
                .bind(rtype)
                .bind(id),
            );
        };
        let (v, ve) = ver_cols(&r.version);
        self.exec(
            query::<Postgres>(
                "INSERT INTO records (account_id, rtype, id, bucket, status, ver, ver_ev, last_ev)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                 ON CONFLICT (account_id, rtype, id) DO UPDATE SET
                   status = EXCLUDED.status, ver = EXCLUDED.ver, ver_ev = EXCLUDED.ver_ev, last_ev = EXCLUDED.last_ev",
            )
            .bind(acc.clone())
            .bind(rtype)
            .bind(id.clone())
            .bind(b)
            .bind(r.status as i16)
            .bind(v)
            .bind(ve)
            .bind(ev_col(&r.last_event)),
        )?;
        for (f, x) in &r.fields {
            let (v, ve) = ver_cols(&x.version);
            self.exec(
                query::<Postgres>(
                    "INSERT INTO fields (account_id, rtype, id, field, bucket, value, ver, ver_ev, last_ev)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                )
                .bind(acc.clone())
                .bind(rtype)
                .bind(id.clone())
                .bind(*f as i64)
                .bind(b)
                .bind(x.value.clone())
                .bind(v)
                .bind(ve)
                .bind(ev_col(&x.last_event)),
            )?;
        }
        for t in &r.tags {
            self.exec(
                query::<Postgres>("INSERT INTO tags (account_id, rtype, id, tag, bucket) VALUES ($1, $2, $3, $4, $5)")
                    .bind(acc.clone())
                    .bind(rtype)
                    .bind(id.clone())
                    .bind(t.clone())
                    .bind(b),
            )?;
        }
        Ok(())
    }

    fn put_card_event(&mut self, e: &CardEvent) -> Result<()> {
        self.check_write()?;
        let b = self.cb(&e.card);
        self.exec(
            query::<Postgres>(
                "INSERT INTO card_events (account_id, event_id, card, bucket, seq, kind, time, grade, duration, state_before, state, live)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
                 ON CONFLICT (account_id, event_id) DO UPDATE SET
                   card = EXCLUDED.card, bucket = EXCLUDED.bucket, seq = EXCLUDED.seq, kind = EXCLUDED.kind,
                   time = EXCLUDED.time, grade = EXCLUDED.grade, duration = EXCLUDED.duration,
                   state_before = EXCLUDED.state_before, state = EXCLUDED.state, live = EXCLUDED.live",
            )
            .bind(self.account.clone())
            .bind(e.id.to_bytes().to_vec())
            .bind(e.card.0.clone())
            .bind(b)
            .bind(e.seq as i64)
            .bind(e.kind.code() as i16)
            .bind(e.time)
            .bind(e.grade as i16)
            .bind(e.duration_ms as i64)
            .bind(e.state_before.clone())
            .bind(e.state.clone())
            .bind(e.live),
        )
    }

    fn delete_card_event(&mut self, id: &EventId) -> Result<()> {
        self.check_write()?;
        self.exec(
            query::<Postgres>("DELETE FROM card_events WHERE account_id = $1 AND event_id = $2")
                .bind(self.account.clone())
                .bind(id.to_bytes().to_vec()),
        )
    }

    fn put_remap(&mut self, old: &RecordId, r: Option<&Remap>) -> Result<()> {
        self.check_write()?;
        let acc = self.account.clone();
        match r {
            Some(r) => {
                let b = self.cb(old);
                self.exec(
                    query::<Postgres>(
                        "INSERT INTO remaps (account_id, old, new, bucket, seq) VALUES ($1, $2, $3, $4, $5)
                         ON CONFLICT (account_id, old) DO UPDATE SET new = EXCLUDED.new, bucket = EXCLUDED.bucket, seq = EXCLUDED.seq",
                    )
                    .bind(acc)
                    .bind(old.0.clone())
                    .bind(r.new.0.clone())
                    .bind(b)
                    .bind(r.seq as i64),
                )
            }
            None => self.exec(
                query::<Postgres>("DELETE FROM remaps WHERE account_id = $1 AND old = $2")
                    .bind(acc)
                    .bind(old.0.clone()),
            ),
        }
    }

    fn put_rejection(&mut self, r: &Rejection) -> Result<()> {
        self.check_write()?;
        self.exec(
            query::<Postgres>(
                "INSERT INTO rejections (account_id, event_id, bucket, seq, kind, reason) VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (account_id, event_id) DO UPDATE SET
                   bucket = EXCLUDED.bucket, seq = EXCLUDED.seq, kind = EXCLUDED.kind, reason = EXCLUDED.reason",
            )
            .bind(self.account.clone())
            .bind(r.event.to_bytes().to_vec())
            .bind(rejection_bucket(&r.event) as i16)
            .bind(r.seq as i64)
            .bind(r.kind as i32)
            .bind(r.reason.clone()),
        )
    }

    fn put_card_state(&mut self, card: &RecordId, s: Option<&CardState>) -> Result<()> {
        self.check_write()?;
        let acc = self.account.clone();
        match s {
            Some(s) => {
                let b = self.cb(card);
                self.exec(
                    query::<Postgres>(
                        "INSERT INTO card_state (account_id, card, bucket, schedule, memory, answered) VALUES ($1, $2, $3, $4, $5, $6)
                         ON CONFLICT (account_id, card) DO UPDATE SET
                           bucket = EXCLUDED.bucket, schedule = EXCLUDED.schedule, memory = EXCLUDED.memory, answered = EXCLUDED.answered",
                    )
                    .bind(acc)
                    .bind(card.0.clone())
                    .bind(b)
                    .bind(s.schedule.clone())
                    .bind(s.memory.clone())
                    .bind(s.answered),
                )
            }
            None => self.exec(
                query::<Postgres>("DELETE FROM card_state WHERE account_id = $1 AND card = $2")
                    .bind(acc)
                    .bind(card.0.clone()),
            ),
        }
    }

    fn bucket_digest(&mut self, b: u8) -> Result<Digest> {
        Ok(self.load_digests()?.get(&b).copied().unwrap_or_default())
    }

    fn put_bucket_digest(&mut self, b: u8, d: &Digest) -> Result<()> {
        self.check_write()?;
        let acc = self.account.clone();
        if *d == Digest::ZERO {
            self.exec(
                query::<Postgres>(
                    "DELETE FROM digest_buckets WHERE account_id = $1 AND bucket = $2",
                )
                .bind(acc)
                .bind(b as i16),
            )?;
            self.load_digests()?.remove(&b);
        } else {
            self.exec(
                query::<Postgres>(
                    "INSERT INTO digest_buckets (account_id, bucket, digest) VALUES ($1, $2, $3)
                     ON CONFLICT (account_id, bucket) DO UPDATE SET digest = EXCLUDED.digest",
                )
                .bind(acc)
                .bind(b as i16)
                .bind(d.0.to_vec()),
            )?;
            self.load_digests()?.insert(b, *d);
        }
        Ok(())
    }

    fn bucket_contents(&mut self, b: u8) -> Result<BucketContents> {
        let acc = self.account.clone();
        let bb = b as i16;
        // Records with fields and tags, in key order (rtype, then id bytes).
        let heads = self.fetch_all(
            query::<Postgres>(
                "SELECT rtype, id, status, ver, ver_ev, last_ev FROM records WHERE account_id = $1 AND bucket = $2 ORDER BY rtype, id",
            )
            .bind(acc.clone())
            .bind(bb),
        )?;
        let mut records: Vec<(RecordKey, Record)> = Vec::with_capacity(heads.len());
        let mut index: HashMap<(i32, Vec<u8>), usize> = HashMap::new();
        for r in &heads {
            let rtype: i32 = r.try_get(0).map_err(db)?;
            let id: Vec<u8> = r.try_get(1).map_err(db)?;
            index.insert((rtype, id.clone()), records.len());
            records.push((
                RecordKey {
                    rtype: rtype as RecordType,
                    id: RecordId(id),
                },
                record_head_from(r, 2)?,
            ));
        }
        for r in self.fetch_all(
            query::<Postgres>(
                "SELECT rtype, id, field, value, ver, ver_ev, last_ev FROM fields WHERE account_id = $1 AND bucket = $2",
            )
            .bind(acc.clone())
            .bind(bb),
        )? {
            let k = (r.try_get::<i32, _>(0).map_err(db)?, r.try_get::<Vec<u8>, _>(1).map_err(db)?);
            let (f, x) = field_from(&r, 2)?;
            let i = *index.get(&k).ok_or_else(|| Error::Storage("field without record".into()))?;
            records[i].1.fields.insert(f, x);
        }
        for r in self.fetch_all(
            query::<Postgres>(
                "SELECT rtype, id, tag FROM tags WHERE account_id = $1 AND bucket = $2",
            )
            .bind(acc.clone())
            .bind(bb),
        )? {
            let k = (
                r.try_get::<i32, _>(0).map_err(db)?,
                r.try_get::<Vec<u8>, _>(1).map_err(db)?,
            );
            let i = *index
                .get(&k)
                .ok_or_else(|| Error::Storage("tag without record".into()))?;
            records[i].1.tags.insert(r.try_get(2).map_err(db)?);
        }
        let card_events = self
            .fetch_all(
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
            .fetch_all(
                query::<Postgres>("SELECT old, new, seq FROM remaps WHERE account_id = $1 AND bucket = $2 ORDER BY old")
                    .bind(acc.clone())
                    .bind(bb),
            )?
            .iter()
            .map(|r| {
                Ok(Remap {
                    old: RecordId(r.try_get(0).map_err(db)?),
                    new: RecordId(r.try_get(1).map_err(db)?),
                    seq: r.try_get::<i64, _>(2).map_err(db)? as u64,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let rejections = self
            .fetch_all(
                query::<Postgres>(
                    "SELECT event_id, seq, kind, reason FROM rejections WHERE account_id = $1 AND bucket = $2 ORDER BY event_id",
                )
                .bind(acc)
                .bind(bb),
            )?
            .iter()
            .map(|r| {
                Ok(Rejection {
                    event: event_id_from(r.try_get(0).map_err(db)?)?,
                    seq: r.try_get::<i64, _>(1).map_err(db)? as u64,
                    kind: r.try_get::<i32, _>(2).map_err(db)? as u16,
                    reason: r.try_get(3).map_err(db)?,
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
        let rows = self.fetch_all(
            query::<Postgres>(
                "SELECT card, schedule, memory, answered FROM card_state WHERE account_id = $1 AND bucket = $2 ORDER BY card",
            )
            .bind(self.account.clone())
            .bind(b as i16),
        )?;
        rows.iter()
            .map(|r| {
                Ok((
                    RecordId(r.try_get(0).map_err(db)?),
                    CardState {
                        schedule: r.try_get(1).map_err(db)?,
                        memory: r.try_get(2).map_err(db)?,
                        answered: r.try_get(3).map_err(db)?,
                    },
                ))
            })
            .collect()
    }

    fn clear_bucket(&mut self, b: u8) -> Result<()> {
        self.check_write()?;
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
            self.exec(
                query::<Postgres>(AssertSqlSafe(format!(
                    "DELETE FROM {t} WHERE account_id = $1 AND bucket = $2"
                )))
                .bind(self.account.clone())
                .bind(b as i16),
            )?;
        }
        self.load_digests()?.remove(&b);
        Ok(())
    }
}

impl ServerTx for PgTx {
    fn account(&mut self) -> Result<AccountRow> {
        if let Some(r) = &self.row {
            return Ok(r.clone());
        }
        let r = self.fetch_optional(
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
        self.exec(
            query::<Postgres>(
                "UPDATE accounts SET epoch = $2, head_seq = $3, log_horizon = $4, event_count = $5, jumps = $6 WHERE account_id = $1",
            )
            .bind(self.account.clone())
            .bind(row.epoch.map(|e| e.0.to_vec()))
            .bind(row.head_seq as i64)
            .bind(row.log_horizon as i64)
            .bind(row.event_count as i64)
            .bind(jumps_to_bytes(&row.jumps)),
        )?;
        self.row = Some(row.clone());
        Ok(())
    }

    fn device(&mut self, id: &DeviceId) -> Result<Option<DeviceRow>> {
        let r = self.fetch_optional(
            query::<Postgres>("SELECT high_seq, last_seen, push_token FROM devices WHERE account_id = $1 AND device_id = $2")
                .bind(self.account.clone())
                .bind(id.0.to_vec()),
        )?;
        r.map(|r| {
            Ok(DeviceRow {
                device_id: *id,
                high_seq: r.try_get::<i64, _>(0).map_err(db)? as u64,
                last_seen: r.try_get::<Option<i64>, _>(1).map_err(db)?.unwrap_or(0),
                push_token: r.try_get(2).map_err(db)?,
            })
        })
        .transpose()
    }

    fn put_device(&mut self, row: &DeviceRow) -> Result<()> {
        self.check_write()?;
        // Push columns belong to the registration endpoint.
        self.exec(
            query::<Postgres>(
                "INSERT INTO devices (account_id, device_id, high_seq, last_seen) VALUES ($1, $2, $3, $4)
                 ON CONFLICT (account_id, device_id) DO UPDATE SET high_seq = EXCLUDED.high_seq, last_seen = EXCLUDED.last_seen",
            )
            .bind(self.account.clone())
            .bind(row.device_id.0.to_vec())
            .bind(row.high_seq as i64)
            .bind(row.last_seen),
        )
    }

    fn event_by_id(&mut self, id: &EventId) -> Result<Option<StoredEvent>> {
        let r = self.fetch_optional(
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
        let r = self.fetch_optional(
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
        let mut out: Vec<StoredEvent> = Vec::new();
        let mut size = 0;
        let mut from = after;
        loop {
            let rows = self.fetch_all(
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
        let rows = self.fetch_all(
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
        rows.iter().map(stored_event_from).collect()
    }

    fn group_ended(&mut self, group: &GroupId) -> Result<bool> {
        let row = self.fetch_optional(
            query::<Postgres>("SELECT 1 AS one FROM events WHERE account_id = $1 AND group_id = $2 AND group_end LIMIT 1")
                .bind(self.account.clone())
                .bind(group.to_vec()),
        )?;
        Ok(row.is_some())
    }

    fn open_group_members(&mut self) -> Result<Vec<StoredEvent>> {
        let rows = self.fetch_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events e
                 WHERE account_id = $1 AND group_id IS NOT NULL AND pending
                   AND NOT EXISTS (SELECT 1 FROM events x WHERE x.account_id = $1
                                   AND x.group_id = e.group_id AND x.group_end)
                 ORDER BY seq"
            )))
            .bind(self.account.clone()),
        )?;
        rows.iter().map(stored_event_from).collect()
    }

    fn insert_event(&mut self, ev: &StoredEvent) -> Result<()> {
        self.check_write()?;
        self.exec(
            query::<Postgres>(
                "INSERT INTO events (account_id, seq, device_id, device_seq, kind, kind_version, body, body_hash, outcome,
                                     pending, group_id, group_end, device_time, server_time)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
            )
            .bind(self.account.clone())
            .bind(ev.seq as i64)
            .bind(ev.id.device.0.to_vec())
            .bind(ev.id.seq as i64)
            .bind(ev.kind as i32)
            .bind(ev.kind_version as i16)
            .bind(ev.bytes.as_ref().map(|b| b.to_vec()))
            .bind(ev.body_hash.to_vec())
            .bind(ev.outcome.to_bytes())
            .bind(ev.outcome.is_pending())
            .bind(ev.group_id.map(|g| g.to_vec()))
            .bind(ev.group_end)
            .bind(ev.device_time)
            .bind(ev.server_time),
        )
    }

    fn drop_body(&mut self, seq: Seq) -> Result<()> {
        self.check_write()?;
        self.exec(
            query::<Postgres>("UPDATE events SET body = NULL WHERE account_id = $1 AND seq = $2")
                .bind(self.account.clone())
                .bind(seq as i64),
        )
    }

    fn adjust_media_ref(&mut self, sha: &Hash, delta: i64, now: i64) -> Result<()> {
        self.check_write()?;
        self.media.push((*sha, delta, now));
        Ok(())
    }

    fn savepoint(&mut self) -> Result<()> {
        let name = format!("sp{}", self.saved.len());
        self.exec(query::<Postgres>(AssertSqlSafe(format!(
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
        self.exec(query::<Postgres>(AssertSqlSafe(format!(
            "ROLLBACK TO SAVEPOINT {}",
            s.name
        ))))?;
        self.exec(query::<Postgres>(AssertSqlSafe(format!(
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
        self.exec(query::<Postgres>(AssertSqlSafe(format!(
            "RELEASE SAVEPOINT {}",
            s.name
        ))))
    }

    fn commit(mut self) -> Result<()> {
        let mut media = std::mem::take(&mut self.media);
        // Stable: the changes of one blob keep their order.
        media.sort_by_key(|m| m.0);
        for (sha, delta, now) in media {
            let count: i64 = run(
                &self.rt,
                query_scalar::<Postgres, i64>(ADJUST_REF_SQL)
                    .bind(sha.to_vec())
                    .bind(delta)
                    .bind(now)
                    .fetch_one(&mut **self.tx.as_mut().expect("open transaction")),
            )?;
            if count < 0 {
                return Err(Error::Storage(format!(
                    "negative ref count for {}",
                    inza_sync::types::hex(&sha)
                )));
            }
            // The same change for this account: download access (§10).
            run(
                &self.rt,
                query::<Postgres>(
                    "INSERT INTO account_media (account_id, sha256, ref_count) VALUES ($1, $2, $3)
                     ON CONFLICT (account_id, sha256) DO UPDATE SET ref_count = account_media.ref_count + EXCLUDED.ref_count",
                )
                .bind(self.account.clone())
                .bind(sha.to_vec())
                .bind(delta)
                .execute(&mut **self.tx.as_mut().expect("open transaction")),
            )?;
        }
        let rt = self.rt.clone();
        let tx = self.tx.take().expect("open transaction");
        run(&rt, tx.commit())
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
    rt: Handle,
}

fn blob_from(r: &PgRow) -> Result<BlobRow> {
    let sha: Vec<u8> = r.try_get(0).map_err(db)?;
    Ok(BlobRow {
        sha256: sha.try_into().map_err(|_| Error::Decode("sha256".into()))?,
        size: r
            .try_get::<Option<i64>, _>(1)
            .map_err(db)?
            .map(|s| s as u64),
        ref_count: r.try_get(2).map_err(db)?,
        zero_since: r.try_get(3).map_err(db)?,
    })
}

fn upload_from(r: &PgRow) -> Result<UploadRow> {
    let sha: Vec<u8> = r.try_get(2).map_err(db)?;
    Ok(UploadRow {
        account: AccountId(r.try_get(0).map_err(db)?),
        staging_key: r.try_get(1).map_err(db)?,
        sha256: sha.try_into().map_err(|_| Error::Decode("sha256".into()))?,
        size: r.try_get::<i64, _>(3).map_err(db)? as u64,
        created_at: r.try_get(4).map_err(db)?,
        multipart_id: r.try_get(5).map_err(db)?,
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
        if row.try_get::<Option<i64>, _>(0).map_err(db)?.is_some() {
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
