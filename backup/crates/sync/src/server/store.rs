//! Server storage (§13): one trait for a transaction on one account.
//!
//! The trait is synchronous. A Postgres implementation runs each sync
//! request in a blocking task (`tokio::task::spawn_blocking`) with the
//! blocking `postgres` client, or drives an async client with `block_on` on
//! that thread. A sync request is one transaction that holds the account
//! lock anyway, so a blocking thread per request costs nothing extra.
//!
//! # Intended Postgres schema
//!
//! ```sql
//! CREATE TABLE accounts (
//!   account_id   text PRIMARY KEY,
//!   epoch        bytea,              -- epoch at which head_seq was last adjusted
//!   head_seq     bigint NOT NULL DEFAULT 0,
//!   log_horizon  bigint NOT NULL DEFAULT 0,
//!   event_count  bigint NOT NULL DEFAULT 0,
//!   jumps        bytea NOT NULL      -- CBOR [[seq, epoch]]: head jumps of §9.2
//! );
//! CREATE TABLE devices (
//!   account_id text, device_id bytea, high_seq bigint NOT NULL,
//!   push_token text, last_seen bigint,
//!   PRIMARY KEY (account_id, device_id));
//! CREATE TABLE events (
//!   account_id text, seq bigint, device_id bytea, device_seq bigint,
//!   kind smallint, kind_version smallint, body bytea,  -- NULL after pruning
//!   body_hash bytea NOT NULL, outcome bytea NOT NULL,   -- CBOR outcome
//!   pending boolean NOT NULL, group_id bytea, group_end boolean NOT NULL,
//!   device_time bigint, server_time bigint,
//!   PRIMARY KEY (account_id, seq),
//!   UNIQUE (account_id, device_id, device_seq));
//! CREATE INDEX ON events (account_id, device_id, group_id) WHERE group_id IS NOT NULL;
//! CREATE TABLE records (account_id text, rtype int, id bytea, bucket smallint,
//!   status smallint, ver bigint, ver_ev bytea, last_ev bytea,
//!   PRIMARY KEY (account_id, rtype, id));
//! CREATE INDEX ON records (account_id, bucket);
//! CREATE TABLE fields (account_id text, rtype int, id bytea, field bigint,
//!   value bytea, ver bigint, ver_ev bytea, last_ev bytea,
//!   PRIMARY KEY (account_id, rtype, id, field));
//! CREATE TABLE tags (account_id text, rtype int, id bytea, tag text,
//!   PRIMARY KEY (account_id, rtype, id, tag));
//! CREATE TABLE card_events (account_id text, event_id bytea, card bytea,
//!   bucket smallint, seq bigint, kind smallint, time bigint, grade smallint,
//!   duration bigint, state_before bytea, state bytea, live boolean,
//!   PRIMARY KEY (account_id, event_id));
//! CREATE INDEX ON card_events (account_id, card);
//! CREATE TABLE remaps (account_id text, old bytea, new bytea, bucket smallint, seq bigint,
//!   PRIMARY KEY (account_id, old));
//! CREATE TABLE card_state (account_id text, card bytea, bucket smallint,
//!   schedule bytea, memory bytea, answered boolean, PRIMARY KEY (account_id, card));
//! CREATE TABLE rejections (account_id text, event_id bytea, bucket smallint,
//!   seq bigint, kind smallint, reason text, PRIMARY KEY (account_id, event_id));
//! CREATE TABLE digest_buckets (account_id text, bucket smallint, digest bytea,
//!   PRIMARY KEY (account_id, bucket));
//! CREATE TABLE media_blobs (sha256 bytea PRIMARY KEY, size bigint,
//!   ref_count bigint NOT NULL, zero_since bigint);
//! CREATE TABLE media_uploads (account_id text, staging_key text, sha256 bytea,
//!   size bigint, created_at bigint, multipart_id text,
//!   PRIMARY KEY (account_id, staging_key));
//! ```
//!
//! Tombstones and conflicts are rows of `records` (status 2, and record type
//! `0xFFFF`).
//!
//! # Method to SQL
//!
//! | Method | SQL |
//! |---|---|
//! | [`ServerStore::begin`] (write) | `BEGIN; INSERT INTO accounts … ON CONFLICT DO NOTHING; SELECT … FROM accounts WHERE account_id = $1 FOR UPDATE` |
//! | [`ServerStore::begin`] (read) | `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY` |
//! | [`ServerStore::current_epoch`] | `SELECT system_identifier FROM pg_control_system()` and `SELECT timeline_id FROM pg_control_checkpoint()` |
//! | [`ServerTx::event_by_id`] | `SELECT … FROM events WHERE account_id=$1 AND device_id=$2 AND device_seq=$3` |
//! | [`ServerTx::events_after`] | `SELECT … FROM events WHERE account_id=$1 AND seq > $2 ORDER BY seq LIMIT n` |
//! | [`ServerTx::group_members`] | `SELECT … FROM events WHERE account_id=$1 AND group_id=$2 AND pending AND NOT EXISTS (… group_end) ORDER BY seq` |
//! | [`ServerTx::group_ended`] | `SELECT EXISTS (SELECT 1 FROM events WHERE account_id=$1 AND group_id=$2 AND group_end)` |
//! | [`ServerTx::savepoint`] | `SAVEPOINT grp` / `ROLLBACK TO SAVEPOINT grp` / `RELEASE SAVEPOINT grp` |
//! | [`ServerTx::adjust_media_ref`] | `INSERT INTO media_blobs … ON CONFLICT (sha256) DO UPDATE SET ref_count = media_blobs.ref_count + $2, zero_since = CASE WHEN … = 0 THEN $3 ELSE NULL END` |
//! | `StateStore` methods | one row operation each on `records`/`fields`/`tags`/`card_events`/… |

use std::sync::Arc;

use crate::error::Result;
use crate::outcome::Outcome;
use crate::state::StateStore;
use crate::types::{AccountId, DeviceId, Epoch, EventId, GroupId, Hash, Seq};

/// A row of `accounts`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct AccountRow {
    /// The epoch at which `head_seq` was last adjusted. `None` for an
    /// account that has never been written.
    pub epoch: Option<Epoch>,
    pub head_seq: Seq,
    /// Events at or before this `seq` may have lost their body to log
    /// retention (§11). A device with an older cursor needs a snapshot.
    pub log_horizon: Seq,
    pub event_count: u64,
    /// `(seq, epoch)` of each head jump (§9.2). A cursor may stand on a jump.
    pub jumps: Vec<(Seq, Epoch)>,
}

/// A row of `devices`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DeviceRow {
    pub device_id: DeviceId,
    /// Highest `device_seq` stored for this device.
    pub high_seq: u64,
    pub last_seen: i64,
    pub push_token: Option<String>,
}

/// A row of `events`.
#[derive(Clone, PartialEq, Debug)]
pub struct StoredEvent {
    pub seq: Seq,
    pub id: EventId,
    pub kind: u16,
    pub kind_version: u8,
    pub group_id: Option<GroupId>,
    pub group_end: bool,
    pub device_time: i64,
    pub server_time: i64,
    pub body_hash: Hash,
    /// The exact bytes that the device sent. `None` after log pruning.
    pub bytes: Option<Arc<[u8]>>,
    pub outcome: Outcome,
}

impl StoredEvent {
    /// About the bytes the event takes in a response: its body, its
    /// outcome (a group's last event lists every member), and the fixed
    /// fields. Responses stop at 1 MiB by this size (§8.6).
    pub fn size(&self) -> usize {
        64 + self.bytes.as_ref().map_or(0, |b| b.len()) + self.outcome.to_bytes().len()
    }
}

/// Storage of all accounts.
pub trait ServerStore {
    type Tx<'a>: ServerTx
    where
        Self: 'a;

    /// The current epoch of the database (§9.2).
    fn current_epoch(&mut self) -> Result<Epoch>;

    /// Opens a transaction on one account. A write transaction takes the
    /// account lock (`SELECT … FOR UPDATE`) and creates the account row if
    /// needed. A read transaction is `REPEATABLE READ READ ONLY`.
    fn begin(&mut self, account: &AccountId, write: bool) -> Result<Self::Tx<'_>>;
}

/// One transaction on one account. The replica state methods come from
/// [`StateStore`]. Dropping the transaction without [`ServerTx::commit`]
/// rolls it back.
pub trait ServerTx: StateStore {
    fn account(&mut self) -> Result<AccountRow>;
    fn put_account(&mut self, row: &AccountRow) -> Result<()>;
    fn device(&mut self, id: &DeviceId) -> Result<Option<DeviceRow>>;
    fn put_device(&mut self, row: &DeviceRow) -> Result<()>;
    fn event_by_id(&mut self, id: &EventId) -> Result<Option<StoredEvent>>;
    fn event_at(&mut self, seq: Seq) -> Result<Option<StoredEvent>>;
    /// Events after `after` in `seq` order, up to `max_bytes` of
    /// [`StoredEvent::size`] (at least one event if there is one). The
    /// flag is true when more events follow.
    fn events_after(&mut self, after: Seq, max_bytes: usize) -> Result<(Vec<StoredEvent>, bool)>;
    /// The pending members of an open group, by `seq`. A group is
    /// identified by its `group_id` alone: after a device ID clash (§9.4)
    /// its members can be under two device IDs. Empty if the group's last
    /// event is stored.
    fn group_members(&mut self, group: &GroupId) -> Result<Vec<StoredEvent>>;
    /// True when the group's last event is stored.
    fn group_ended(&mut self, group: &GroupId) -> Result<bool>;
    /// All pending members of all open groups, by `seq`.
    fn open_group_members(&mut self) -> Result<Vec<StoredEvent>>;
    fn insert_event(&mut self, ev: &StoredEvent) -> Result<()>;
    /// Drops the body of an event (log retention, §11).
    fn drop_body(&mut self, seq: Seq) -> Result<()>;
    /// Changes a media reference count in `media_blobs` (§10).
    fn adjust_media_ref(&mut self, sha: &Hash, delta: i64, now: i64) -> Result<()>;
    fn savepoint(&mut self) -> Result<()>;
    fn rollback_to_savepoint(&mut self) -> Result<()>;
    fn release_savepoint(&mut self) -> Result<()>;
    fn commit(self) -> Result<()>;
}
