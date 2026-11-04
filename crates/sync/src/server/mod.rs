//! Server sync logic (§8.3, §9, §11) over a [`ServerStore`].
//!
//! The HTTP layer (axum) calls [`Server::handle_sync`] for `POST /v1/sync`
//! and for each WebSocket message, and maps [`ServerError`] to a status.

pub mod live;
pub mod mem;
pub mod store;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

pub use live::LiveHub;
pub use mem::MemServerStore;
pub use store::{AccountRow, DeviceRow, ServerStore, ServerTx, StoredEvent};

use crate::check::decide;
use crate::digest::Digest;
use crate::error::Error;
use crate::event::{Body, Envelope, Event, Kind, MAX_EVENT_BYTES, body_hash};
use crate::fault::Faults;
use crate::hooks::Hooks;
use crate::outcome::{GroupOutcome, Outcome};
use crate::protocol::{
    BucketDigests, BucketItems, EventResult, PROTOCOL_VERSION, PulledEvent, RepairReport,
    ResetInfo, ResetReason, SnapshotInfo, SyncOk, SyncRequest, SyncResponse,
};
use crate::record::Rejection;
use crate::replica::apply_bytes;
use crate::snapshot::{self, PendingEvent, SnapshotData};
use crate::state::{StateStore, Tracked, record_media_refs, state_digest};
use crate::types::{
    AccountId, DeviceId, EPOCH_HEAD_JUMP, Epoch, EventId, GroupId, Hash, Seq, Version, blake3_hash,
};
use crate::wire::{MAX_BATCH_BYTES, MAX_BATCH_EVENTS, MAX_RETIRED_IDS};

/// Log retention for events that are not kept for the life of the account
/// (§11).
pub const LOG_RETENTION_MS: i64 = 90 * 24 * 3600 * 1000;

/// A token bucket per account (§9.7): an account may send `burst`
/// requests at once, then `per_second`.
#[derive(Debug)]
pub struct RateLimiter {
    per_second: f64,
    burst: f64,
    /// `(tokens, last refill in ms)` per account.
    buckets: Mutex<HashMap<AccountId, (f64, i64)>>,
}

impl RateLimiter {
    /// Above this many accounts, the buckets that are full again (they
    /// hold no state) are dropped.
    const MAX_ACCOUNTS: usize = 100_000;

    /// A rate of 0 turns the limit off.
    pub fn new(per_second: f64, burst: f64) -> RateLimiter {
        RateLimiter {
            per_second,
            burst: burst.max(1.0),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Takes one token of the account at `now` (ms), or says when the
    /// next one is there.
    pub fn check(&self, account: &AccountId, now: i64) -> SResult<()> {
        if self.per_second <= 0.0 {
            return Ok(());
        }
        let refill = |tokens: f64, last: i64| {
            (tokens + (now - last).max(0) as f64 / 1000.0 * self.per_second).min(self.burst)
        };
        let mut b = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if b.len() >= Self::MAX_ACCOUNTS {
            b.retain(|_, (t, at)| refill(*t, *at) < self.burst);
        }
        let (tokens, last) = b.entry(account.clone()).or_insert((self.burst, now));
        *tokens = refill(*tokens, *last);
        *last = now;
        if *tokens < 1.0 {
            let wait = ((1.0 - *tokens) / self.per_second * 1000.0).ceil() as u64;
            return Err(ServerError::TooManyRequests {
                retry_after_ms: wait,
            });
        }
        *tokens -= 1.0;
        Ok(())
    }

    fn clear(&self) {
        self.buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Kinds and kind versions that this server knows (§9.6).
    pub supported: BTreeSet<(u16, u8)>,
    /// A device with cursor 0 gets `snapshot_required` when the account has
    /// at least this many events (0: never).
    pub snapshot_min_events: u64,
    /// A cached snapshot is reused until the account has this many newer
    /// events.
    pub snapshot_reuse_events: u64,
    pub log_retention_ms: i64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            supported: Kind::ALL
                .iter()
                .map(|k| (*k as u16, k.current_version()))
                .collect(),
            snapshot_min_events: 1000,
            snapshot_reuse_events: 1000,
            log_retention_ms: LOG_RETENTION_MS,
        }
    }
}

/// Request-level errors, with their HTTP status.
#[derive(Debug)]
pub enum ServerError {
    /// HTTP 426: the client protocol is too old (§9.6).
    UpgradeRequired,
    /// HTTP 429 with `Retry-After` (§9.7).
    TooManyRequests { retry_after_ms: u64 },
    /// HTTP 413.
    PayloadTooLarge,
    /// HTTP 400.
    BadRequest(String),
    /// HTTP 404.
    NotFound,
    /// HTTP 500. Includes injected crashes.
    Internal(Error),
}

impl ServerError {
    pub fn http_status(&self) -> u16 {
        match self {
            ServerError::UpgradeRequired => 426,
            ServerError::TooManyRequests { .. } => 429,
            ServerError::PayloadTooLarge => 413,
            ServerError::BadRequest(_) => 400,
            ServerError::NotFound => 404,
            ServerError::Internal(_) => 500,
        }
    }
}

impl From<Error> for ServerError {
    fn from(e: Error) -> Self {
        ServerError::Internal(e)
    }
}

impl From<rusqlite::Error> for ServerError {
    fn from(e: rusqlite::Error) -> Self {
        ServerError::Internal(Error::Sqlite(e))
    }
}

type SResult<T> = std::result::Result<T, ServerError>;

/// The events of a server write with their outcomes ([`Server::write`]).
pub type Written = Vec<(EventId, Outcome)>;

/// The longest record or card ID that the server stores. Postgres cannot
/// index a key of more than about 2.7 KB, and a tag (up to
/// [`MAX_TAG_BYTES`](crate::check::MAX_TAG_BYTES)) shares an index entry
/// with its record ID. Without the limit, an event with a longer ID failed
/// its insert, and every retry of the device's batch failed with it.
pub const MAX_ID_BYTES: usize = 1024;

/// [`decide`], after the server's own limit: an event that names a record
/// or card ID longer than [`MAX_ID_BYTES`] is rejected (§9.5), a review
/// too, because the server cannot store it.
fn decide_stored(
    tx: &mut impl ServerTx,
    hooks: &Hooks,
    ev: &Event,
    size: usize,
    server_time: i64,
    allowed: &BTreeSet<DeviceId>,
) -> crate::Result<Outcome> {
    let long = |id: &crate::types::RecordId| id.as_bytes().len() > MAX_ID_BYTES;
    let too_long = match &ev.body {
        Body::Review { card, .. } | Body::ScheduleSet { card, .. } => long(card),
        Body::CardRemap { old, new } => long(old) || long(new),
        Body::ReviewHistoryDelete { cards } => cards.iter().any(long),
        Body::RecordCreate { key, .. }
        | Body::RecordEdit { key, .. }
        | Body::RecordDelete { key, .. }
        | Body::RecordArchive { key, .. }
        | Body::RecordRestore { key, .. }
        | Body::TagsChange { key, .. } => long(&key.id),
        Body::ConflictResolve { conflict, .. } => long(conflict),
        Body::FsrsParamsSet { preset, .. } => long(preset),
        Body::ReviewUndo { .. } => false,
    };
    if too_long {
        return Ok(Outcome::rejected(format!(
            "an ID is longer than {MAX_ID_BYTES} bytes"
        )));
    }
    decide(tx, hooks, ev, size, server_time, allowed)
}

/// The reserved device ID of the server for an account (§3).
pub fn server_device_id(account: &AccountId) -> DeviceId {
    let h = blake3_hash(format!("inza-server-device:{}", account.0).as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h[..16]);
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    DeviceId(b)
}

/// The cursor hash of a head jump (§9.2), where no event exists.
pub fn jump_hash(epoch: &Epoch, seq: Seq) -> Hash {
    let mut h = blake3::Hasher::new();
    h.update(b"inza-sync-jump");
    h.update(&epoch.0);
    h.update(&seq.to_be_bytes());
    *h.finalize().as_bytes()
}

/// The hash that a device must send as `cursor_hash` for `seq`.
fn point_hash(tx: &mut impl ServerTx, row: &AccountRow, seq: Seq) -> crate::Result<Option<Hash>> {
    if seq == 0 {
        return Ok(Some([0; 32]));
    }
    if let Some(e) = tx.event_at(seq)? {
        return Ok(Some(e.body_hash));
    }
    Ok(row
        .jumps
        .iter()
        .find(|(s, _)| *s == seq)
        .map(|(s, e)| jump_hash(e, *s)))
}

/// The confirmed state of an account at its head, as a snapshot holds it
/// (§11), with the blobs that it references. `epoch`: the database epoch,
/// for an account that has no row yet.
pub fn snapshot_data(
    tx: &mut impl ServerTx,
    hooks: &Hooks,
    epoch: Epoch,
) -> crate::Result<(SnapshotData, BTreeSet<Hash>)> {
    let row = tx.account()?;
    let seq = row.head_seq;
    let cursor_hash = point_hash(tx, &row, seq)?
        .ok_or_else(|| Error::Storage(format!("no event and no jump at head {seq}")))?;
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
            Ok(PendingEvent {
                seq: e.seq,
                id: e.id,
                body_hash: e.body_hash,
                bytes: e
                    .bytes
                    .ok_or_else(|| Error::Storage("pending group member without body".into()))?
                    .to_vec(),
                outcome: e.outcome,
            })
        })
        .collect::<crate::Result<Vec<_>>>()?;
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

/// Moves the head up by 2^40 at the first write on a new epoch (§9.2).
fn ensure_epoch(tx: &mut impl ServerTx, epoch: Epoch) -> SResult<AccountRow> {
    let mut row = tx.account()?;
    if row.epoch != Some(epoch) {
        if row.epoch.is_some() {
            row.head_seq += EPOCH_HEAD_JUMP;
            row.jumps.push((row.head_seq, epoch));
        }
        row.epoch = Some(epoch);
        tx.put_account(&row)?;
    }
    Ok(row)
}

fn apply_tracked(
    hooks: &Hooks,
    tx: &mut impl ServerTx,
    now: i64,
    f: impl FnOnce(&mut Tracked<'_>) -> crate::Result<()>,
) -> SResult<()> {
    let media = {
        let mut t = Tracked::new(tx, hooks, true, true);
        f(&mut t)?;
        t.finish()?
    };
    for (h, d) in media {
        tx.adjust_media_ref(&h, d, now)?;
    }
    Ok(())
}

/// Completes a group: decides and applies every member, then the last
/// event. If any member is rejected, the whole group is rejected (§5.3),
/// except its reviews: a review is never rejected (§9.5) and changes no
/// deck, so it applies on its own.
///
/// A group is identified by its `group_id` alone (see
/// [`GroupOutcome`](crate::outcome::GroupOutcome)). Every member must be
/// under a device ID in `allowed`: the IDs that the requester holds now or
/// held before (§9.4). Else the whole group is rejected, so no device can
/// complete or change a group of another device.
#[allow(clippy::too_many_arguments)]
fn complete_group(
    hooks: &Hooks,
    tx: &mut impl ServerTx,
    env: &Envelope,
    group: &GroupId,
    bytes: &[u8],
    seq: Seq,
    allowed: &BTreeSet<DeviceId>,
    now: i64,
) -> SResult<Outcome> {
    let members = tx.group_members(group)?;
    // Each member with its own server time: the clock guard (§7) compares
    // a member's device time with the time the server stored it, not with
    // the time its group completes. The last event comes last.
    let mut all: Vec<Member> = Vec::with_capacity(members.len() + 1);
    for m in &members {
        let b = m.bytes.clone().ok_or_else(|| {
            ServerError::Internal(Error::Storage("pending member without body".into()))
        })?;
        all.push((m.seq, b, m.server_time));
    }
    all.push((seq, Arc::from(bytes), now));
    let foreign = members.iter().find(|m| !allowed.contains(&m.id.device));
    tx.savepoint()?;
    let applied = match foreign {
        Some(m) => Err(format!(
            "group member {:?} is under a device ID that the sender does not hold",
            m.id
        )),
        None => apply_members(hooks, tx, &all, seq, allowed, now)?,
    };
    let mut outs = match applied {
        Ok(outs) => {
            tx.release_savepoint()?;
            outs
        }
        Err(reason) => {
            tx.rollback_to_savepoint()?;
            reject_members(hooks, tx, &all, &reason, seq, allowed, now)?
        }
    };
    let (_, mut end) = outs.pop().expect("the last event is a member");
    end.group = outs
        .into_iter()
        .map(|(id, o)| GroupOutcome::new(id.device, env.id.device, id.seq, o))
        .collect();
    Ok(end)
}

/// A member of a group: its `seq`, its bytes, and the server time when it
/// was stored.
type Member = (Seq, Arc<[u8]>, i64);

/// Decides and applies every member of a complete group, in order, at the
/// version `seq` of its last event. `Err(reason)` at the first member that
/// does not decode or is rejected; the caller rolls back what applied.
/// `allowed`: the requester's device IDs (§9.4).
fn apply_members(
    hooks: &Hooks,
    tx: &mut impl ServerTx,
    all: &[Member],
    seq: Seq,
    allowed: &BTreeSet<DeviceId>,
    now: i64,
) -> SResult<Result<Vec<(EventId, Outcome)>, String>> {
    let mut outs = Vec::with_capacity(all.len());
    for (mseq, b, stored) in all {
        let ev = match Event::decode(b) {
            Ok(ev) => ev,
            Err(e) => return Ok(Err(format!("malformed group member: {e}"))),
        };
        let out = decide_stored(tx, hooks, &ev, b.len(), *stored, allowed)?;
        if let Some(r) = out.rejection() {
            return Ok(Err(format!("group member {} rejected: {r}", ev.id.seq)));
        }
        apply_tracked(hooks, tx, now, |t| {
            crate::state::apply_event(t, &ev, &out, Version::Seq(seq), *mseq)
        })?;
        outs.push((ev.id, out));
    }
    Ok(Ok(outs))
}

/// Rejects every member of a group for `reason` (§5.3), except its
/// reviews: a review is never rejected (§9.5) and changes no deck, so it
/// applies on its own.
fn reject_members(
    hooks: &Hooks,
    tx: &mut impl ServerTx,
    all: &[Member],
    reason: &str,
    seq: Seq,
    allowed: &BTreeSet<DeviceId>,
    now: i64,
) -> SResult<Vec<(EventId, Outcome)>> {
    let mut outs = Vec::with_capacity(all.len());
    for (mseq, b, stored) in all {
        if let Some(ev) = Event::decode(b).ok().filter(|ev| ev.kind() == Kind::Review) {
            let out = decide_stored(tx, hooks, &ev, b.len(), *stored, allowed)?;
            apply_tracked(hooks, tx, now, |t| {
                crate::state::apply_event(t, &ev, &out, Version::Seq(seq), *mseq)
            })?;
            outs.push((ev.id, out));
            continue;
        }
        let env = Event::decode_envelope(b)?;
        apply_tracked(hooks, tx, now, |t| {
            t.add_rejection(&Rejection {
                event: env.id,
                seq: *mseq,
                kind: env.kind,
                reason: reason.to_string(),
            })
        })?;
        outs.push((env.id, Outcome::rejected(reason)));
    }
    Ok(outs)
}

/// Processes one new event with the next `seq` (§8.3 step 4, last case).
#[allow(clippy::too_many_arguments)]
fn process_one(
    hooks: &Hooks,
    tx: &mut impl ServerTx,
    env: &Envelope,
    bytes: &[u8],
    hash: Hash,
    seq: Seq,
    allowed: &BTreeSet<DeviceId>,
    now: i64,
) -> SResult<Outcome> {
    let ended = match env.group_id {
        Some(g) => tx.group_ended(&g)?,
        None => false,
    };
    let review = env.kind == Kind::Review as u16;
    let outcome = match (env.group_id, env.group_end) {
        // A member of a group that is already complete can only come from a
        // copied database (§9.4). It is stored, so nothing is lost, but it
        // must not wait for an end that never comes. A review in it applies
        // on its own: a review is never rejected (§9.5).
        (Some(_), _) if ended && !review => {
            let out = Outcome::rejected("the group of this event is already complete");
            apply_tracked(hooks, tx, now, |t| {
                apply_bytes(t, bytes, &out, Version::Seq(seq), seq)
            })?;
            out
        }
        (Some(_), false) if !ended => Outcome::pending(),
        (Some(g), true) if !ended => complete_group(hooks, tx, env, &g, bytes, seq, allowed, now)?,
        _ => {
            let out = match Event::decode(bytes) {
                Err(e) => Outcome::rejected(format!("malformed event: {e}")),
                Ok(ev) => decide_stored(tx, hooks, &ev, bytes.len(), now, allowed)?,
            };
            apply_tracked(hooks, tx, now, |t| {
                apply_bytes(t, bytes, &out, Version::Seq(seq), seq)
            })?;
            out
        }
    };
    tx.insert_event(&StoredEvent {
        seq,
        id: env.id,
        kind: env.kind,
        kind_version: env.kind_version,
        group_id: env.group_id,
        group_end: env.group_end,
        device_time: env.device_time,
        server_time: now,
        body_hash: hash,
        bytes: Some(Arc::from(bytes)),
        outcome: outcome.clone(),
    })?;
    Ok(outcome)
}

/// §8.3 step 4 for a whole batch. `allowed` holds the device IDs that the
/// requester may push under: its own and its retired ones (§9.4).
fn process_batch(
    hooks: &Hooks,
    cfg: &ServerConfig,
    tx: &mut impl ServerTx,
    row: &mut AccountRow,
    batch: &[Vec<u8>],
    allowed: &BTreeSet<DeviceId>,
    now: i64,
) -> SResult<Vec<(EventId, EventResult)>> {
    let envs: Vec<Envelope> = batch
        .iter()
        .map(|b| {
            Event::decode_envelope(b)
                .map_err(|e| ServerError::BadRequest(format!("event envelope: {e}")))
        })
        .collect::<SResult<_>>()?;
    if let Some(e) = envs.iter().find(|e| !allowed.contains(&e.id.device)) {
        return Err(ServerError::BadRequest(format!(
            "event {:?} is not under the device ID of the request or one of its retired IDs",
            e.id
        )));
    }
    let mut results = Vec::with_capacity(batch.len());
    for (env, bytes) in envs.iter().zip(batch) {
        let hash = body_hash(bytes);
        if let Some(e) = tx.event_by_id(&env.id)? {
            if e.body_hash == hash {
                results.push((
                    env.id,
                    EventResult::Stored {
                        seq: e.seq,
                        outcome: e.outcome,
                    },
                ));
                continue;
            }
            results.push((env.id, EventResult::DeviceIdClash));
            break;
        }
        let mut dev = tx.device(&env.id.device)?.unwrap_or(DeviceRow {
            device_id: env.id.device,
            high_seq: 0,
            last_seen: now,
            push_token: None,
        });
        if env.id.seq != dev.high_seq + 1 {
            results.push((env.id, EventResult::Gap));
            break;
        }
        if !cfg.supported.contains(&(env.kind, env.kind_version)) {
            results.push((env.id, EventResult::Unsupported));
            break;
        }
        let seq = row.head_seq + 1;
        row.head_seq = seq;
        row.event_count += 1;
        let outcome = process_one(hooks, tx, env, bytes, hash, seq, allowed, now)?;
        dev.high_seq = env.id.seq;
        dev.last_seen = now;
        tx.put_device(&dev)?;
        results.push((env.id, EventResult::Stored { seq, outcome }));
    }
    Ok(results)
}

struct CachedSnapshot {
    info: SnapshotInfo,
    bytes: Arc<Vec<u8>>,
    refs: BTreeSet<Hash>,
}

/// The server sync logic.
pub struct Server<S: ServerStore> {
    pub store: S,
    pub hooks: Hooks,
    pub cfg: ServerConfig,
    /// Crash injection at the commit of a sync request.
    pub faults: Faults,
    /// Digest repairs that devices reported (§9.1). Each one is a bug.
    pub repairs: Vec<(AccountId, RepairReport)>,
    /// Off by default; the HTTP layer checks its own before it calls in.
    pub limiter: RateLimiter,
    snapshots: BTreeMap<AccountId, CachedSnapshot>,
}

impl<S: ServerStore> Server<S> {
    pub fn new(store: S, hooks: Hooks, cfg: ServerConfig) -> Server<S> {
        Server {
            store,
            hooks,
            cfg,
            faults: Faults::none(),
            repairs: Vec::new(),
            limiter: RateLimiter::new(0.0, 0.0),
            snapshots: BTreeMap::new(),
        }
    }

    /// `POST /v1/sync` and WebSocket messages (§8.3).
    pub fn handle_sync(
        &mut self,
        account: &AccountId,
        req: &SyncRequest,
        now: i64,
    ) -> SResult<SyncResponse> {
        if req.protocol < PROTOCOL_VERSION.saturating_sub(1) {
            return Err(ServerError::UpgradeRequired);
        }
        if req.protocol > PROTOCOL_VERSION {
            return Err(ServerError::BadRequest(format!(
                "unknown protocol {}",
                req.protocol
            )));
        }
        if req.batch.len() > MAX_BATCH_EVENTS || req.retired.len() > MAX_RETIRED_IDS {
            return Err(ServerError::PayloadTooLarge);
        }
        let server_device = server_device_id(account);
        if req.device_id == server_device || req.retired.contains(&server_device) {
            return Err(ServerError::BadRequest(
                "the server device ID is reserved for the server".into(),
            ));
        }
        let allowed: BTreeSet<DeviceId> = std::iter::once(req.device_id)
            .chain(req.retired.iter().copied())
            .collect();
        let size: usize = req.batch.iter().map(|b| b.len()).sum();
        if size > MAX_BATCH_BYTES && req.batch.len() > 1
            || req.batch.iter().any(|b| b.len() > MAX_BATCH_BYTES)
        {
            return Err(ServerError::PayloadTooLarge);
        }
        self.limiter.check(account, now)?;
        let epoch = self.store.current_epoch()?;
        let hooks = self.hooks.clone();
        let mut tx = self.store.begin(account, true)?;
        let mut row = ensure_epoch(&mut tx, epoch)?;
        let high = tx.device(&req.device_id)?.map_or(0, |d| d.high_seq);
        let reset = |reason| {
            SyncResponse::Reset(ResetInfo {
                epoch,
                device_high_seq: high,
                head: row.head_seq,
                reason,
            })
        };
        let early = if req.epoch.is_some_and(|e| e != epoch) {
            Some(reset(ResetReason::Epoch))
        } else if req.cursor > row.head_seq {
            Some(reset(ResetReason::CursorAhead))
        } else if point_hash(&mut tx, &row, req.cursor)? != Some(req.cursor_hash) {
            Some(reset(ResetReason::CursorHash))
        } else if req.cursor < row.log_horizon
            || (req.cursor == 0
                && self.cfg.snapshot_min_events > 0
                && row.event_count >= self.cfg.snapshot_min_events)
        {
            Some(SyncResponse::SnapshotRequired {
                epoch,
                head: row.head_seq,
            })
        } else {
            None
        };
        if let Some(r) = early {
            tx.commit()?;
            return Ok(r);
        }
        let results = process_batch(
            &hooks, &self.cfg, &mut tx, &mut row, &req.batch, &allowed, now,
        )?;
        tx.put_account(&row)?;
        let mut dev = tx.device(&req.device_id)?.unwrap_or(DeviceRow {
            device_id: req.device_id,
            high_seq: 0,
            last_seen: now,
            push_token: None,
        });
        dev.last_seen = now;
        tx.put_device(&dev)?;
        self.faults.check("server.before_commit")?;
        tx.commit()?;
        self.faults.check("server.after_commit")?;
        match self.read_events(
            account,
            epoch,
            req.device_id,
            &req.retired,
            req.cursor,
            req.full_bodies,
            results,
        )? {
            Some(ok) => Ok(SyncResponse::Ok(ok)),
            // A prune moved the horizon past the cursor after the check above
            // (another connection). The batch is stored; a retry gets the
            // same results after the snapshot.
            None => Ok(SyncResponse::SnapshotRequired {
                epoch,
                head: self.head(account)?,
            }),
        }
    }

    fn head(&mut self, account: &AccountId) -> SResult<Seq> {
        Ok(self.store.begin(account, false)?.account()?.head_seq)
    }

    /// §8.3 step 6: one read-only transaction for the events after the
    /// cursor and the digest. `None` when the cursor is older than the log
    /// horizon (§11): events after it may have lost their bodies, so the
    /// device needs a snapshot.
    #[allow(clippy::too_many_arguments)]
    fn read_events(
        &mut self,
        account: &AccountId,
        epoch: Epoch,
        device: DeviceId,
        retired: &[DeviceId],
        cursor: Seq,
        full_bodies: bool,
        results: Vec<(EventId, EventResult)>,
    ) -> SResult<Option<SyncOk>> {
        let mut tx = self.store.begin(account, false)?;
        let row = tx.account()?;
        if cursor < row.log_horizon {
            return Ok(None);
        }
        let (evs, more) = tx.events_after(cursor, MAX_BATCH_BYTES)?;
        let mut events = Vec::with_capacity(evs.len());
        for e in evs {
            let own = e.id.device == device && !full_bodies;
            let bytes = if own {
                None
            } else {
                Some(
                    e.bytes
                        .as_ref()
                        .ok_or_else(|| {
                            ServerError::Internal(Error::Storage("pulled a pruned event".into()))
                        })?
                        .to_vec(),
                )
            };
            events.push(PulledEvent {
                seq: e.seq,
                id: e.id,
                body_hash: e.body_hash,
                bytes,
                outcome: e.outcome,
            });
        }
        let digest = if more {
            None
        } else {
            Some(state_digest(&mut tx)?)
        };
        let device_high_seq = tx.device(&device)?.map_or(0, |d| d.high_seq);
        let mut retired_high = Vec::with_capacity(retired.len());
        for d in retired {
            retired_high.push((*d, tx.device(d)?.map_or(0, |r| r.high_seq)));
        }
        Ok(Some(SyncOk {
            epoch,
            from_cursor: cursor,
            device_high_seq,
            retired_high,
            results,
            events,
            head: row.head_seq,
            digest,
        }))
    }

    /// A live message for one socket: the events after `from` (§8.7).
    /// `None` when there is nothing new.
    ///
    /// If `from` is older than the log horizon (the log was pruned while the
    /// socket stood there), the message has no events and no digest. A
    /// device answers it with one `POST /v1/sync` ([`Next::Again`]), which
    /// gets `snapshot_required`.
    ///
    /// [`Next::Again`]: crate::device::Next::Again
    pub fn live_message(
        &mut self,
        account: &AccountId,
        device: DeviceId,
        from: Seq,
    ) -> SResult<Option<SyncOk>> {
        let epoch = self.current_epoch(account)?;
        match self.read_events(account, epoch, device, &[], from, false, Vec::new())? {
            Some(ok) => Ok(if ok.events.is_empty() { None } else { Some(ok) }),
            None => {
                let mut tx = self.store.begin(account, false)?;
                let row = tx.account()?;
                let device_high_seq = tx.device(&device)?.map_or(0, |d| d.high_seq);
                Ok(Some(SyncOk {
                    epoch,
                    from_cursor: from,
                    device_high_seq,
                    retired_high: Vec::new(),
                    results: Vec::new(),
                    events: Vec::new(),
                    head: row.head_seq,
                    digest: None,
                }))
            }
        }
    }

    /// Writes events as the server device (MCP, CLI, API) and returns their
    /// outcomes. `group` puts all bodies in one group.
    pub fn write(
        &mut self,
        account: &AccountId,
        bodies: Vec<Body>,
        group: bool,
        now: i64,
    ) -> SResult<Written> {
        let finish = |_: &mut S::Tx<'_>, _: &[_]| Ok(Ok::<_, std::convert::Infallible>(()));
        let Ok((out, ())) = self.write_with(account, bodies, group, now, finish)?;
        Ok(out)
    }

    /// [`Server::write`], with `finish` in the same transaction just before
    /// the commit. `finish` gets the outcomes and writes the rows that the
    /// caller keeps next to the events (an undo log, idempotency results),
    /// so they commit together with the events or not at all. When
    /// `finish` returns `Err(r)`, the whole write rolls back and this
    /// returns `Ok(Err(r))`.
    pub fn write_with<T, R>(
        &mut self,
        account: &AccountId,
        bodies: Vec<Body>,
        group: bool,
        now: i64,
        finish: impl FnOnce(&mut S::Tx<'_>, &[(EventId, Outcome)]) -> SResult<Result<T, R>>,
    ) -> SResult<Result<(Written, T), R>> {
        for b in &bodies {
            let k = b.kind();
            if !self
                .cfg
                .supported
                .contains(&(k as u16, k.current_version()))
            {
                return Err(ServerError::BadRequest(format!(
                    "this server cannot write {k:?}"
                )));
            }
        }
        let epoch = self.store.current_epoch()?;
        let hooks = self.hooks.clone();
        let dev = server_device_id(account);
        let mut tx = self.store.begin(account, true)?;
        let mut row = ensure_epoch(&mut tx, epoch)?;
        let high = tx.device(&dev)?.map_or(0, |d| d.high_seq);
        let gid = group.then(|| {
            let h = blake3_hash(&EventId::new(dev, high + 1).to_bytes());
            let mut g = [0u8; 16];
            g.copy_from_slice(&h[..16]);
            g
        });
        let n = bodies.len();
        let mut batch = Vec::with_capacity(n);
        for (i, body) in bodies.into_iter().enumerate() {
            let ev = Event {
                id: EventId::new(dev, high + 1 + i as u64),
                kind_version: body.kind().current_version(),
                device_time: now,
                group_id: gid,
                group_end: gid.is_some() && i + 1 == n,
                body,
            };
            let b = ev.encode();
            if b.len() > MAX_EVENT_BYTES {
                return Err(ServerError::BadRequest("event too large".into()));
            }
            batch.push(b);
        }
        let allowed = BTreeSet::from([dev]);
        let results = process_batch(&hooks, &self.cfg, &mut tx, &mut row, &batch, &allowed, now)?;
        tx.put_account(&row)?;
        let mut out = Vec::new();
        for (id, r) in results {
            match r {
                EventResult::Stored { outcome, .. } => out.push((id, outcome)),
                other => {
                    return Err(ServerError::Internal(Error::Invalid(format!(
                        "server write: {other:?}"
                    ))));
                }
            }
        }
        // Dropping the transaction rolls it back.
        let t = match finish(&mut tx, &out)? {
            Ok(t) => t,
            Err(r) => return Ok(Err(r)),
        };
        tx.commit()?;
        Ok(Ok((out, t)))
    }

    /// The current epoch, with the account moved to it first. After a
    /// restore, a read must not report the old epoch: a device would take
    /// the rolled-back state as the state it knows.
    fn current_epoch(&mut self, account: &AccountId) -> SResult<Epoch> {
        let epoch = self.store.current_epoch()?;
        let moved = self.store.begin(account, false)?.account()?.epoch == Some(epoch);
        if !moved {
            let mut tx = self.store.begin(account, true)?;
            ensure_epoch(&mut tx, epoch)?;
            tx.commit()?;
        }
        Ok(epoch)
    }

    /// Builds or reuses a snapshot of the confirmed state (§11). `now`
    /// starts the delete delay of a blob that only the old snapshot held.
    pub fn snapshot_info(&mut self, account: &AccountId, now: i64) -> SResult<SnapshotInfo> {
        let epoch = self.store.current_epoch()?;
        let ct = self.hooks.schema.card_type;
        let row = {
            let mut tx = self.store.begin(account, true)?;
            let row = ensure_epoch(&mut tx, epoch)?;
            tx.commit()?;
            row
        };
        if let Some(c) = self.snapshots.get(account)
            && c.info.epoch == epoch
            && c.info.seq >= row.log_horizon
            && c.info.seq <= row.head_seq
            && row.head_seq - c.info.seq < self.cfg.snapshot_reuse_events
        {
            return Ok(c.info.clone());
        }
        let (data, refs) =
            snapshot_data(&mut self.store.begin(account, false)?, &self.hooks, epoch)?;
        let bytes = snapshot::build(&data, ct)?;
        let info = SnapshotInfo {
            epoch,
            seq: data.seq,
            cursor_hash: data.cursor_hash,
            size: bytes.len() as u64,
            hash: blake3_hash(&bytes),
            digest: data.digest,
        };
        // Retained snapshots count as media references (§10).
        let old = self
            .snapshots
            .remove(account)
            .map(|c| c.refs)
            .unwrap_or_default();
        if old != refs {
            let mut tx = self.store.begin(account, true)?;
            for h in refs.difference(&old) {
                tx.adjust_media_ref(h, 1, now)?;
            }
            for h in old.difference(&refs) {
                tx.adjust_media_ref(h, -1, now)?;
            }
            tx.commit()?;
        }
        self.snapshots.insert(
            account.clone(),
            CachedSnapshot {
                info: info.clone(),
                bytes: Arc::new(bytes),
                refs,
            },
        );
        Ok(info)
    }

    /// One range of a snapshot file (downloads resume, §11).
    pub fn snapshot_range(
        &mut self,
        account: &AccountId,
        hash: &Hash,
        offset: u64,
        len: u64,
    ) -> SResult<Vec<u8>> {
        let c = self
            .snapshots
            .get(account)
            .filter(|c| c.info.hash == *hash)
            .ok_or(ServerError::NotFound)?;
        let lo = (offset as usize).min(c.bytes.len());
        let hi = (offset.saturating_add(len) as usize).min(c.bytes.len());
        Ok(c.bytes[lo..hi].to_vec())
    }

    /// The 256 bucket digests at head (§9.1).
    pub fn bucket_digests(&mut self, account: &AccountId) -> SResult<BucketDigests> {
        let epoch = self.current_epoch(account)?;
        let mut tx = self.store.begin(account, false)?;
        let row = tx.account()?;
        let digests = (0..=255u8)
            .map(|b| tx.bucket_digest(b))
            .collect::<crate::Result<Vec<_>>>()?;
        Ok(BucketDigests {
            epoch,
            head: row.head_seq,
            digests,
        })
    }

    /// All items of the given buckets at head (§9.1).
    pub fn bucket_items(&mut self, account: &AccountId, buckets: &[u8]) -> SResult<BucketItems> {
        let epoch = self.current_epoch(account)?;
        let mut tx = self.store.begin(account, false)?;
        let row = tx.account()?;
        let buckets = buckets
            .iter()
            .map(|b| tx.bucket_contents(*b))
            .collect::<crate::Result<Vec<_>>>()?;
        Ok(BucketItems {
            epoch,
            head: row.head_seq,
            buckets,
        })
    }

    /// The blobs that the retained snapshot of the account names (§10).
    pub fn snapshot_refs(&self, account: &AccountId) -> BTreeSet<Hash> {
        self.snapshots
            .get(account)
            .map(|c| c.refs.clone())
            .unwrap_or_default()
    }

    /// Drops cached snapshots and rate limits (after the store was
    /// replaced by a backup).
    pub fn clear_caches(&mut self) {
        self.snapshots.clear();
        self.limiter.clear();
    }

    pub fn report_repair(&mut self, account: &AccountId, report: RepairReport) {
        self.repairs.push((account.clone(), report));
    }

    /// Log retention (§11): drops the bodies of events older than the
    /// retention that are not kept for the life of the account. Returns the
    /// new log horizon.
    pub fn prune_log(&mut self, account: &AccountId, now: i64) -> SResult<Seq> {
        let cutoff = now - self.cfg.log_retention_ms;
        let mut tx = self.store.begin(account, true)?;
        let mut row = tx.account()?;
        let mut after = row.log_horizon;
        'outer: loop {
            let (evs, more) = tx.events_after(after, MAX_BATCH_BYTES)?;
            for e in evs {
                if e.server_time >= cutoff {
                    break 'outer;
                }
                after = e.seq;
                let keep = matches!(
                    Kind::from_u16(e.kind),
                    Some(Kind::Review | Kind::ReviewUndo | Kind::RecordDelete)
                ) || e.outcome.rejection().is_some()
                    || e.outcome.is_pending()
                    || !e.outcome.conflicts.is_empty()
                    || e.outcome.group.iter().any(|g| {
                        !g.outcome.conflicts.is_empty() || g.outcome.rejection().is_some()
                    });
                if !keep && e.bytes.is_some() {
                    tx.drop_body(e.seq)?;
                    row.log_horizon = e.seq;
                }
            }
            if !more {
                break;
            }
        }
        // A snapshot below the horizon can no longer be served. Dropping it
        // drops its media references too (§10), in the same transaction;
        // else its blobs stay referenced for ever.
        let drop = self
            .snapshots
            .get(account)
            .is_some_and(|c| c.info.seq < row.log_horizon);
        if drop {
            for h in &self.snapshots[account].refs {
                tx.adjust_media_ref(h, -1, now)?;
            }
        }
        tx.put_account(&row)?;
        tx.commit()?;
        if drop {
            self.snapshots.remove(account);
        }
        Ok(row.log_horizon)
    }
}

#[cfg(test)]
mod tests;
