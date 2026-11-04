//! Core operations on the server replica (system design, "Core
//! operations": "Sync, API, and MCP all go through it, so the server
//! enforces the same rules as the devices").
//!
//! The API and MCP entry points run inza-core operations on a **working
//! store**: an in-memory core [`Store`] that holds the account's confirmed
//! server state, built from the Postgres replica in one `REPEATABLE READ`
//! transaction ([`AppState::read`]) the same way a §11 snapshot is built.
//! It is cached per account and head `seq`, so reads after reads cost one
//! head check.
//!
//! A write runs the core operation on a fresh copy of the working store.
//! The core commits the operation's events to the copy's outbox, exactly as
//! on a device; the server takes those event bodies and writes them as the
//! server device with [`AppState::write`] (same §6.1 checks and outcomes as
//! device events, then the account's devices wake). The copy is dropped.
//!
//! On top, for the entry points (ABOUT.md, Server and agent access):
//!
//! - the **undo log** (`undo_log`): every write records an entry with the
//!   core's undo record of the operation, or none when the core cannot
//!   undo it (an import, a review history deletion); [`CoreOps::undo`]
//!   replays the newest entry and stops at one without a record;
//! - **idempotency keys** (`idempotency`): the result of a write is stored
//!   per account and key, and a repeated call returns it unchanged;
//! - **confirmation tokens** (`confirm_tokens`) for actions that destroy
//!   review history: a dry run returns a token that the real call passes.
//!
//! A write's undo entry, the undone mark of the entry that it undoes, and
//! its idempotency result go into the transaction of its events
//! ([`AppState::write`]): they commit together or not at all, so a crash
//! never leaves events without their entry or result (a retry would write
//! them again), nor an entry marked undone without the events that undo it.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::http::StatusCode;
use inza_core::{Error as CoreError, Store};
use inza_sync::device::SystemEnv;
use inza_sync::event::{Body, Event, conflict_id};
use inza_sync::outcome::OutcomeStatus;
use inza_sync::protocol::SnapshotInfo;
use inza_sync::server::ServerStore;
use inza_sync::server::{ServerError, ServerTx};
use inza_sync::types::{AccountId, Seq, blake3_hash, hex};
use serde_json::{Value, json};
use sqlx_core::query::query;
use sqlx_core::row::Row;
use sqlx_postgres::{PgRow, Postgres};

use crate::app::{AppState, parse_hash};
use crate::db::PgQuery;
use crate::now_ms;

/// Working stores kept in memory (accounts). Older ones are dropped.
const CACHE_ACCOUNTS: usize = 32;
/// How long a confirmation token stays valid.
pub const CONFIRM_TTL_MS: i64 = 10 * 60 * 1000;

/// A claim on an idempotency key that was not renewed for this long
/// belongs to an instance that died during the write; another call takes
/// it over. The default of [`Timeouts::idempotency_claim`](crate::config::Timeouts).
///
/// Claim times (`idempotency.created_at`) come from the database clock,
/// `(extract(epoch FROM now()) * 1000)::bigint` in a statement of its own,
/// so instances whose clocks differ agree on when a claim is stale.
pub const CLAIM_STALE_MS: i64 = 5 * 60 * 1000;

/// How long the result of a write stays stored for its idempotency key.
/// A client retries a failed call within minutes or, offline, within days;
/// a week covers that, and the table does not grow for ever.
pub const IDEMPOTENCY_KEEP_MS: i64 = 7 * 24 * 3600 * 1000;

/// The longest idempotency key. A key is part of the table's primary key,
/// and Postgres cannot index an entry of more than about 2.7 KB.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 255;

/// Rows that one statement of [`delete_old_idempotency`] deletes, so that
/// a large table is never locked for long.
const IDEMPOTENCY_DELETE_BATCH: i64 = 1000;

/// Deletes the idempotency rows made more than `keep_ms` ago by the
/// database clock, in batches. Returns how many.
///
/// A claim in progress is never older than [`CLAIM_STALE_MS`] (its call
/// renews it; after that, another call takes it over and moves
/// `created_at` to its own time), so with `keep_ms` longer than that, an
/// old claim is a dead one. Rows that another statement holds are
/// skipped, and each row is checked again when it is deleted, so a claim
/// taken over meanwhile stays.
pub async fn delete_old_idempotency(
    pool: &sqlx_postgres::PgPool,
    keep_ms: i64,
) -> Result<u64, sqlx_core::Error> {
    let mut n = 0;
    loop {
        let deleted = query::<Postgres>(
            "DELETE FROM idempotency WHERE (account_id, key) IN (
               SELECT account_id, key FROM idempotency
               WHERE created_at < (extract(epoch FROM now()) * 1000)::bigint - $1
               LIMIT $2 FOR UPDATE SKIP LOCKED)
             AND created_at < (extract(epoch FROM now()) * 1000)::bigint - $1",
        )
        .bind(keep_ms)
        .bind(IDEMPOTENCY_DELETE_BATCH)
        .execute(pool)
        .await?
        .rows_affected();
        n += deleted;
        if deleted < IDEMPOTENCY_DELETE_BATCH as u64 {
            return Ok(n);
        }
    }
}

/// What [`CoreOps::once`] found for a key.
enum Claim {
    /// This call holds the key now, as this owner.
    Mine(String),
    /// Another call is running with it: `(tool)`.
    Running(String),
    /// A stored result: `(tool, result)`.
    Done(String, Value),
}

/// The claim that a keyed call holds on its key ([`CoreOps::once`]).
struct Held {
    key: String,
    owner: String,
    /// The call's write stored the result with its events.
    stored: AtomicBool,
}

impl Held {
    /// `sql` on this claim's row: `$1` account, `$2` key, `$3` owner.
    fn bind(&self, account: &AccountId, sql: &'static str) -> PgQuery<'static> {
        query::<Postgres>(sql)
            .bind(account.0.clone())
            .bind(self.key.clone())
            .bind(self.owner.clone())
    }

    /// Stores `result` while this call holds the claim (1 row, else 0).
    fn store_result(&self, account: &AccountId, result: &Value) -> PgQuery<'static> {
        self.bind(
            account,
            "UPDATE idempotency SET result = $4
             WHERE account_id = $1 AND key = $2 AND owner = $3 AND result = ''",
        )
        .bind(result.to_string())
    }
}

tokio::task_local! {
    /// The claim of the keyed call that runs in this task, for
    /// [`CoreOps::commit_rows`].
    static CLAIM: Arc<Held>;
}

/// Why [`CoreOps::commit_rows`] rolled its write back.
enum Abort {
    /// Another call undid the entry first.
    UndoTaken,
    /// The idempotency claim is no longer this call's.
    ClaimLost,
}

/// Marks the undo entry `id` undone.
fn mark_undone(id: i64) -> crate::db::PgQuery<'static> {
    query::<Postgres>("UPDATE undo_log SET undone_at = $2 WHERE id = $1 AND undone_at IS NULL")
        .bind(id)
        .bind(now_ms())
}

fn used_for_other(key: &str, used_for: &str) -> OpError {
    invalid(format!(
        "idempotency key `{key}` was already used for `{used_for}`; use a new key"
    ))
}

/// Who made a change (recorded in the undo log).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Api,
    Mcp,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Api => "api",
            Source::Mcp => "mcp",
        }
    }
}

/// Errors of entry point operations.
#[derive(Debug)]
pub enum OpError {
    /// A core error: not found, invalid, a deck format report, ...
    Core(CoreError),
    /// Bad arguments.
    Invalid(String),
    /// Arguments over a size limit of the server: HTTP 413.
    TooLarge(String),
    /// The server rejected the events (§9.5), with the reasons.
    Rejected(Vec<String>),
    /// Another call took over this call's idempotency claim while it ran;
    /// nothing was written. A retry with the key gets that call's result.
    ClaimLost,
    Server(ServerError),
}

impl From<CoreError> for OpError {
    fn from(e: CoreError) -> Self {
        OpError::Core(e)
    }
}

impl From<ServerError> for OpError {
    fn from(e: ServerError) -> Self {
        OpError::Server(e)
    }
}

impl From<inza_sync::Error> for OpError {
    fn from(e: inza_sync::Error) -> Self {
        OpError::Core(CoreError::Sync(e))
    }
}

fn storage(e: sqlx_core::Error) -> OpError {
    OpError::Server(ServerError::Internal(crate::db::pg(e)))
}

fn internal(e: inza_sync::Error) -> OpError {
    OpError::Server(ServerError::Internal(e))
}

pub fn invalid(s: impl Into<String>) -> OpError {
    OpError::Invalid(s.into())
}

impl OpError {
    /// `{kind, message, problems?, text?}`. For deck format problems,
    /// `problems` is the validator report of `inza deck check --json` and
    /// `text` its human form (the same errors as the CLI).
    pub fn to_json(&self) -> Value {
        match self {
            OpError::Core(e) => {
                let mut v = inza_core::api::error_json(e);
                if let CoreError::Deck(r) = e {
                    v["text"] = Value::String(r.to_string());
                }
                v
            }
            OpError::Invalid(m) => json!({"kind": "invalid", "message": m}),
            OpError::TooLarge(m) => json!({"kind": "too_large", "message": m}),
            OpError::Rejected(r) => {
                json!({"kind": "rejected", "message": format!("the server rejected the change: {}", r.join("; ")), "reasons": r})
            }
            OpError::ClaimLost => {
                json!({"kind": "retry", "message": "another call with this idempotency key took over; nothing was written: call again with the same key for its result"})
            }
            OpError::Server(ServerError::TooManyRequests { retry_after_ms }) => {
                json!({"kind": "rate_limited", "message": "too many requests", "retry_after_ms": retry_after_ms})
            }
            OpError::Server(e) => {
                tracing::error!("entry point server error: {e:?}");
                json!({"kind": "internal", "message": "internal error"})
            }
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            OpError::Core(CoreError::NotFound(_)) => StatusCode::NOT_FOUND,
            OpError::Core(
                CoreError::Invalid(_) | CoreError::Deck(_) | CoreError::NothingToUndo,
            )
            | OpError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
            OpError::Rejected(_) | OpError::ClaimLost => StatusCode::CONFLICT,
            OpError::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            OpError::Server(ServerError::TooManyRequests { .. }) => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

pub type OpResult<T> = Result<T, OpError>;

/// A working store database image at a head `seq`.
#[derive(Clone)]
struct CachedDb {
    head: Seq,
    built: Instant,
    db: Arc<Vec<u8>>,
}

/// State shared by the entry points: working store cache and per-account
/// write locks (one instance orders the writes of an account; across
/// instances, the §6.1 checks keep concurrent writes safe).
#[derive(Default)]
struct Shared {
    cache: Mutex<HashMap<AccountId, CachedDb>>,
    locks: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
}

/// What an operation did on the working store.
pub struct Ran<T> {
    pub value: T,
    pub bodies: Vec<Body>,
    /// `(label, ops)`: the core's undo record of the operation.
    pub undo: Option<(String, Vec<u8>)>,
}

/// The result of a write.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct WriteInfo {
    /// Events written as the server device.
    pub events: usize,
    /// Conflicts that the write created (§6.2), as conflict record IDs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    /// Reasons of events that the server rejected (§9.5).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<String>,
    /// The undo log entry (`undo` reverts the newest one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_id: Option<i64>,
}

/// The core operations of one server. Cheap to clone.
#[derive(Clone)]
pub struct CoreOps {
    st: AppState,
    shared: Arc<Shared>,
}

/// Runs blocking work (SQLite, FSRS) off the async threads.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> OpResult<T> + Send + 'static,
) -> OpResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(OpError::Server(crate::app::task_failed(e))))
}

impl CoreOps {
    pub fn new(st: AppState) -> CoreOps {
        CoreOps {
            st,
            shared: Arc::new(Shared::default()),
        }
    }

    pub fn state(&self) -> &AppState {
        &self.st
    }

    /// One statement on the pool, with the store's statement timeout.
    /// Returns the rows affected.
    async fn exec(&self, q: PgQuery<'_>) -> OpResult<u64> {
        let store = self.st.store();
        let r = store.bounded(q.execute(&store.pool)).await;
        Ok(r.map_err(internal)?.rows_affected())
    }

    /// [`CoreOps::exec`] for a statement that returns at most one row.
    async fn fetch(&self, q: PgQuery<'_>) -> OpResult<Option<PgRow>> {
        let store = self.st.store();
        store
            .bounded(q.fetch_optional(&store.pool))
            .await
            .map_err(internal)
    }

    /// The write lock of an account (held across the idempotency check,
    /// the operation, and storing its result).
    async fn lock(&self, account: &AccountId) -> tokio::sync::OwnedMutexGuard<()> {
        let m = {
            let mut l = self.shared.locks.lock().unwrap();
            if l.len() > 10_000 {
                l.retain(|_, m| Arc::strong_count(m) > 1);
            }
            l.entry(account.clone()).or_default().clone()
        };
        m.lock_owned().await
    }

    /// The working store database of an account at its current head (a
    /// SQLite file image), from the cache or built from Postgres the way a
    /// snapshot is built ([`inza_sync::server::snapshot_data`]).
    async fn working_db(&self, account: &AccountId) -> OpResult<Arc<Vec<u8>>> {
        let known = self.shared.cache.lock().unwrap().get(account).cloned();
        let known_head = known.as_ref().map(|c| c.head);
        let hooks = self.st.hooks().clone();
        let a = account.clone();
        let data = self
            .st
            .blocking(move |mut s| {
                let epoch = s.store.current_epoch()?;
                let mut tx = s.store.begin(&a, false)?;
                if Some(tx.account()?.head_seq) == known_head {
                    return Ok(None);
                }
                Ok(Some(
                    inza_sync::server::snapshot_data(&mut tx, &hooks, epoch)?.0,
                ))
            })
            .await?;
        let Some(data) = data else {
            return Ok(known.map(|c| c.db).unwrap_or_default());
        };
        let head = data.seq;
        let card_type = self.st.hooks().schema.card_type;
        let bytes = blocking(move || {
            let file = inza_sync::snapshot::build(&data, card_type)?;
            let info = SnapshotInfo {
                epoch: data.epoch,
                seq: data.seq,
                cursor_hash: data.cursor_hash,
                size: file.len() as u64,
                hash: blake3_hash(&file),
                digest: data.digest,
            };
            let mut s = Store::open_in_memory(Box::new(SystemEnv::default()))?;
            s.device_mut().install_snapshot(&info, &file)?;
            Ok(s.device_mut().export_db()?)
        })
        .await?;
        let bytes = Arc::new(bytes);
        let mut c = self.shared.cache.lock().unwrap();
        if c.len() >= CACHE_ACCOUNTS
            && !c.contains_key(account)
            && let Some(oldest) = c
                .iter()
                .min_by_key(|(_, e)| e.built)
                .map(|(k, _)| k.clone())
        {
            c.remove(&oldest);
        }
        c.insert(
            account.clone(),
            CachedDb {
                head,
                built: Instant::now(),
                db: bytes.clone(),
            },
        );
        Ok(bytes)
    }

    /// Runs `f` on a copy of the account's working store. Events that `f`
    /// commits are returned as bodies; nothing is written to the server.
    pub async fn run<T: Send + 'static>(
        &self,
        account: &AccountId,
        f: impl FnOnce(&mut Store) -> OpResult<T> + Send + 'static,
    ) -> OpResult<Ran<T>> {
        let db = self.working_db(account).await?;
        blocking(move || {
            let conn = inza_sync::device::import_db(&db)?;
            let mut s = Store::open(conn, Box::new(SystemEnv::default()))?;
            let value = f(&mut s)?;
            let bodies = s
                .device()
                .outbox()?
                .iter()
                .map(|r| Event::decode(&r.bytes).map(|e| e.body))
                .collect::<inza_sync::Result<Vec<_>>>()?;
            let undo = undo_record(&s)?;
            Ok(Ran {
                value,
                bodies,
                undo,
            })
        })
        .await
    }

    /// A read: runs `f` on the working store and checks that it wrote
    /// nothing.
    pub async fn read<T: Send + 'static>(
        &self,
        account: &AccountId,
        f: impl FnOnce(&mut Store) -> OpResult<T> + Send + 'static,
    ) -> OpResult<T> {
        let r = self.run(account, f).await?;
        if !r.bodies.is_empty() {
            return Err(invalid("this operation writes; call it as a write"));
        }
        Ok(r.value)
    }

    /// Writes the bodies of a run as the server device, with its undo
    /// entry and the call's idempotency result in the same transaction
    /// ([`CoreOps::commit_rows`]). Returns `{"result": value, "changes":
    /// info}`; `changes` is null when the run wrote nothing.
    pub async fn commit<T: serde::Serialize>(
        &self,
        account: &AccountId,
        source: Source,
        tool: &str,
        ran: Ran<T>,
    ) -> OpResult<Value> {
        let value = serde_json::to_value(&ran.value)
            .map_err(|e| OpError::Core(CoreError::Decode(e.to_string())))?;
        let wrap = move |info| json!({"result": value, "changes": info});
        let done = self
            .commit_rows(account, source, tool, ran.bodies, ran.undo, None, wrap)
            .await?;
        Ok(done.expect("only an undo can find its entry taken"))
    }

    /// Runs an operation and writes what it committed
    /// ([`CoreOps::commit`]).
    pub async fn write<T: serde::Serialize + Send + 'static>(
        &self,
        account: &AccountId,
        source: Source,
        tool: &str,
        f: impl FnOnce(&mut Store) -> OpResult<T> + Send + 'static,
    ) -> OpResult<Value> {
        let ran = self.run(account, f).await?;
        self.commit(account, source, tool, ran).await
    }

    /// Writes `bodies` as the server device and, in the same transaction
    /// ([`AppState::write`]): the undo entry (with the record `undo`, if
    /// any; an undo itself gets none), the undone mark of the
    /// entry `undoes`, and the result of the call for its idempotency key
    /// ([`CLAIM`]). `wrap` makes the result from what the write changed
    /// (`None`: no bodies, nothing written).
    ///
    /// `Ok(None)`: another call undid the entry `undoes` first, and
    /// nothing was written. When every event is rejected (§9.5), the
    /// events are stored, and nothing else.
    #[allow(clippy::too_many_arguments)]
    async fn commit_rows(
        &self,
        account: &AccountId,
        source: Source,
        tool: &str,
        bodies: Vec<Body>,
        undo: Option<(String, Vec<u8>)>,
        undoes: Option<i64>,
        wrap: impl FnOnce(Option<WriteInfo>) -> Value + Send + 'static,
    ) -> OpResult<Option<Value>> {
        let claim = CLAIM.try_with(Arc::clone).ok();
        if bodies.is_empty() {
            // No events to commit with: the undone mark is enough.
            if let Some(id) = undoes
                && self.exec(mark_undone(id)).await? == 0
            {
                return Ok(None);
            }
            return Ok(Some(wrap(None)));
        }
        let n = bodies.len();
        let (acc, tool, held) = (account.clone(), tool.to_string(), claim.clone());
        let done = self
            .st
            .write(account.clone(), bodies, n > 1, move |tx, out| {
                let mut info = WriteInfo {
                    events: n,
                    ..WriteInfo::default()
                };
                let mut applied = 0;
                for (id, o) in out {
                    let members = std::iter::once((*id, o))
                        .chain(o.group.iter().map(|g| (g.id(id.device), &g.outcome)));
                    for (eid, m) in members {
                        match &m.status {
                            OutcomeStatus::Rejected(r) => info.rejected.push(r.clone()),
                            OutcomeStatus::Applied => applied += 1,
                            OutcomeStatus::Pending => {}
                        }
                        for c in &m.conflicts {
                            info.conflicts.push(hex(&conflict_id(&eid, c.index).0));
                        }
                    }
                }
                if let Some(id) = undoes {
                    let open = tx.fetch_optional(
                        query::<Postgres>(
                            "SELECT 1 FROM undo_log WHERE id = $1 AND undone_at IS NULL FOR UPDATE",
                        )
                        .bind(id),
                    )?;
                    if open.is_none() {
                        return Ok(Err(Abort::UndoTaken));
                    }
                }
                if applied == 0 && !info.rejected.is_empty() {
                    return Ok(Ok(Err(OpError::Rejected(info.rejected))));
                }
                if let Some(id) = undoes {
                    tx.execute(mark_undone(id))?;
                }
                // Every change gets an entry; one that the core cannot
                // undo has no ops, and `undo` stops at it.
                if undoes.is_none() {
                    let (label, ops) = match undo {
                        Some((label, ops)) => (label, Some(ops)),
                        None => (tool.clone(), None),
                    };
                    let row = tx.fetch_optional(
                        query::<Postgres>(
                            "INSERT INTO undo_log (account_id, label, ops, source, tool, created_at) VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
                        )
                        .bind(acc.0.clone())
                        .bind(label)
                        .bind(ops)
                        .bind(source.as_str())
                        .bind(tool)
                        .bind(now_ms()),
                    )?;
                    let id = row.map(|r| r.try_get::<i64, _>(0)).transpose();
                    info.undo_id = id.map_err(crate::db::pg)?;
                }
                let result = wrap(Some(info));
                if let Some(c) = &held
                    && tx.execute(c.store_result(&acc, &result))? == 0
                {
                    return Ok(Err(Abort::ClaimLost));
                }
                Ok(Ok(Ok(result)))
            })
            .await?;
        match done {
            Ok((_, result)) => {
                let result = result?;
                if let Some(c) = claim {
                    c.stored.store(true, Ordering::SeqCst);
                }
                Ok(Some(result))
            }
            Err(Abort::UndoTaken) => Ok(None),
            Err(Abort::ClaimLost) => Err(OpError::ClaimLost),
        }
    }

    /// Undoes the newest change through the API or MCP that is not undone
    /// yet. Returns its label and tool. A change without an undo record
    /// (an import, a review history deletion) fails the call: undo goes
    /// newest first and does not skip it.
    ///
    /// The entry is marked undone in the transaction of the events that
    /// undo it ([`CoreOps::commit_rows`]), which checks that it is not
    /// undone yet. So two server instances never undo the same change: the
    /// second one finds the entry taken, writes nothing, and undoes the
    /// next entry.
    pub async fn undo(&self, account: &AccountId, source: Source) -> OpResult<Value> {
        loop {
            let row = self
                .fetch(
                    query::<Postgres>(
                        "SELECT id, label, ops, tool FROM undo_log
                         WHERE account_id = $1 AND undone_at IS NULL ORDER BY id DESC LIMIT 1",
                    )
                    .bind(account.0.clone()),
                )
                .await?;
            let Some(row) = row else {
                return Err(OpError::Core(CoreError::NothingToUndo));
            };
            let id: i64 = row.try_get(0).map_err(storage)?;
            let label: String = row.try_get(1).map_err(storage)?;
            let ops: Option<Vec<u8>> = row.try_get(2).map_err(storage)?;
            let tool: String = row.try_get(3).map_err(storage)?;
            let Some(ops) = ops else {
                return Err(invalid(format!(
                    "the newest change through MCP or the API, `{tool}`, cannot be undone; undo takes back changes newest first, so it stops here"
                )));
            };
            let l2 = label.clone();
            let ran = self
                .run(account, move |s| {
                    s.device()
                        .connection()
                        .execute(
                            "INSERT INTO core_undo(label, ops, time) VALUES (?1, ?2, ?3)",
                            rusqlite::params![l2, ops, now_ms()],
                        )
                        .map_err(CoreError::from)?;
                    Ok(s.undo()?)
                })
                .await?;
            let wrap =
                move |info| json!({"undone": label, "tool": tool, "undo_id": id, "changes": info});
            let done = self
                .commit_rows(account, source, "undo", ran.bodies, None, Some(id), wrap)
                .await?;
            if let Some(v) = done {
                return Ok(v);
            }
        }
    }

    // ---- idempotency ----

    /// Runs a write under the account's write lock, once per idempotency
    /// key. A repeated key returns the stored result with `"replayed":
    /// true` and runs nothing; a key used for another tool is an error. The
    /// result is stored only when the write changed something (its
    /// `changes` is not null), so a failed or empty call can be retried
    /// with the same key. Without a key, the write just runs.
    ///
    /// The write lock orders the writes of one instance. Across instances,
    /// the key is claimed first: a row with an empty result and this
    /// call's owner ID. A call that finds a claim waits for its result.
    /// While the write runs, its claim is renewed every quarter of
    /// [`Timeouts::idempotency_claim`](crate::config::Timeouts); a claim
    /// that was not renewed for that long belongs to an instance that
    /// died, and another call takes it over.
    ///
    /// The result is stored in the transaction of the write's events
    /// ([`CoreOps::commit_rows`]), only while this call still owns the
    /// claim; else the write rolls back. So the events of a key are written
    /// once, whatever crashes. A call that wrote no events stores its
    /// result (or gives the claim back) after it ends.
    ///
    /// The call runs in its own task: a client that goes away does not
    /// stop a write in the middle, so its result is still stored for the
    /// client's retry.
    pub async fn once<F>(
        &self,
        account: &AccountId,
        key: Option<&str>,
        tool: &str,
        f: F,
    ) -> OpResult<Value>
    where
        F: Future<Output = OpResult<Value>> + Send + 'static,
    {
        let (ops, account) = (self.clone(), account.clone());
        let (key, tool) = (key.map(str::to_string), tool.to_string());
        tokio::spawn(async move { ops.once_here(&account, key.as_deref(), &tool, f).await })
            .await
            .unwrap_or_else(|e| Err(OpError::Server(crate::app::task_failed(e))))
    }

    async fn once_here<F>(
        &self,
        account: &AccountId,
        key: Option<&str>,
        tool: &str,
        f: F,
    ) -> OpResult<Value>
    where
        F: Future<Output = OpResult<Value>>,
    {
        let Some(key) = key else {
            let _guard = self.lock(account).await;
            return f.await;
        };
        if key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
            return Err(invalid(format!(
                "the idempotency key is longer than {MAX_IDEMPOTENCY_KEY_BYTES} bytes"
            )));
        }
        let _guard = self.lock(account).await;
        let owner = loop {
            match self.claim(account, key, tool).await? {
                Claim::Mine(owner) => break owner,
                Claim::Done(used_for, mut prev) => {
                    if used_for != tool {
                        return Err(used_for_other(key, &used_for));
                    }
                    prev["replayed"] = Value::Bool(true);
                    return Ok(prev);
                }
                Claim::Running(used_for) => {
                    if used_for != tool {
                        return Err(used_for_other(key, &used_for));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        };
        let held = Arc::new(Held {
            key: key.to_string(),
            owner,
            stored: AtomicBool::new(false),
        });
        let stale = self.st.timeouts().idempotency_claim;
        let renew = async {
            let mut every = tokio::time::interval(stale / 4);
            every.tick().await;
            loop {
                every.tick().await;
                match self.renew_claim(account, &held).await {
                    Ok(true) => {}
                    // The write fails at its commit ([`OpError::ClaimLost`]).
                    Ok(false) => tracing::warn!(
                        "idempotency key {key}: the claim was taken over while its write runs"
                    ),
                    Err(e) => tracing::warn!("idempotency key {key}: renew: {e:?}"),
                }
            }
        };
        let result = tokio::select! {
            r = CLAIM.scope(held.clone(), f) => r,
            () = renew => unreachable!(),
        };
        if held.stored.load(Ordering::SeqCst) {
            return result;
        }
        let done = match &result {
            Ok(r) if r.get("changes").is_some_and(|c| !c.is_null()) => {
                self.store_result(account, &held, r).await
            }
            _ => self.release_claim(account, &held).await,
        };
        if let Err(e) = done {
            tracing::warn!("idempotency key {key}: {e:?}");
        }
        result
    }

    /// Claims a key, or reports the result or claim that holds it. A
    /// claim that was not renewed for [`Timeouts::idempotency_claim`] by
    /// the database clock is taken over.
    ///
    /// [`Timeouts::idempotency_claim`]: crate::config::Timeouts
    async fn claim(&self, account: &AccountId, key: &str, tool: &str) -> OpResult<Claim> {
        let owner = uuid::Uuid::new_v4().simple().to_string();
        let stale = self.st.timeouts().idempotency_claim.as_millis() as i64;
        let mine = self
            .fetch(
                query::<Postgres>(
                    "INSERT INTO idempotency (account_id, key, tool, result, created_at, owner)
                     VALUES ($1, $2, $3, '', (extract(epoch FROM now()) * 1000)::bigint, $4)
                     ON CONFLICT (account_id, key) DO UPDATE
                       SET tool = EXCLUDED.tool, created_at = EXCLUDED.created_at, owner = EXCLUDED.owner
                       WHERE idempotency.result = '' AND idempotency.created_at < EXCLUDED.created_at - $5
                     RETURNING 1",
                )
                .bind(account.0.clone())
                .bind(key.to_string())
                .bind(tool.to_string())
                .bind(owner.clone())
                .bind(stale),
            )
            .await?;
        if mine.is_some() {
            return Ok(Claim::Mine(owner));
        }
        let row = self
            .fetch(
                query::<Postgres>(
                    "SELECT tool, result FROM idempotency WHERE account_id = $1 AND key = $2",
                )
                .bind(account.0.clone())
                .bind(key.to_string()),
            )
            .await?;
        // Released between the statements: try again.
        let Some(row) = row else {
            return Ok(Claim::Running(tool.to_string()));
        };
        let used_for: String = row.try_get(0).map_err(storage)?;
        let result: String = row.try_get(1).map_err(storage)?;
        if result.is_empty() {
            return Ok(Claim::Running(used_for));
        }
        let result = serde_json::from_str(&result)
            .map_err(|e| OpError::Core(CoreError::Decode(format!("stored result: {e}"))))?;
        Ok(Claim::Done(used_for, result))
    }

    /// Renews a claim that this call still holds. `false`: it does not.
    async fn renew_claim(&self, account: &AccountId, held: &Held) -> OpResult<bool> {
        let n = self
            .exec(held.bind(
                account,
                "UPDATE idempotency SET created_at = (extract(epoch FROM now()) * 1000)::bigint
                 WHERE account_id = $1 AND key = $2 AND owner = $3 AND result = ''",
            ))
            .await?;
        Ok(n == 1)
    }

    /// Stores the result of a call that wrote no events, if it still holds
    /// the claim. One try is enough: without the result, a retry runs the
    /// call again, which writes nothing either.
    async fn store_result(&self, account: &AccountId, held: &Held, result: &Value) -> OpResult<()> {
        self.exec(held.store_result(account, result)).await?;
        Ok(())
    }

    async fn release_claim(&self, account: &AccountId, held: &Held) -> OpResult<()> {
        self.exec(held.bind(
            account,
            "DELETE FROM idempotency
             WHERE account_id = $1 AND key = $2 AND owner = $3 AND result = ''",
        ))
        .await?;
        Ok(())
    }

    // ---- confirmation tokens ----

    /// A new token for `action` with arguments `args_hash`.
    pub async fn new_confirm_token(
        &self,
        account: &AccountId,
        action: &str,
        args_hash: &str,
    ) -> OpResult<String> {
        let token = format!("confirm-{}", uuid::Uuid::new_v4().simple());
        let now = now_ms();
        self.exec(query::<Postgres>("DELETE FROM confirm_tokens WHERE expires_at < $1").bind(now))
            .await?;
        self.exec(
            query::<Postgres>(
                "INSERT INTO confirm_tokens (account_id, token, action, args_hash, expires_at) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(account.0.clone())
            .bind(token.clone())
            .bind(action.to_string())
            .bind(args_hash.to_string())
            .bind(now + CONFIRM_TTL_MS),
        )
        .await?;
        Ok(token)
    }

    /// Uses up a token. Fails unless it was made by a dry run of the same
    /// action with the same arguments, less than [`CONFIRM_TTL_MS`] ago.
    pub async fn use_confirm_token(
        &self,
        account: &AccountId,
        token: &str,
        action: &str,
        args_hash: &str,
    ) -> OpResult<()> {
        let used = self
            .exec(
                query::<Postgres>(
                    "DELETE FROM confirm_tokens WHERE account_id = $1 AND token = $2 AND action = $3 AND args_hash = $4 AND expires_at >= $5",
                )
                .bind(account.0.clone())
                .bind(token.to_string())
                .bind(action.to_string())
                .bind(args_hash.to_string())
                .bind(now_ms()),
            )
            .await?;
        if used == 0 {
            return Err(invalid(
                "the confirmation token is unknown, expired, or was made for other arguments, or what the call would delete changed since the dry run: call again without `confirm` for a new dry run",
            ));
        }
        Ok(())
    }

    // ---- media ----

    /// Stores blobs under `blobs/{sha256}` (the server checked the hash
    /// itself, so no staging is needed), before the events that reference
    /// them. The account has the bytes, so it may read the blobs (§10).
    ///
    /// As in a media commit, the delete delay of a stored blob restarts
    /// first ([`crate::db::PgMediaIndex::touch`]): else the media GC could
    /// delete a blob without references between this check and the
    /// events that reference it.
    pub async fn put_blobs(&self, account: &AccountId, blobs: Vec<Vec<u8>>) -> OpResult<()> {
        for bytes in blobs {
            let sha = inza_sync::types::sha256(&bytes);
            let mut idx = self.st.store().media();
            let stored = blocking(move || {
                use inza_sync::media::MediaIndex;
                idx.touch(&sha, now_ms())?;
                Ok(idx.blob(&sha)?.is_some_and(|b| b.size.is_some()))
            })
            .await?;
            let size = bytes.len() as u64;
            if !stored {
                self.st
                    .objects()
                    .put_async(&inza_sync::media::blob_key(&sha), bytes)
                    .await?;
            }
            let idx = self.st.store().media();
            let a = account.clone();
            blocking(move || {
                if !stored {
                    idx.set_stored(&sha, size, now_ms())?;
                }
                Ok(idx.mark_uploaded(&a, &sha)?)
            })
            .await?;
        }
        Ok(())
    }

    /// The bytes of stored blobs that the account may read (others are
    /// left out, like missing blobs).
    pub async fn get_blobs(
        &self,
        account: &AccountId,
        shas: Vec<String>,
    ) -> OpResult<Vec<Vec<u8>>> {
        let hashes: Vec<[u8; 32]> = shas.iter().filter_map(|s| parse_hash(s)).collect();
        let idx = self.st.store().media();
        let a = account.clone();
        let h2 = hashes.clone();
        let ok = blocking(move || Ok(idx.readable_by(&a, &h2)?)).await?;
        let mut out = Vec::new();
        for h in hashes.into_iter().filter(|h| ok.contains(h)) {
            if let Some(b) = self
                .st
                .objects()
                .get_async(&inza_sync::media::blob_key(&h))
                .await?
            {
                out.push(b);
            }
        }
        Ok(out)
    }
}

/// The undo records that an operation left in the copy's `core_undo`
/// table, merged into one (newest first, so later parts undo first).
fn undo_record(s: &Store) -> OpResult<Option<(String, Vec<u8>)>> {
    let c = s.device().connection();
    let mut st = c
        .prepare("SELECT label, ops FROM core_undo ORDER BY id DESC")
        .map_err(CoreError::from)?;
    let rows: Vec<(String, Vec<u8>)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(CoreError::from)?
        .collect::<rusqlite::Result<_>>()
        .map_err(CoreError::from)?;
    // An operation the core cannot undo (an import, a review history
    // delete) leaves a stop row: its log entry gets no ops, so undo stops.
    for (_, ops) in &rows {
        if inza_core::store::is_stop(ops)? {
            return Ok(None);
        }
    }
    match rows.len() {
        0 => Ok(None),
        1 => Ok(rows.into_iter().next()),
        _ => {
            // Each `ops` is a CBOR array of undo steps.
            let label = rows.last().map(|r| r.0.clone()).unwrap_or_default();
            let mut all = Vec::new();
            for (_, ops) in rows {
                match inza_sync::cbor::from_bytes(&ops)? {
                    ciborium::value::Value::Array(a) => all.extend(a),
                    _ => return Err(OpError::Core(CoreError::Decode("undo record".into()))),
                }
            }
            Ok(Some((
                label,
                inza_sync::cbor::to_bytes(&ciborium::value::Value::Array(all)),
            )))
        }
    }
}
