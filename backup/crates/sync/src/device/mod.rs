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

mod job;
mod local;
mod outbox;
mod pull;
mod recovery;

pub use job::{SyncCall, SyncJob, SyncReply};
pub use outbox::OutboxRow;

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result, decode_err};
use crate::event::Kind;
use crate::fault::Faults;
use crate::hooks::Hooks;
use crate::outcome::ConflictView;
use crate::protocol::{
    BucketDigests, BucketItems, RepairReport, SnapshotInfo, SyncRequest, SyncResponse,
};
use crate::record::Rejection;
use crate::types::{DeviceId, Epoch, Hash, RecordType, Seq};
use pull::InFlight;
use sqlite::create_state_tables;

/// A device deletes an acked outbox row only 30 days after the ack (§9.3).
pub const OUTBOX_RETENTION_MS: i64 = 30 * 24 * 3600 * 1000;
/// Snapshot download range size.
pub const SNAPSHOT_CHUNK_BYTES: u64 = 256 * 1024;
/// Maximum iterations (a sync request or a snapshot install) of one
/// [`SyncJob`].
pub const MAX_ROUNDS: usize = 64;

const SCHEMA_VERSION: i64 = 1;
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
    /// Run the validator hook on each committed event against the local
    /// view, so a commit the shared core calls invalid fails at once. Off
    /// by default (the simulation and protocol tests send such events on
    /// purpose); the core turns it on.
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
    /// The digests differ: run [`Device::repair`] (a [`SyncJob`] does).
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

/// A write transaction that takes the write lock at once (`BEGIN
/// IMMEDIATE`). A deferred one reads first; when another connection (the
/// app's other connection, another process) commits before its first
/// write, SQLite fails that write with "database is locked" at once,
/// without the busy timeout. Rolled back on drop unless committed.
fn write_tx(c: &Connection) -> Result<rusqlite::Transaction<'_>> {
    Ok(rusqlite::Transaction::new_unchecked(
        c,
        rusqlite::TransactionBehavior::Immediate,
    )?)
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
-- Only the unconfirmed rows: confirming a row then changes one index
-- page, not two.
DROP INDEX IF EXISTS outbox_unconfirmed;
CREATE INDEX IF NOT EXISTS outbox_pending ON outbox(ord) WHERE in_confirmed=0;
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
}

/// Opens an in-memory database from a file copy made by
/// [`Device::export_db`].
pub fn import_db(bytes: &[u8]) -> Result<Connection> {
    let mut c = Connection::open_in_memory()?;
    c.deserialize_read_exact(rusqlite::MAIN_DB, bytes, bytes.len(), false)?;
    Ok(c)
}
