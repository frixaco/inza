//! The device sync engine (§5.4, §8.4, §8.5, §9) over SQLite.
//!
//! A device keeps two layers (§8.4):
//!
//! - the **confirmed state** (`c_` tables), built only from pulled events
//!   and their outcomes, in `seq` order;
//! - the **local view** (`l_` tables), the confirmed state plus the outbox
//!   events that are not in the confirmed state yet. The UI reads it.
//!
//! Every write to the local view and the outbox happens in one SQLite
//! transaction. The engine keeps no state in memory that matters: after a
//! crash, [`Device::open`] on the same database continues.
//!
//! # Schema
//!
//! ```sql
//! sync_state(id = 1, device_id, epoch, cursor, cursor_hash, next_device_seq,
//!            need_bodies, needs_snapshot, blocked_kind)
//! outbox(device_id, device_seq, ord, bytes, body_hash, kind, group_id, group_end,
//!        acked_at, acked_epoch, seq, outcome, in_confirmed, unsupported_at)
//!        PRIMARY KEY (device_id, device_seq)
//! c_pending(device_id, device_seq, group_id, seq, bytes, body_hash, outcome)
//! reid_log(old_device, old_seq, new_device, new_seq, at)
//! media_local(sha256, status, last_used)
//! c_records, c_fields, c_tags, c_card_events, c_remaps, c_card_state,
//! c_rejections, c_digest            -- confirmed state
//! l_records, l_fields, l_tags, l_card_events, l_remaps, l_card_state
//!                                   -- local view (same columns)
//! ```
//!
//! See [`sqlite::create_state_tables`] for the state table columns.

pub mod sqlite;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub mod opfs;

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};

use crate::builder;
use crate::check::{optimistic, touched_keys};
use crate::digest::Digest;
use crate::error::{Error, Result, decode_err};
use crate::event::{Body, Event, Kind, MAX_EVENT_BYTES, body_hash};
use crate::fault::Faults;
use crate::hooks::Hooks;
use crate::outcome::{ConflictView, Outcome, parse_conflict};
use crate::protocol::{
    BucketDigests, BucketItems, EventResult, PROTOCOL_VERSION, PulledEvent, RepairReport,
    SnapshotInfo, SyncOk, SyncRequest, SyncResponse,
};
use crate::record::{CardEvent, CardState, Record, Rejection};
use crate::replica::{apply_bytes, apply_group};
use crate::snapshot;
use crate::state::{
    MemState, StateDump, StateRead, StateStore, Tracked, apply_event, dump, recompute_cards,
    state_digest, write_bucket,
};
use crate::types::{
    CONFLICT_TYPE, DeviceId, Epoch, EventId, FieldId, GroupId, Hash, RecordId, RecordKey,
    RecordType, Seq, Version, blake3_hash,
};
use crate::wire::{MAX_BATCH_BYTES, MAX_BATCH_EVENTS, MAX_RETIRED_IDS};
use sqlite::{STATE_TABLES, SqliteState, create_state_tables};

/// A device deletes an acked outbox row only 30 days after the ack (§9.3).
pub const OUTBOX_RETENTION_MS: i64 = 30 * 24 * 3600 * 1000;
/// Snapshot download range size.
pub const SNAPSHOT_CHUNK_BYTES: u64 = 256 * 1024;
/// Maximum request rounds in one [`Device::sync`] call.
pub const MAX_ROUNDS: usize = 64;

const SCHEMA_VERSION: i64 = 1;
/// Tables that the local view copies from the confirmed state.
const LOCAL_TABLES: [&str; 6] = [
    "records",
    "fields",
    "tags",
    "card_events",
    "remaps",
    "card_state",
];

/// Time and randomness of the platform. The simulation supplies a seeded
/// one; web supplies `Date.now()` and `crypto.getRandomValues()`.
pub trait Env: Send {
    fn now_ms(&mut self) -> i64;
    fn random_u64(&mut self) -> u64;
}

/// [`Env`] from the operating system (not on wasm32-unknown-unknown, which
/// has no clock or entropy without JavaScript).
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
#[derive(Default)]
pub struct SystemEnv {
    counter: u64,
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Env for SystemEnv {
    fn now_ms(&mut self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn random_u64(&mut self) -> u64 {
        use std::hash::{BuildHasher, Hasher};
        // RandomState is seeded from OS entropy.
        self.counter += 1;
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(self.counter);
        h.write_i64(self.now_ms());
        h.finish()
    }
}

#[derive(Clone, Debug)]
pub struct DeviceConfig {
    pub client_version: String,
    /// Kinds and kind versions that this build can apply (§9.6).
    pub supported: BTreeSet<(u16, u8)>,
    pub retention_ms: i64,
    /// Run the validator on every committed event, so the device never
    /// sends an event that the server rejects. The simulation and protocol
    /// tests turn it off to send such events on purpose.
    pub check_commits: bool,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        DeviceConfig {
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            supported: Kind::ALL
                .iter()
                .map(|k| (*k as u16, k.current_version()))
                .collect(),
            retention_ms: OUTBOX_RETENTION_MS,
            check_commits: false,
        }
    }
}

/// The `sync_state` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncState {
    pub device_id: DeviceId,
    pub epoch: Option<Epoch>,
    pub cursor: Seq,
    pub cursor_hash: Hash,
    pub next_device_seq: u64,
    /// Ask for bodies of own events in the next request.
    pub need_bodies: bool,
    /// Install a snapshot before the next request (§9.2, §11).
    pub needs_snapshot: bool,
    /// A pulled event of this kind is unknown to this build (§9.6).
    pub blocked_kind: Option<u16>,
}

/// An `outbox` row.
#[derive(Clone, Debug, PartialEq)]
pub struct OutboxRow {
    pub id: EventId,
    /// Outbox order (commit order). Batches follow it.
    pub ord: i64,
    pub bytes: Vec<u8>,
    pub body_hash: Hash,
    pub kind: u16,
    pub group_id: Option<GroupId>,
    pub group_end: bool,
    pub acked_at: Option<i64>,
    pub acked_epoch: Option<Epoch>,
    pub seq: Option<Seq>,
    pub outcome: Option<Outcome>,
    /// The event is in the confirmed state.
    pub in_confirmed: bool,
    pub unsupported_at: Option<i64>,
}

/// What the caller does next after handling a response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Nothing more to send or pull.
    Done,
    /// Send another request.
    Again,
    /// Install a snapshot, then sync again.
    Snapshot,
    /// Another install uses this device ID: call [`Device::reidentify`] with
    /// it, then sync again.
    Reidentify(DeviceId),
    /// The digests differ: run [`Device::repair`].
    Repair,
    /// The server does not know a kind of the outbox: retry later with
    /// backoff.
    Backoff,
    /// A pulled event has an unknown kind: ask the learner to update.
    Blocked,
}

/// Transport to the server (`POST /v1/sync` and the snapshot and repair
/// endpoints).
pub trait Transport {
    fn sync(&mut self, req: &SyncRequest) -> Result<SyncResponse>;
    fn snapshot_info(&mut self) -> Result<SnapshotInfo>;
    fn snapshot_range(&mut self, hash: &Hash, offset: u64, len: u64) -> Result<Vec<u8>>;
    fn bucket_digests(&mut self) -> Result<BucketDigests>;
    fn bucket_items(&mut self, buckets: &[u8]) -> Result<BucketItems>;
    fn report_repair(&mut self, report: &RepairReport) -> Result<()>;
}

/// Summary of one [`Device::sync`] call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub rounds: usize,
    pub snapshots: usize,
    pub reidentified: usize,
    pub repairs: usize,
    pub backoff: bool,
    pub blocked: bool,
    /// The device is up to date with the server.
    pub done: bool,
}

/// An entry of the sync issues list (§8.5, §9.5).
#[derive(Clone, Debug, PartialEq)]
pub enum Issue {
    Rejected {
        rejection: Rejection,
        own_event: Option<Vec<u8>>,
    },
    Conflict(ConflictView),
}

struct InFlight {
    ids: Vec<EventId>,
    complete: bool,
}

/// A device replica.
pub struct Device {
    conn: Connection,
    hooks: Hooks,
    cfg: DeviceConfig,
    env: Box<dyn Env>,
    /// Crash injection at transaction boundaries.
    pub faults: Faults,
    in_flight: Option<InFlight>,
    /// Head of the last complete pull, for bucket repair.
    complete_head: Option<Seq>,
    snapshot_part: Option<(Hash, Vec<u8>)>,
}

const OUTBOX_COLS: &str = "device_id, device_seq, ord, bytes, body_hash, kind, group_id, group_end, acked_at, acked_epoch, seq, outcome, in_confirmed, unsupported_at";

fn outbox_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxRaw> {
    Ok(OutboxRaw {
        device: r.get(0)?,
        dseq: r.get(1)?,
        ord: r.get(2)?,
        bytes: r.get(3)?,
        hash: r.get(4)?,
        kind: r.get(5)?,
        group: r.get(6)?,
        group_end: r.get(7)?,
        acked_at: r.get(8)?,
        acked_epoch: r.get(9)?,
        seq: r.get(10)?,
        outcome: r.get(11)?,
        in_confirmed: r.get(12)?,
        unsupported_at: r.get(13)?,
    })
}

struct OutboxRaw {
    device: Vec<u8>,
    dseq: i64,
    ord: i64,
    bytes: Vec<u8>,
    hash: Vec<u8>,
    kind: u16,
    group: Option<Vec<u8>>,
    group_end: bool,
    acked_at: Option<i64>,
    acked_epoch: Option<Vec<u8>>,
    seq: Option<i64>,
    outcome: Option<Vec<u8>>,
    in_confirmed: bool,
    unsupported_at: Option<i64>,
}

impl OutboxRaw {
    fn into_row(self) -> Result<OutboxRow> {
        Ok(OutboxRow {
            id: EventId::new(
                DeviceId::from_slice(&self.device).ok_or_else(|| decode_err("device id"))?,
                self.dseq as u64,
            ),
            ord: self.ord,
            bytes: self.bytes,
            body_hash: self.hash.try_into().map_err(|_| decode_err("hash"))?,
            kind: self.kind,
            group_id: self
                .group
                .map(|g| g.try_into().map_err(|_| decode_err("group")))
                .transpose()?,
            group_end: self.group_end,
            acked_at: self.acked_at,
            acked_epoch: self
                .acked_epoch
                .map(|e| e.try_into().map(Epoch).map_err(|_| decode_err("epoch")))
                .transpose()?,
            seq: self.seq.map(|s| s as u64),
            outcome: self.outcome.map(|o| Outcome::from_bytes(&o)).transpose()?,
            in_confirmed: self.in_confirmed,
            unsupported_at: self.unsupported_at,
        })
    }
}

fn outbox_rows(
    c: &Connection,
    filter: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<OutboxRow>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {OUTBOX_COLS} FROM outbox WHERE {filter} ORDER BY ord"
    ))?;
    let rows = st.query_map(args, outbox_from)?;
    rows.map(|r| r?.into_row()).collect()
}

fn outbox_row(c: &Connection, id: &EventId) -> Result<Option<OutboxRow>> {
    let r = c
        .prepare_cached(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox WHERE device_id=?1 AND device_seq=?2"
        ))?
        .query_row(params![id.device.0.to_vec(), id.seq as i64], outbox_from)
        .optional()?;
    r.map(|r| r.into_row()).transpose()
}

fn load_state(c: &Connection) -> Result<SyncState> {
    let r = c.query_row(
        "SELECT device_id, epoch, cursor, cursor_hash, next_device_seq, need_bodies, needs_snapshot, blocked_kind FROM sync_state WHERE id=1",
        [],
        |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, Option<Vec<u8>>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, bool>(6)?,
                r.get::<_, Option<u16>>(7)?,
            ))
        },
    )?;
    Ok(SyncState {
        device_id: DeviceId::from_slice(&r.0).ok_or_else(|| decode_err("device id"))?,
        epoch: r
            .1
            .map(|e| e.try_into().map(Epoch).map_err(|_| decode_err("epoch")))
            .transpose()?,
        cursor: r.2 as u64,
        cursor_hash: r.3.try_into().map_err(|_| decode_err("cursor hash"))?,
        next_device_seq: r.4 as u64,
        need_bodies: r.5,
        needs_snapshot: r.6,
        blocked_kind: r.7,
    })
}

fn save_state(c: &Connection, s: &SyncState) -> Result<()> {
    c.execute(
        "UPDATE sync_state SET device_id=?1, epoch=?2, cursor=?3, cursor_hash=?4, next_device_seq=?5, need_bodies=?6,
         needs_snapshot=?7, blocked_kind=?8 WHERE id=1",
        params![
            s.device_id.0.to_vec(),
            s.epoch.map(|e| e.0.to_vec()),
            s.cursor as i64,
            s.cursor_hash.to_vec(),
            s.next_device_seq as i64,
            s.need_bodies,
            s.needs_snapshot,
            s.blocked_kind
        ],
    )?;
    Ok(())
}

fn mark_acked(
    c: &Connection,
    id: &EventId,
    seq: Seq,
    out: &Outcome,
    now: i64,
    epoch: Option<Epoch>,
) -> Result<()> {
    c.prepare_cached(
        "UPDATE outbox SET acked_at=?3, acked_epoch=?4, seq=?5, outcome=?6, unsupported_at=NULL
         WHERE device_id=?1 AND device_seq=?2 AND acked_at IS NULL",
    )?
    .execute(params![
        id.device.0.to_vec(),
        id.seq as i64,
        now,
        epoch.map(|e| e.0.to_vec()),
        seq as i64,
        out.to_bytes()
    ])?;
    Ok(())
}

fn set_confirmed(c: &Connection, id: &EventId) -> Result<()> {
    c.prepare_cached("UPDATE outbox SET in_confirmed=1 WHERE device_id=?1 AND device_seq=?2")?
        .execute(params![id.device.0.to_vec(), id.seq as i64])?;
    Ok(())
}

/// Every unconfirmed outbox event, decoded, in outbox order.
fn unconfirmed_events(c: &Connection) -> Result<Vec<Event>> {
    outbox_rows(c, "in_confirmed=0", &[])?
        .into_iter()
        .map(|r| Event::decode(&r.bytes))
        .collect()
}

fn apply_local(st: &mut dyn StateStore, hooks: &Hooks, ev: &Event) -> Result<()> {
    let out = optimistic(st, hooks, ev)?;
    let mut t = Tracked::new(st, hooks, false, false);
    apply_event(&mut t, ev, &out, Version::Event(ev.id), 0)?;
    t.finish()?;
    Ok(())
}

/// Rebuilds the local view: all of it (`keys = None`), or the given
/// records plus everything that the outbox events touching them touch
/// (§8.4).
fn rebuild_local(c: &Connection, hooks: &Hooks, keys: Option<BTreeSet<RecordKey>>) -> Result<()> {
    let ct = hooks.schema.card_type;
    let events = unconfirmed_events(c)?;
    let full = keys.is_none() || events.iter().any(|e| e.kind() == Kind::CardRemap);
    if full {
        for t in LOCAL_TABLES {
            c.execute_batch(&format!(
                "DELETE FROM l_{t}; INSERT INTO l_{t} SELECT * FROM c_{t};"
            ))?;
        }
        let mut l = SqliteState::new(c, "l_", ct);
        for e in &events {
            apply_local(&mut l, hooks, e)?;
        }
        return Ok(());
    }
    let mut keys = keys.unwrap_or_default();
    if keys.is_empty() {
        return Ok(());
    }
    // Close the key set over the outbox events.
    let mut touched = Vec::with_capacity(events.len());
    {
        let mut cs = SqliteState::new(c, "c_", ct);
        let mut ls = SqliteState::new(c, "l_", ct);
        for e in &events {
            touched.push(touched_keys(e, None, hooks, &mut [&mut cs, &mut ls])?);
        }
    }
    let mut chosen = vec![false; events.len()];
    loop {
        let mut grew = false;
        for (i, t) in touched.iter().enumerate() {
            if !chosen[i] && t.iter().any(|k| keys.contains(k)) {
                chosen[i] = true;
                for k in t {
                    grew |= keys.insert(k.clone());
                }
            }
        }
        if !grew {
            break;
        }
    }
    for k in &keys {
        let a = params![k.rtype, k.id.0];
        for t in ["records", "fields", "tags"] {
            c.prepare_cached(&format!("DELETE FROM l_{t} WHERE rtype=?1 AND id=?2"))?
                .execute(a)?;
            c.prepare_cached(&format!(
                "INSERT INTO l_{t} SELECT * FROM c_{t} WHERE rtype=?1 AND id=?2"
            ))?
            .execute(a)?;
        }
        if k.rtype == ct {
            let a = params![k.id.0];
            for (t, col) in [
                ("card_events", "card"),
                ("remaps", "old"),
                ("card_state", "card"),
            ] {
                c.prepare_cached(&format!("DELETE FROM l_{t} WHERE {col}=?1"))?
                    .execute(a)?;
                c.prepare_cached(&format!(
                    "INSERT OR REPLACE INTO l_{t} SELECT * FROM c_{t} WHERE {col}=?1"
                ))?
                .execute(a)?;
            }
        }
    }
    let mut l = SqliteState::new(c, "l_", ct);
    for (i, e) in events.iter().enumerate() {
        if chosen[i] {
            apply_local(&mut l, hooks, e)?;
        }
    }
    let cards: Vec<RecordId> = keys
        .iter()
        .filter(|k| k.rtype == ct)
        .map(|k| k.id.clone())
        .collect();
    recompute_cards(&mut l, hooks, &cards)?;
    Ok(())
}

/// The transaction of [`Device::commit`]: its own (`BEGIN IMMEDIATE`, rolled
/// back unless committed), or the caller's.
struct CommitTx<'a> {
    conn: &'a Connection,
    own: bool,
    done: bool,
}

impl<'a> CommitTx<'a> {
    fn begin(conn: &'a Connection) -> Result<CommitTx<'a>> {
        let own = conn.is_autocommit();
        if own {
            conn.execute_batch("BEGIN IMMEDIATE")?;
        }
        Ok(CommitTx {
            conn,
            own,
            done: false,
        })
    }

    fn commit(mut self) -> Result<()> {
        self.done = true;
        if self.own
            && let Err(e) = self.conn.execute_batch("COMMIT")
        {
            // SQLite may have rolled back already (a full disk); the
            // first error is the cause.
            if !self.conn.is_autocommit() {
                let _ = self.conn.execute_batch("ROLLBACK");
            }
            return Err(e.into());
        }
        Ok(())
    }
}

impl std::ops::Deref for CommitTx<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for CommitTx<'_> {
    fn drop(&mut self) {
        if self.own && !self.done && !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

/// Result of applying pulled events.
#[derive(Default)]
struct PullResult {
    touched: BTreeSet<RecordKey>,
    remap: bool,
    /// Applying stopped before the end of the events.
    stopped: bool,
    /// The server has a different event under the ID of an unacked outbox
    /// event of this device ID.
    clash: Option<DeviceId>,
}

impl Device {
    /// Opens (or creates) the device database. A new database gets a fresh
    /// device ID.
    pub fn open(
        conn: Connection,
        hooks: Hooks,
        cfg: DeviceConfig,
        mut env: Box<dyn Env>,
    ) -> Result<Device> {
        conn.execute_batch(
            "
CREATE TABLE IF NOT EXISTS sync_state(
  id INTEGER PRIMARY KEY CHECK (id = 1), device_id BLOB NOT NULL, epoch BLOB,
  cursor INTEGER NOT NULL, cursor_hash BLOB NOT NULL, next_device_seq INTEGER NOT NULL,
  need_bodies INTEGER NOT NULL, needs_snapshot INTEGER NOT NULL, blocked_kind INTEGER,
  schema_version INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS outbox(
  device_id BLOB NOT NULL, device_seq INTEGER NOT NULL, ord INTEGER NOT NULL,
  bytes BLOB NOT NULL, body_hash BLOB NOT NULL, kind INTEGER NOT NULL,
  group_id BLOB, group_end INTEGER NOT NULL,
  acked_at INTEGER, acked_epoch BLOB, seq INTEGER, outcome BLOB,
  in_confirmed INTEGER NOT NULL, unsupported_at INTEGER,
  PRIMARY KEY(device_id, device_seq)) WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS outbox_ord ON outbox(ord);
CREATE INDEX IF NOT EXISTS outbox_unconfirmed ON outbox(in_confirmed, ord);
CREATE TABLE IF NOT EXISTS c_pending(
  device_id BLOB NOT NULL, device_seq INTEGER NOT NULL, group_id BLOB NOT NULL,
  seq INTEGER NOT NULL, bytes BLOB NOT NULL, body_hash BLOB NOT NULL, outcome BLOB NOT NULL,
  PRIMARY KEY(device_id, device_seq)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS reid_log(
  old_device BLOB NOT NULL, old_seq INTEGER NOT NULL, new_device BLOB NOT NULL,
  new_seq INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS media_local(
  sha256 BLOB PRIMARY KEY NOT NULL, status INTEGER NOT NULL, last_used INTEGER NOT NULL) WITHOUT ROWID;
",
        )?;
        create_state_tables(&conn, "c_")?;
        create_state_tables(&conn, "l_")?;
        let has: Option<i64> = conn
            .query_row(
                "SELECT schema_version FROM sync_state WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match has {
            Some(SCHEMA_VERSION) => {}
            Some(v) => return Err(Error::Invalid(format!("device schema version {v}"))),
            None => {
                let now = env.now_ms();
                let r = env.random_u64().to_le_bytes();
                let r2 = env.random_u64().to_le_bytes();
                let mut rand = [0u8; 10];
                rand[..8].copy_from_slice(&r);
                rand[8..].copy_from_slice(&r2[..2]);
                let id = DeviceId::new_v7(now, rand);
                conn.execute(
                    "INSERT INTO sync_state(id, device_id, epoch, cursor, cursor_hash, next_device_seq, need_bodies,
                     needs_snapshot, blocked_kind, schema_version) VALUES (1, ?1, NULL, 0, ?2, 1, 0, 0, NULL, ?3)",
                    params![id.0.to_vec(), [0u8; 32].to_vec(), SCHEMA_VERSION],
                )?;
            }
        }
        Ok(Device {
            conn,
            hooks,
            cfg,
            env,
            faults: Faults::none(),
            in_flight: None,
            complete_head: None,
            snapshot_part: None,
        })
    }

    /// Gives back the database, for example to reopen it after a crash.
    pub fn into_connection(self) -> Connection {
        self.conn
    }

    /// A copy of the whole database file (for backups and for tests that
    /// copy a device to a new install, §9.4).
    pub fn export_db(&mut self) -> Result<Vec<u8>> {
        Ok(self.conn.serialize(rusqlite::MAIN_DB)?.to_vec())
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn hooks(&self) -> &Hooks {
        &self.hooks
    }

    pub fn config(&self) -> &DeviceConfig {
        &self.cfg
    }

    pub fn config_mut(&mut self) -> &mut DeviceConfig {
        &mut self.cfg
    }

    pub fn env_mut(&mut self) -> &mut dyn Env {
        &mut *self.env
    }

    fn ct(&self) -> RecordType {
        self.hooks.schema.card_type
    }

    pub fn state(&self) -> Result<SyncState> {
        load_state(&self.conn)
    }

    pub fn device_id(&self) -> Result<DeviceId> {
        Ok(self.state()?.device_id)
    }

    // ---- write path (§5.4) ----

    /// Commits local changes: encodes each body one time, writes the outbox
    /// rows, and applies them to the local view, in one SQLite transaction.
    /// With `group`, the events form one group (§5.3). With
    /// [`DeviceConfig::check_commits`], each event first passes the
    /// validator against the local view; a refused event fails the whole
    /// commit with [`Error::Rejected`].
    ///
    /// A caller can run it inside its own transaction together with writes
    /// to its own tables: the commit then writes in that transaction, and
    /// when it fails, the caller must roll the transaction back. It does not
    /// open a savepoint: with a savepoint open, SQLite keeps every changed
    /// page in a sub-journal, and releasing each statement journal walked
    /// that sub-journal, so a large commit (an import) took quadratic time.
    pub fn commit(&mut self, bodies: Vec<Body>, group: bool) -> Result<Vec<EventId>> {
        if bodies.is_empty() {
            return Ok(Vec::new());
        }
        for b in &bodies {
            let k = b.kind();
            if !self
                .cfg
                .supported
                .contains(&(k as u16, k.current_version()))
            {
                return Err(Error::Invalid(format!("this build cannot write {k:?}")));
            }
        }
        let now = self.env.now_ms();
        let gid: Option<GroupId> = group.then(|| {
            let mut g = [0u8; 16];
            g[..8].copy_from_slice(&self.env.random_u64().to_le_bytes());
            g[8..].copy_from_slice(&self.env.random_u64().to_le_bytes());
            g
        });
        let ct = self.hooks.schema.card_type;
        let tx = CommitTx::begin(&self.conn)?;
        let mut st = load_state(&tx)?;
        let mut bodies = bodies;
        chain_bases(&mut bodies, st.device_id, st.next_device_seq, |t| {
            self.hooks.schema.type_field(t)
        });
        let n = bodies.len();
        let mut events = Vec::with_capacity(n);
        for (i, body) in bodies.into_iter().enumerate() {
            let ev = Event {
                id: EventId::new(st.device_id, st.next_device_seq + i as u64),
                kind_version: body.kind().current_version(),
                device_time: now,
                group_id: gid,
                group_end: gid.is_some() && i + 1 == n,
                body,
            };
            let bytes = ev.encode();
            if bytes.len() > MAX_EVENT_BYTES {
                return Err(Error::Invalid(format!(
                    "event of {} bytes is larger than 512 KiB",
                    bytes.len()
                )));
            }
            events.push((ev, bytes));
        }
        let ord: i64 =
            tx.query_row("SELECT COALESCE(MAX(ord), 0) FROM outbox", [], |r| r.get(0))?;
        {
            let mut ins = tx.prepare_cached(
                "INSERT INTO outbox(device_id, device_seq, ord, bytes, body_hash, kind, group_id, group_end, in_confirmed)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0)",
            )?;
            for (i, (ev, bytes)) in events.iter().enumerate() {
                ins.execute(params![
                    ev.id.device.0.to_vec(),
                    ev.id.seq as i64,
                    ord + 1 + i as i64,
                    bytes,
                    body_hash(bytes).to_vec(),
                    ev.kind() as u16,
                    ev.group_id.map(|g| g.to_vec()),
                    ev.group_end
                ])?;
            }
        }
        self.faults.check("device.commit.mid")?;
        {
            let mut l = SqliteState::new(&tx, "l_", ct);
            for (ev, _) in &events {
                if self.cfg.check_commits {
                    self.hooks
                        .validator
                        .validate(ev, &mut l)
                        .map_err(Error::Rejected)?;
                }
                apply_local(&mut l, &self.hooks, ev)?;
            }
        }
        st.next_device_seq += n as u64;
        save_state(&tx, &st)?;
        self.faults.check("device.commit.before")?;
        tx.commit()?;
        self.faults.check("device.commit.after")?;
        Ok(events.into_iter().map(|(e, _)| e.id).collect())
    }

    // ---- local view reads ----

    /// A record of the local view.
    pub fn record(&self, key: &RecordKey) -> Result<Option<Record>> {
        SqliteState::new(&self.conn, "l_", self.ct()).record(key)
    }

    /// All records of one type in the local view, with real versions, so
    /// bodies built from them carry correct base versions.
    pub fn records(
        &self,
        rtype: RecordType,
    ) -> Result<std::collections::BTreeMap<RecordId, Record>> {
        SqliteState::new(&self.conn, "l_", self.ct()).records(rtype)
    }

    /// A record of the confirmed state.
    pub fn confirmed_record(&self, key: &RecordKey) -> Result<Option<Record>> {
        SqliteState::new(&self.conn, "c_", self.ct()).record(key)
    }

    /// IDs of the local view's records of one type.
    pub fn record_ids(&self, rtype: RecordType) -> Result<Vec<RecordId>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT id FROM l_records WHERE rtype=?1 ORDER BY id")?;
        let rows = st.query_map(params![rtype], |r| r.get::<_, Vec<u8>>(0))?;
        Ok(rows
            .map(|r| r.map(RecordId))
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn card_state(&self, card: &RecordId) -> Result<Option<CardState>> {
        SqliteState::new(&self.conn, "l_", self.ct()).card_state(card)
    }

    pub fn card_events(&self, card: &RecordId) -> Result<Vec<CardEvent>> {
        SqliteState::new(&self.conn, "l_", self.ct()).card_events(card)
    }

    /// Conflicts of the local view; `open_only` skips resolved ones.
    pub fn conflicts(&self, open_only: bool) -> Result<Vec<ConflictView>> {
        let mut out = Vec::new();
        for id in self.record_ids(CONFLICT_TYPE)? {
            if let Some(r) = self.record(&RecordKey {
                rtype: CONFLICT_TYPE,
                id: id.clone(),
            })? {
                let c = parse_conflict(&id, &r)?;
                if !open_only || c.is_open() {
                    out.push(c);
                }
            }
        }
        Ok(out)
    }

    /// Rejections in the confirmed state.
    pub fn rejections(&self) -> Result<Vec<Rejection>> {
        let mut st = SqliteState::new(&self.conn, "c_", self.ct());
        let mut out = Vec::new();
        for b in 0..=255u8 {
            out.extend(st.bucket_contents(b)?.rejections);
        }
        out.sort_by_key(|r| r.seq);
        Ok(out)
    }

    /// The sync issues list: rejections (with the lost event, if it was
    /// this device's) and open conflicts (§8.5).
    pub fn issues(&self) -> Result<Vec<Issue>> {
        let mut out = Vec::new();
        for r in self.rejections()? {
            let own_event = outbox_row(&self.conn, &r.event)?.map(|o| o.bytes);
            out.push(Issue::Rejected {
                rejection: r,
                own_event,
            });
        }
        for c in self.conflicts(true)? {
            out.push(Issue::Conflict(c));
        }
        Ok(out)
    }

    pub fn outbox(&self) -> Result<Vec<OutboxRow>> {
        outbox_rows(&self.conn, "1", &[])
    }

    /// Number of outbox events not yet stored by the server.
    pub fn unacked(&self) -> Result<usize> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM outbox WHERE acked_at IS NULL",
            [],
            |r| r.get::<_, i64>(0),
        )? as usize)
    }

    /// Re-ID log rows `(old, new)` (§9.4).
    pub fn reid_log(&self) -> Result<Vec<(EventId, EventId)>> {
        let mut st = self.conn.prepare(
            "SELECT old_device, old_seq, new_device, new_seq FROM reid_log ORDER BY rowid",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (a, b, c, d) = r?;
            out.push((
                EventId::new(
                    DeviceId::from_slice(&a).ok_or_else(|| decode_err("id"))?,
                    b as u64,
                ),
                EventId::new(
                    DeviceId::from_slice(&c).ok_or_else(|| decode_err("id"))?,
                    d as u64,
                ),
            ));
        }
        Ok(out)
    }

    // ---- body builders with bases from the local view ----

    /// A `record_edit` with base versions from the local view.
    pub fn edit_body(&self, key: &RecordKey, changes: Vec<(FieldId, Vec<u8>)>) -> Result<Body> {
        let rec = self
            .record(key)?
            .ok_or_else(|| Error::Invalid("no such record".into()))?;
        Ok(builder::edit(&self.hooks.schema, key, &rec, changes))
    }

    pub fn delete_body(&self, key: &RecordKey) -> Result<Body> {
        let rec = self
            .record(key)?
            .ok_or_else(|| Error::Invalid("no such record".into()))?;
        Ok(builder::delete(key, &rec))
    }

    pub fn archive_body(&self, key: &RecordKey) -> Result<Body> {
        let rec = self
            .record(key)?
            .ok_or_else(|| Error::Invalid("no such record".into()))?;
        Ok(builder::archive(key, &rec))
    }

    pub fn restore_body(&self, key: &RecordKey) -> Result<Body> {
        let rec = self
            .record(key)?
            .ok_or_else(|| Error::Invalid("no such record".into()))?;
        Ok(builder::restore(key, &rec))
    }

    /// A `conflict_resolve` with base versions from the local view.
    pub fn resolve_body(
        &self,
        conflict: &RecordId,
        choices: Vec<(FieldId, Vec<u8>)>,
        restore: bool,
    ) -> Result<Body> {
        let ckey = RecordKey {
            rtype: CONFLICT_TYPE,
            id: conflict.clone(),
        };
        let rec = self
            .record(&ckey)?
            .ok_or_else(|| Error::Invalid("no such conflict".into()))?;
        let view = parse_conflict(conflict, &rec)?;
        let target = self
            .record(&view.target)?
            .ok_or_else(|| Error::Invalid("no conflict target".into()))?;
        Ok(builder::resolve(&view, &target, choices, restore))
    }

    // ---- sync (§8.5) ----

    pub fn needs_snapshot(&self) -> Result<bool> {
        Ok(self.state()?.needs_snapshot)
    }

    /// Builds the next sync request: the unacked outbox events, in outbox
    /// order, up to the batch limits (§8.6).
    pub fn build_request(&mut self) -> Result<SyncRequest> {
        let st = self.state()?;
        let retired = self.retired_ids(&st)?;
        let rows: Vec<OutboxRow> = outbox_rows(&self.conn, "acked_at IS NULL", &[])?
            .into_iter()
            .filter(|r| r.id.device == st.device_id || retired.contains(&r.id.device))
            .collect();
        let mut batch = Vec::new();
        let mut ids = Vec::new();
        let mut size = 0;
        for r in &rows {
            if !batch.is_empty()
                && (size + r.bytes.len() > MAX_BATCH_BYTES || batch.len() >= MAX_BATCH_EVENTS)
            {
                break;
            }
            size += r.bytes.len();
            batch.push(r.bytes.clone());
            ids.push(r.id);
        }
        self.in_flight = Some(InFlight {
            complete: ids.len() == rows.len(),
            ids,
        });
        Ok(SyncRequest {
            protocol: PROTOCOL_VERSION,
            client_version: self.cfg.client_version.clone(),
            device_id: st.device_id,
            epoch: st.epoch,
            cursor: st.cursor,
            cursor_hash: st.cursor_hash,
            batch,
            full_bodies: st.need_bodies,
            retired,
        })
    }

    /// The device IDs of outbox rows other than the current one (§9.4):
    /// retained rows of IDs that this install held before.
    fn retired_ids(&self, st: &SyncState) -> Result<Vec<DeviceId>> {
        let mut q = self.conn.prepare_cached(
            "SELECT DISTINCT device_id FROM outbox WHERE device_id != ?1 ORDER BY device_id LIMIT ?2",
        )?;
        let ids = q
            .query_map(
                params![st.device_id.0.to_vec(), MAX_RETIRED_IDS as i64],
                |r| r.get::<_, Vec<u8>>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.iter()
            .map(|b| DeviceId::from_slice(b).ok_or_else(|| decode_err("device id")))
            .collect()
    }

    /// §9.2 device action, step 1: every retained outbox event is sent again
    /// (the server deduplicates what it has), and a snapshot is installed
    /// before the next request.
    fn restore_actions(&mut self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE outbox SET acked_at=NULL, acked_epoch=NULL, seq=NULL, outcome=NULL, in_confirmed=0, unsupported_at=NULL",
            [],
        )?;
        let mut st = load_state(&tx)?;
        st.needs_snapshot = true;
        save_state(&tx, &st)?;
        self.faults.check("device.restore.mid")?;
        rebuild_local(&tx, &self.hooks, None)?;
        self.faults.check("device.restore.before")?;
        tx.commit()?;
        Ok(())
    }

    /// Handles a response to the request from [`Device::build_request`].
    pub fn handle_response(&mut self, resp: SyncResponse) -> Result<Next> {
        let in_flight = self.in_flight.take();
        match resp {
            SyncResponse::Reset(_) => {
                self.restore_actions()?;
                Ok(Next::Snapshot)
            }
            SyncResponse::SnapshotRequired { .. } => {
                let tx = self.conn.unchecked_transaction()?;
                let mut st = load_state(&tx)?;
                st.needs_snapshot = true;
                save_state(&tx, &st)?;
                tx.commit()?;
                Ok(Next::Snapshot)
            }
            SyncResponse::Ok(ok) => self.handle_ok(ok, in_flight),
        }
    }

    /// Handles a live message (§8.7). It applies only if its `from_cursor`
    /// is the device cursor; else the caller runs one `POST /v1/sync`.
    pub fn handle_live(&mut self, msg: SyncOk) -> Result<Next> {
        let st = self.state()?;
        if st.needs_snapshot
            || st.epoch != Some(msg.epoch)
            || msg.from_cursor != st.cursor
            || !msg.results.is_empty()
        {
            return Ok(Next::Again);
        }
        self.handle_ok(msg, None)
    }

    fn handle_ok(&mut self, ok: SyncOk, in_flight: Option<InFlight>) -> Result<Next> {
        let now = self.env.now_ms();
        let hooks = self.hooks.clone();
        let tx = self.conn.unchecked_transaction()?;
        let mut st = load_state(&tx)?;
        if st.needs_snapshot
            || st.epoch.is_some_and(|e| e != ok.epoch)
            || ok.from_cursor != st.cursor
        {
            // A stale response: drop it.
            return Ok(Next::Again);
        }
        // The server's high device_seq for the current ID and each retired
        // one that it answered for.
        let highs: Vec<(DeviceId, u64)> = std::iter::once((st.device_id, ok.device_high_seq))
            .chain(ok.retired_high.iter().copied())
            .collect();
        let mut lost = false;
        for (d, high) in &highs {
            let max_acked: Option<i64> = tx.query_row(
                "SELECT MAX(device_seq) FROM outbox WHERE device_id=?1 AND acked_at IS NOT NULL",
                params![d.0.to_vec()],
                |r| r.get(0),
            )?;
            lost |= (*high as i64) < max_acked.unwrap_or(0);
        }
        let gap = ok.results.iter().any(|(_, r)| *r == EventResult::Gap);
        if lost || gap {
            // The server lost events of this device (§9.2).
            drop(tx);
            self.restore_actions()?;
            return Ok(Next::Snapshot);
        }
        st.epoch = Some(ok.epoch);
        let mut clash = None;
        let mut unsupported = false;
        let mut all_stored = true;
        for (id, r) in &ok.results {
            match r {
                EventResult::Stored { seq, outcome } => {
                    mark_acked(&tx, id, *seq, outcome, now, st.epoch)?
                }
                EventResult::DeviceIdClash => {
                    all_stored = false;
                    if outbox_row(&tx, id)?.is_some_and(|r| r.acked_at.is_none()) {
                        clash = Some(id.device);
                    }
                }
                EventResult::Unsupported => {
                    all_stored = false;
                    unsupported = true;
                    tx.execute(
                        "UPDATE outbox SET unsupported_at=?3 WHERE device_id=?1 AND device_seq=?2",
                        params![id.device.0.to_vec(), id.seq as i64, now],
                    )?;
                }
                EventResult::Gap => all_stored = false,
            }
        }
        self.faults.check("device.pull.results")?;
        // An updated build may know the kind that blocked pulling.
        st.blocked_kind = None;
        let mut pr = self.apply_pulled(&tx, &mut st, &ok.events, now)?;
        let clash = clash.or(pr.clash);
        self.confirm_by_cursor(&tx, st.cursor, &mut pr)?;
        self.faults.check("device.pull.mid")?;
        if pr.remap {
            rebuild_local(&tx, &hooks, None)?;
        } else {
            rebuild_local(&tx, &hooks, Some(std::mem::take(&mut pr.touched)))?;
        }
        // Outbox retention (§9.3): a row goes only when this response
        // confirms the epoch and a high device_seq for the row's own device
        // ID, current or retired.
        for (d, high) in &highs {
            tx.execute(
                "DELETE FROM outbox WHERE acked_at IS NOT NULL AND acked_at <= ?1 AND acked_epoch = ?2 AND in_confirmed = 1
                 AND device_id = ?3 AND device_seq <= ?4",
                params![now - self.cfg.retention_ms, st.epoch.map(|e| e.0.to_vec()), d.0.to_vec(), *high as i64],
            )?;
        }
        save_state(&tx, &st)?;
        self.faults.check("device.pull.before")?;
        tx.commit()?;
        self.faults.check("device.pull.after")?;

        if let Some(d) = clash {
            return Ok(Next::Reidentify(d));
        }
        if let Some(f) = &in_flight
            && f.complete
            && all_stored
            && ok.results.len() == f.ids.len()
            && ok.results.iter().zip(&f.ids).all(|((a, _), b)| a == b)
            && ok.device_high_seq >= st.next_device_seq
        {
            // Another install uses this device ID (§9.4).
            return Ok(Next::Reidentify(st.device_id));
        }
        if unsupported {
            return Ok(Next::Backoff);
        }
        let unacked = self.unacked()?;
        if st.blocked_kind.is_some() {
            return Ok(if unacked > 0 {
                Next::Again
            } else {
                Next::Blocked
            });
        }
        if pr.stopped {
            return Ok(Next::Again);
        }
        match ok.digest {
            None => return Ok(Next::Again),
            Some(d) => {
                self.complete_head = Some(ok.head);
                if self.confirmed_digest()? != d {
                    return Ok(Next::Repair);
                }
            }
        }
        Ok(if unacked > 0 { Next::Again } else { Next::Done })
    }

    /// Applies pulled events to the confirmed state, in `seq` order (§8.5).
    fn apply_pulled(
        &self,
        tx: &Connection,
        st: &mut SyncState,
        events: &[PulledEvent],
        now: i64,
    ) -> Result<PullResult> {
        let hooks = &self.hooks;
        let ct = self.ct();
        let mut pr = PullResult::default();
        for pe in events {
            if pe.seq <= st.cursor {
                continue;
            }
            let own = outbox_row(tx, &pe.id)?;
            let bytes = match &pe.bytes {
                Some(b) => {
                    if blake3_hash(b) != pe.body_hash {
                        return Err(Error::Invalid(
                            "pulled event does not match its hash".into(),
                        ));
                    }
                    if let Some(r) = &own
                        && r.body_hash != pe.body_hash
                        && r.acked_at.is_none()
                    {
                        pr.clash = Some(pe.id.device);
                    }
                    b.clone()
                }
                None => match &own {
                    Some(r) if r.body_hash == pe.body_hash => r.bytes.clone(),
                    Some(r) => {
                        // The server has a different event under this ID.
                        st.need_bodies = true;
                        pr.stopped = true;
                        if r.acked_at.is_none() {
                            pr.clash = Some(pe.id.device);
                        }
                        break;
                    }
                    None => {
                        st.need_bodies = true;
                        pr.stopped = true;
                        break;
                    }
                },
            };
            let env = Event::decode_envelope(&bytes)?;
            if !self.cfg.supported.contains(&(env.kind, env.kind_version)) {
                st.blocked_kind = Some(env.kind);
                pr.stopped = true;
                break;
            }
            let pending = pe.outcome.is_pending();
            let mut applied: Vec<(EventId, Vec<u8>, Option<Outcome>)> = Vec::new();
            if pending {
                let g = env
                    .group_id
                    .ok_or_else(|| Error::Invalid("pending event without group".into()))?;
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO c_pending(device_id, device_seq, group_id, seq, bytes, body_hash, outcome)
                     VALUES (?1,?2,?3,?4,?5,?6,?7)",
                )?
                .execute(params![
                    env.id.device.0.to_vec(),
                    env.id.seq as i64,
                    g.to_vec(),
                    pe.seq as i64,
                    bytes,
                    pe.body_hash.to_vec(),
                    pe.outcome.to_bytes()
                ])?;
            } else if let (Some(g), true) = (env.group_id, env.group_end) {
                // A group is identified by its group_id alone (§9.4: after a
                // clash, members can be under two device IDs).
                let members: Vec<(Vec<u8>, i64, i64, Vec<u8>)> = {
                    let mut q = tx.prepare_cached(
                        "SELECT device_id, device_seq, seq, bytes FROM c_pending WHERE group_id=?1 ORDER BY seq",
                    )?;
                    q.query_map(params![g.to_vec()], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?
                };
                for (dev, dseq, _, b) in &members {
                    let dev = DeviceId::from_slice(dev).ok_or_else(|| decode_err("device id"))?;
                    let id = EventId::new(dev, *dseq as u64);
                    let o = pe.outcome.member(env.id.device, &id).cloned();
                    applied.push((id, b.clone(), o));
                }
                applied.push((env.id, bytes.clone(), Some(pe.outcome.clone())));
                self.collect_touched(tx, &applied, &mut pr)?;
                let ms: Vec<(Seq, &[u8])> = members
                    .iter()
                    .map(|(_, _, s, b)| (*s as u64, b.as_slice()))
                    .collect();
                let mut c = SqliteState::new(tx, "c_", ct);
                let mut t = Tracked::new(&mut c, hooks, true, false);
                apply_group(&mut t, &ms, &bytes, &pe.outcome, pe.seq)?;
                t.finish()?;
                tx.prepare_cached("DELETE FROM c_pending WHERE group_id=?1")?
                    .execute(params![g.to_vec()])?;
            } else {
                applied.push((env.id, bytes.clone(), Some(pe.outcome.clone())));
                self.collect_touched(tx, &applied, &mut pr)?;
                let mut c = SqliteState::new(tx, "c_", ct);
                let mut t = Tracked::new(&mut c, hooks, true, false);
                apply_bytes(&mut t, &bytes, &pe.outcome, Version::Seq(pe.seq), pe.seq)?;
                t.finish()?;
            }
            st.cursor = pe.seq;
            st.cursor_hash = pe.body_hash;
            // An own event: it is stored (and maybe confirmed) now.
            if own.as_ref().is_some_and(|r| r.body_hash == pe.body_hash) {
                mark_acked(tx, &pe.id, pe.seq, &pe.outcome, now, st.epoch)?;
            }
            for (id, b, _) in &applied {
                if outbox_row(tx, id)?.is_some_and(|r| r.body_hash == blake3_hash(b)) {
                    set_confirmed(tx, id)?;
                }
            }
        }
        Ok(pr)
    }

    fn collect_touched(
        &self,
        tx: &Connection,
        evs: &[(EventId, Vec<u8>, Option<Outcome>)],
        pr: &mut PullResult,
    ) -> Result<()> {
        let ct = self.ct();
        let mut cs = SqliteState::new(tx, "c_", ct);
        let mut ls = SqliteState::new(tx, "l_", ct);
        for (_, b, o) in evs {
            let Ok(ev) = Event::decode(b) else { continue };
            if ev.kind() == Kind::CardRemap {
                pr.remap = true;
            }
            pr.touched.extend(touched_keys(
                &ev,
                o.as_ref(),
                &self.hooks,
                &mut [&mut cs, &mut ls],
            )?);
        }
        Ok(())
    }

    /// Marks acked outbox events at or before the cursor as confirmed: after
    /// a snapshot install, the server's answer to a re-sent event can name
    /// a `seq` that the snapshot already holds.
    fn confirm_by_cursor(&self, tx: &Connection, cursor: Seq, pr: &mut PullResult) -> Result<()> {
        let rows = outbox_rows(
            tx,
            "in_confirmed=0 AND seq IS NOT NULL AND seq <= ?1",
            &[&(cursor as i64)],
        )?;
        let mut evs = Vec::new();
        for r in rows {
            if r.outcome.as_ref().is_some_and(|o| o.is_pending()) {
                continue;
            }
            if let (Some(g), true) = (r.group_id, r.group_end) {
                for m in outbox_rows(tx, "group_id=?1 AND in_confirmed=0", &[&g.to_vec()])? {
                    set_confirmed(tx, &m.id)?;
                    evs.push((m.id, m.bytes, None));
                }
            }
            set_confirmed(tx, &r.id)?;
            evs.push((r.id, r.bytes, r.outcome));
        }
        self.collect_touched(tx, &evs, pr)
    }

    /// The confirmed-state digest (§9.1).
    pub fn confirmed_digest(&self) -> Result<Digest> {
        state_digest(&mut SqliteState::new(&self.conn, "c_", self.ct()))
    }

    pub fn bucket_digests(&self) -> Result<Vec<Digest>> {
        let mut c = SqliteState::new(&self.conn, "c_", self.ct());
        (0..=255u8).map(|b| c.bucket_digest(b)).collect()
    }

    /// Installs a snapshot (§11): replaces the confirmed state, sets the
    /// cursor to the snapshot `seq`, and applies the outbox on top again.
    pub fn install_snapshot(&mut self, info: &SnapshotInfo, bytes: &[u8]) -> Result<()> {
        if blake3_hash(bytes) != info.hash {
            return Err(Error::Invalid("snapshot hash".into()));
        }
        let ct = self.ct();
        let data = snapshot::parse(bytes, ct)?;
        if data.digest != info.digest || data.seq != info.seq || data.epoch != info.epoch {
            return Err(Error::Invalid(
                "snapshot does not match its description".into(),
            ));
        }
        let tx = self.conn.unchecked_transaction()?;
        for t in STATE_TABLES {
            tx.execute(&format!("DELETE FROM c_{t}"), [])?;
        }
        tx.execute("DELETE FROM c_pending", [])?;
        {
            let mut c = SqliteState::new(&tx, "c_", ct);
            let mut cards = BTreeSet::new();
            for b in &data.buckets {
                write_bucket(&mut c, ct, b)?;
                cards.extend(b.cards(ct));
            }
            recompute_cards(&mut c, &self.hooks, &cards)?;
        }
        for p in &data.pending {
            let env = Event::decode_envelope(&p.bytes)?;
            tx.execute(
                "INSERT INTO c_pending(device_id, device_seq, group_id, seq, bytes, body_hash, outcome) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    env.id.device.0.to_vec(),
                    env.id.seq as i64,
                    env.group_id.map(|g| g.to_vec()).unwrap_or_default(),
                    p.seq as i64,
                    p.bytes,
                    p.body_hash.to_vec(),
                    p.outcome.to_bytes()
                ],
            )?;
        }
        self.faults.check("device.snapshot.mid")?;
        let mut st = load_state(&tx)?;
        st.epoch = Some(info.epoch);
        st.cursor = info.seq;
        st.cursor_hash = info.cursor_hash;
        st.needs_snapshot = false;
        st.need_bodies = false;
        st.blocked_kind = None;
        save_state(&tx, &st)?;
        tx.execute("UPDATE outbox SET in_confirmed=0", [])?;
        let mut pr = PullResult::default();
        self.confirm_by_cursor(&tx, info.seq, &mut pr)?;
        rebuild_local(&tx, &self.hooks, None)?;
        self.faults.check("device.snapshot.before")?;
        tx.commit()?;
        self.complete_head = None;
        Ok(())
    }

    /// Downloads a snapshot in ranges (resuming a partial download) and
    /// installs it.
    pub fn fetch_snapshot(&mut self, t: &mut dyn Transport) -> Result<()> {
        let info = t.snapshot_info()?;
        let mut part = match self.snapshot_part.take() {
            Some((h, b)) if h == info.hash => b,
            _ => Vec::new(),
        };
        while (part.len() as u64) < info.size {
            let chunk = match t.snapshot_range(&info.hash, part.len() as u64, SNAPSHOT_CHUNK_BYTES)
            {
                Ok(c) => c,
                Err(e) => {
                    self.snapshot_part = Some((info.hash, part));
                    return Err(e);
                }
            };
            if chunk.is_empty() {
                return Err(Error::Invalid("empty snapshot range".into()));
            }
            part.extend_from_slice(&chunk);
        }
        self.install_snapshot(&info, &part)
    }

    /// §9.4: makes a new device ID, gives new IDs to the unacked events of
    /// the clashing device ID, and rewrites event ID references inside the
    /// outbox. If the
    /// clashing ID is the current one, the new ID becomes current. Returns
    /// the `(old, new)` pairs.
    pub fn reidentify(&mut self, clashing: DeviceId) -> Result<Vec<(EventId, EventId)>> {
        let now = self.env.now_ms();
        let mut rand = [0u8; 10];
        rand[..8].copy_from_slice(&self.env.random_u64().to_le_bytes());
        rand[8..].copy_from_slice(&self.env.random_u64().to_le_bytes()[..2]);
        let new_dev = DeviceId::new_v7(now, rand);
        let tx = self.conn.unchecked_transaction()?;
        let mut st = load_state(&tx)?;
        // Acked members of an incomplete group keep the old ID: the server
        // has them, and completes the group with the members that come
        // under the new ID (a group is identified by its group_id alone).
        let rows = outbox_rows(
            &tx,
            "acked_at IS NULL AND device_id=?1",
            &[&clashing.0.to_vec()],
        )?;
        let map: BTreeMap<EventId, EventId> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id, EventId::new(new_dev, i as u64 + 1)))
            .collect();
        let mut pairs = Vec::new();
        // References from every outbox event that is not stored yet.
        let mut others = outbox_rows(
            &tx,
            "acked_at IS NULL AND device_id!=?1",
            &[&clashing.0.to_vec()],
        )?;
        for r in &mut others {
            let mut ev = Event::decode(&r.bytes)?;
            let mut changed = false;
            for e in ev.body.event_refs_mut() {
                if let Some(n) = map.get(e) {
                    *e = *n;
                    changed = true;
                }
            }
            if changed {
                // Only possible for events that were never sent under their
                // ID, so encoding them again is safe.
                let bytes = ev.encode();
                tx.execute(
                    "UPDATE outbox SET bytes=?3, body_hash=?4 WHERE device_id=?1 AND device_seq=?2",
                    params![
                        r.id.device.0.to_vec(),
                        r.id.seq as i64,
                        bytes,
                        body_hash(&bytes).to_vec()
                    ],
                )?;
            }
        }
        for r in &rows {
            let mut ev = Event::decode(&r.bytes)?;
            let new_id = map[&r.id];
            ev.id = new_id;
            for e in ev.body.event_refs_mut() {
                if let Some(n) = map.get(e) {
                    *e = *n;
                }
            }
            let bytes = ev.encode();
            tx.execute(
                "DELETE FROM outbox WHERE device_id=?1 AND device_seq=?2",
                params![r.id.device.0.to_vec(), r.id.seq as i64],
            )?;
            tx.execute(
                "INSERT INTO outbox(device_id, device_seq, ord, bytes, body_hash, kind, group_id, group_end, in_confirmed)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0)",
                params![
                    new_id.device.0.to_vec(),
                    new_id.seq as i64,
                    r.ord,
                    bytes,
                    body_hash(&bytes).to_vec(),
                    r.kind,
                    r.group_id.map(|g| g.to_vec()),
                    r.group_end
                ],
            )?;
            tx.execute(
                "INSERT INTO reid_log(old_device, old_seq, new_device, new_seq, at) VALUES (?1,?2,?3,?4,?5)",
                params![r.id.device.0.to_vec(), r.id.seq as i64, new_id.device.0.to_vec(), new_id.seq as i64, now],
            )?;
            pairs.push((r.id, new_id));
        }
        if clashing == st.device_id {
            st.device_id = new_dev;
            st.next_device_seq = rows.len() as u64 + 1;
        }
        st.need_bodies = false;
        save_state(&tx, &st)?;
        self.faults.check("device.reid.mid")?;
        rebuild_local(&tx, &self.hooks, None)?;
        self.faults.check("device.reid.before")?;
        tx.commit()?;
        Ok(pairs)
    }

    /// Bucket repair (§9.1): gets the server's bucket digests, then the
    /// items of each bucket that differs, and replaces them in the confirmed
    /// state. Returns the report that was sent, or `None` if the server
    /// moved on (sync again first).
    pub fn repair(&mut self, t: &mut dyn Transport) -> Result<Option<RepairReport>> {
        let Some(head) = self.complete_head else {
            return Ok(None);
        };
        let st = self.state()?;
        let bd = t.bucket_digests()?;
        if Some(bd.epoch) != st.epoch || bd.head != head {
            return Ok(None);
        }
        let mine = self.bucket_digests()?;
        let diff: Vec<u8> = (0..=255u8)
            .filter(|b| mine[*b as usize] != bd.digests[*b as usize])
            .collect();
        if diff.is_empty() {
            return Ok(None);
        }
        let items = t.bucket_items(&diff)?;
        if items.head != head || Some(items.epoch) != st.epoch {
            return Ok(None);
        }
        let ct = self.ct();
        let tx = self.conn.unchecked_transaction()?;
        let mut keys = BTreeSet::new();
        {
            let mut c = SqliteState::new(&tx, "c_", ct);
            for b in &items.buckets {
                let before = c.bucket_contents(b.bucket)?;
                let mut cards = before.cards(ct);
                cards.extend(b.cards(ct));
                keys.extend(before.keys(ct));
                keys.extend(b.keys(ct));
                c.clear_bucket(b.bucket)?;
                write_bucket(&mut c, ct, b)?;
                recompute_cards(&mut c, &self.hooks, &cards)?;
            }
        }
        rebuild_local(&tx, &self.hooks, Some(keys))?;
        tx.commit()?;
        let report = RepairReport {
            device_id: st.device_id,
            head,
            buckets: diff,
        };
        t.report_repair(&report)?;
        Ok(Some(report))
    }

    /// Runs requests until the device is up to date, a backoff is needed,
    /// or [`MAX_ROUNDS`] is reached. Transport errors are returned; the
    /// caller retries with [`Backoff`](crate::wire::Backoff).
    pub fn sync(&mut self, t: &mut dyn Transport) -> Result<SyncReport> {
        let mut rep = SyncReport::default();
        for _ in 0..MAX_ROUNDS {
            if self.needs_snapshot()? {
                self.fetch_snapshot(t)?;
                rep.snapshots += 1;
                continue;
            }
            rep.rounds += 1;
            let req = self.build_request()?;
            let resp = t.sync(&req)?;
            match self.handle_response(resp)? {
                Next::Done => {
                    rep.done = true;
                    return Ok(rep);
                }
                Next::Again | Next::Snapshot => {}
                Next::Reidentify(d) => {
                    self.reidentify(d)?;
                    rep.reidentified += 1;
                }
                Next::Repair => {
                    if self.repair(t)?.is_some() {
                        rep.repairs += 1;
                    }
                }
                Next::Backoff => {
                    rep.backoff = true;
                    return Ok(rep);
                }
                Next::Blocked => {
                    rep.blocked = true;
                    return Ok(rep);
                }
            }
        }
        Ok(rep)
    }

    // ---- media (§10, device side) ----

    /// Sets the local status of a blob (application-defined codes, for
    /// example 0 = missing, 1 = present, 2 = upload pending).
    pub fn set_media(&mut self, sha: &Hash, status: u8) -> Result<()> {
        let now = self.env.now_ms();
        self.conn.execute(
            "INSERT OR REPLACE INTO media_local(sha256, status, last_used) VALUES (?1,?2,?3)",
            params![sha.to_vec(), status, now],
        )?;
        Ok(())
    }

    pub fn media(&self, sha: &Hash) -> Result<Option<(u8, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT status, last_used FROM media_local WHERE sha256=?1",
                params![sha.to_vec()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    // ---- checks for tests and the simulation (§14) ----

    pub fn confirmed_dump(&self) -> Result<StateDump> {
        dump(&mut SqliteState::new(&self.conn, "c_", self.ct()))
    }

    pub fn local_dump(&self) -> Result<StateDump> {
        dump(&mut SqliteState::new(&self.conn, "l_", self.ct()))
    }

    /// Invariant 3 of §14: the local view equals the confirmed state plus
    /// the unconfirmed outbox. Returns the first difference.
    pub fn check_local_view(&self) -> Result<Option<String>> {
        let ct = self.ct();
        let c = self.confirmed_dump()?;
        let mut m = MemState::from_dump(ct, &c)?;
        for ev in unconfirmed_events(&self.conn)? {
            apply_local(&mut m, &self.hooks, &ev)?;
        }
        let want = dump(&mut m)?.without_rejections();
        let have = self.local_dump()?;
        Ok(want
            .diff(&have)
            .map(|d| format!("local view differs from confirmed + outbox (left: expected): {d}")))
    }

    /// The stored bucket digests equal the digests recomputed from the
    /// confirmed items.
    pub fn check_digest(&self) -> Result<Option<String>> {
        let d = self.confirmed_dump()?;
        let want = d.digests(self.ct());
        let have = self.bucket_digests()?;
        for b in 0..256 {
            if want[b] != have[b] {
                return Ok(Some(format!(
                    "bucket {b}: stored digest {:?}, items give {:?}",
                    have[b], want[b]
                )));
            }
        }
        Ok(None)
    }

    /// Pending group members held in the confirmed layer.
    pub fn pending_ids(&self) -> Result<Vec<EventId>> {
        let mut st = self.conn.prepare(
            "SELECT device_id, device_seq FROM c_pending ORDER BY device_id, device_seq",
        )?;
        let rows = st.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            let (d, s) = r?;
            out.push(EventId::new(
                DeviceId::from_slice(&d).ok_or_else(|| decode_err("device id"))?,
                s as u64,
            ));
        }
        Ok(out)
    }
}

/// Callers build every body of a commit from the state before it. A body
/// that names a record (or field) that an earlier body of the same commit
/// changed gets that earlier event as its base, so a commit never
/// conflicts with itself, for example an edit followed by a delete.
fn chain_bases(
    bodies: &mut [Body],
    device: DeviceId,
    first_seq: u64,
    type_field: impl Fn(RecordType) -> Option<FieldId>,
) {
    use std::collections::HashMap;
    let mut rec: HashMap<RecordKey, EventId> = HashMap::new();
    let mut field: HashMap<(RecordKey, FieldId), EventId> = HashMap::new();
    for (i, body) in bodies.iter_mut().enumerate() {
        let id = EventId::new(device, first_seq + i as u64);
        match body {
            Body::RecordCreate { key, fields, .. } => {
                for (f, _) in fields.iter() {
                    field.insert((key.clone(), *f), id);
                }
                rec.insert(key.clone(), id);
            }
            Body::RecordEdit {
                key,
                type_base,
                fields,
            } => {
                if let Some(tb) = type_base
                    && let Some(tf) = type_field(key.rtype)
                    && let Some(e) = field.get(&(key.clone(), tf))
                {
                    *tb = Version::Event(*e);
                }
                for c in fields.iter_mut() {
                    if let Some(e) = field.get(&(key.clone(), c.field)) {
                        c.base = Version::Event(*e);
                    }
                    field.insert((key.clone(), c.field), id);
                }
                rec.insert(key.clone(), id);
            }
            Body::RecordDelete { key, base }
            | Body::RecordArchive { key, base }
            | Body::RecordRestore { key, base } => {
                if let Some(e) = rec.get(key) {
                    *base = Version::Event(*e);
                }
                rec.insert(key.clone(), id);
            }
            Body::TagsChange { key, .. } => {
                rec.insert(key.clone(), id);
            }
            _ => {}
        }
    }
}

/// Opens an in-memory database from a file copy made by
/// [`Device::export_db`].
pub fn import_db(bytes: &[u8]) -> Result<Connection> {
    let mut c = Connection::open_in_memory()?;
    c.deserialize_read_exact(rusqlite::MAIN_DB, bytes, bytes.len(), false)?;
    Ok(c)
}
