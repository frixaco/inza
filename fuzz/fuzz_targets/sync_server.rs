//! Fuzzes the server request handling (SYNC_DESIGN §8.3, §9.2, §9.4, §9.6).
//!
//! The input is a sequence of operations of up to three fake devices
//! against one `Server<MemServerStore>` with the simulation hooks: events
//! from a small vocabulary (creates, edits with right and stale bases,
//! reviews, groups, ...), batches that are sent again, mutated, reordered,
//! or cut; wrong cursors, cursor hashes, epochs, and protocol versions;
//! device ID clashes; unknown kinds and versions; raw request bodies;
//! server writes, restores to a new epoch, log pruning, rollbacks, and
//! crashes at the server commit.
//!
//! After each request, the response is checked against a model of §8.3
//! computed from the store before the request, and the store against its
//! invariants: unique event IDs, `seq` without gaps (except head jumps,
//! §9.2), `device_seq` from 1 without gaps per device, stored digests equal
//! to the digests of the items, and a state equal to the replay of its own
//! log with its outcomes (what every device computes, §6.4).

#![no_main]

use std::collections::{BTreeMap, BTreeSet};

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;

use inza_sync::event::{Body, Event, FieldChange, Kind, ScheduleOp, body_hash};
use inza_sync::fault::Faults;
use inza_sync::outcome::Outcome;
use inza_sync::protocol::{
    EventResult, Message, PROTOCOL_VERSION, ResetReason, SyncOk, SyncRequest, SyncResponse,
};
use inza_sync::record::Record;
use inza_sync::replica::{apply_bytes, apply_group};
use inza_sync::server::{
    MemServerStore, Server, ServerConfig, ServerError, ServerStore, ServerTx, jump_hash,
    server_device_id,
};
use inza_sync::sim::{CARD, NOTE, bad_value, sim_hooks};
use inza_sync::state::{MemState, StateRead, StateStore, Tracked, dump, state_digest};
use inza_sync::types::{
    AccountId, CONFLICT_TYPE, DeviceId, EPOCH_HEAD_JUMP, Epoch, EventId, GroupId, Hash, RecordId,
    RecordKey, Seq, Version,
};
use inza_sync::wire::{self, MAX_BATCH_BYTES, MAX_BATCH_EVENTS, MAX_RETIRED_IDS};

const T0: i64 = 1_800_000_000_000;

#[derive(Arbitrary, Debug, Clone, Copy)]
enum BaseSpec {
    /// The version in the server state now.
    Current,
    Zero,
    Seq(u8),
    /// The event that last changed the field (base by event ID).
    LastEvent,
}

#[derive(Arbitrary, Debug, Clone)]
enum B {
    Create { rec: u8, fields: Vec<(u8, u8)>, tag: Option<u8> },
    Edit { rec: u8, field: u8, val: u8, base: BaseSpec, type_base: Option<BaseSpec> },
    Delete { rec: u8, base: BaseSpec },
    Archive { rec: u8, base: BaseSpec },
    Restore { rec: u8, base: BaseSpec },
    Tags { rec: u8, add: Option<u8>, remove: Option<u8> },
    Review { card: u8, grade: u8 },
    Undo { dev: u8, seq: u8 },
    Schedule { card: u8, op: u8 },
    Remap { old: u8, new: u8 },
    HistoryDelete { card: u8 },
    Resolve { conflict: u8, field: u8, val: u8, restore: bool, base: BaseSpec },
    Fsrs { preset: u8 },
    Reserved { rec: u8 },
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum G {
    None,
    /// A member of group `slot` of this device; `shared` uses one group ID
    /// for every device.
    Member { slot: u8, end: bool, shared: bool },
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum Time {
    Now,
    /// After the clock guard (§7).
    Future,
    Any(i64),
}

#[derive(Arbitrary, Debug, Clone)]
enum Mut {
    Swap(u8, u8),
    Dup(u8),
    Drop(u8),
    Garbage(u8, Vec<u8>),
    Flip(u8, u16, u8),
    /// The same ID with other bytes (a device ID clash, §9.4).
    Reencode(u8),
    /// An unknown kind or kind version (§9.6).
    Kind(u8, u16, u8),
    /// Another `device_seq` (gaps, duplicates).
    Seq(u8, i8),
    /// Under another device ID.
    Device(u8, u8),
    /// A body that does not decode under a known kind.
    BadBody(u8),
    Truncate(u8),
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum Cur {
    Tracked,
    Zero,
    Head,
    Any(u64),
    WrongHash,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum Ep {
    Tracked,
    None,
    Old,
    Any([u8; 16]),
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum Proto {
    Current,
    Previous,
    Any(u32),
}

#[derive(Arbitrary, Debug, Clone)]
enum Op {
    Commit { dev: u8, body: B, group: G, time: Time },
    Send {
        dev: u8,
        start: u8,
        count: u8,
        muts: Vec<Mut>,
        cursor: Cur,
        epoch: Ep,
        proto: Proto,
        full: bool,
        retired: Vec<u8>,
        /// Crash at the server commit: 1 before, 2 after.
        crash: u8,
    },
    Raw { zstd: bool, bytes: Vec<u8> },
    ServerWrite { bodies: Vec<B>, group: bool },
    Live { dev: u8, from: Cur },
    /// The server stops knowing a kind (a rollback), or knows all again.
    Supported { kind: Option<u8> },
    NewEpoch,
    Prune { days: u8 },
    Snapshot,
    Buckets { list: Vec<u8> },
    Time { ms: u32 },
    /// Device `to` becomes a copy of device `from` (a restored backup).
    CopyDevice { from: u8, to: u8 },
    /// Device `dev` takes a new device ID; the old one is retired.
    Reidentify { dev: u8 },
    SnapshotMin { n: u8 },
}

#[derive(Arbitrary, Debug)]
struct Input {
    ops: Vec<Op>,
}

#[derive(Clone)]
struct FakeDevice {
    id: DeviceId,
    log: Vec<Vec<u8>>,
    retired: Vec<(DeviceId, Vec<Vec<u8>>)>,
    epoch: Option<Epoch>,
    cursor: Seq,
    cursor_hash: Hash,
}

struct World {
    server: Server<MemServerStore>,
    acct: AccountId,
    devs: Vec<FakeDevice>,
    now: i64,
    epochs: u32,
    old_epoch: Epoch,
    pruned: bool,
    next_dev: u8,
}

fn dev_id(n: u8) -> DeviceId {
    let mut b = [0u8; 16];
    b[0] = n;
    b[1] = 0x5a;
    b[6] = 0x70;
    DeviceId(b)
}

fn note(rec: u8) -> RecordKey {
    RecordKey::new(NOTE, format!("n{}", rec % 4))
}

fn card(c: u8) -> RecordId {
    RecordId::from(format!("c{}", c % 4))
}

fn val(v: u8) -> Vec<u8> {
    if v % 16 == 15 {
        bad_value()
    } else {
        vec![0x41, b'a' + v % 6]
    }
}

impl World {
    fn new() -> World {
        let cfg = ServerConfig {
            snapshot_min_events: 0,
            ..ServerConfig::default()
        };
        let store = MemServerStore::new(CARD, Epoch::from_postgres(7, 1));
        World {
            server: Server::new(store, sim_hooks(), cfg),
            acct: AccountId("a".into()),
            devs: (0..3)
                .map(|i| FakeDevice {
                    id: dev_id(i),
                    log: Vec::new(),
                    retired: Vec::new(),
                    epoch: None,
                    cursor: 0,
                    cursor_hash: [0; 32],
                })
                .collect(),
            now: T0,
            epochs: 1,
            old_epoch: Epoch::from_postgres(7, 1),
            pruned: false,
            next_dev: 3,
        }
    }

    fn record(&mut self, key: &RecordKey) -> Option<Record> {
        let mut tx = self.server.store.begin(&self.acct, false).unwrap();
        tx.record(key).unwrap()
    }

    fn base(&mut self, key: &RecordKey, field: Option<u32>, spec: BaseSpec) -> Version {
        let rec = self.record(key);
        match spec {
            BaseSpec::Zero => Version::ZERO,
            BaseSpec::Seq(s) => Version::Seq(s as u64),
            BaseSpec::Current => match (rec, field) {
                (Some(r), Some(f)) => r.fields.get(&f).map_or(Version::ZERO, |x| x.version),
                (Some(r), None) => r.version,
                _ => Version::ZERO,
            },
            BaseSpec::LastEvent => {
                let last = match (rec, field) {
                    (Some(r), Some(f)) => r.fields.get(&f).and_then(|x| x.last_event),
                    (Some(r), None) => r.last_event,
                    _ => None,
                };
                last.map_or(Version::ZERO, Version::Event)
            }
        }
    }

    fn conflicts(&mut self) -> Vec<RecordId> {
        let st = self.server.store.state(&self.acct);
        let mut st = st;
        let mut out = Vec::new();
        for b in 0..=255u8 {
            for (k, _) in st.bucket_contents(b).unwrap().records {
                if k.rtype == CONFLICT_TYPE {
                    out.push(k.id);
                }
            }
        }
        out
    }

    fn body(&mut self, b: &B) -> Body {
        match b {
            B::Create { rec, fields, tag } => Body::RecordCreate {
                key: note(*rec),
                fields: fields
                    .iter()
                    .take(4)
                    .map(|(f, v)| ((*f % 4) as u32, val(*v)))
                    .collect(),
                tags: tag.iter().map(|t| format!("t{}", t % 3)).collect(),
            },
            B::Edit {
                rec,
                field,
                val: v,
                base,
                type_base,
            } => {
                let key = note(*rec);
                let f = (*field % 4) as u32;
                let type_base = type_base.map(|s| self.base(&key, Some(0), s));
                Body::RecordEdit {
                    fields: vec![FieldChange {
                        field: f,
                        base: self.base(&key, Some(f), *base),
                        value: val(*v),
                    }],
                    key,
                    type_base,
                }
            }
            B::Delete { rec, base } => {
                let key = note(*rec);
                Body::RecordDelete {
                    base: self.base(&key, None, *base),
                    key,
                }
            }
            B::Archive { rec, base } => {
                let key = note(*rec);
                Body::RecordArchive {
                    base: self.base(&key, None, *base),
                    key,
                }
            }
            B::Restore { rec, base } => {
                let key = note(*rec);
                Body::RecordRestore {
                    base: self.base(&key, None, *base),
                    key,
                }
            }
            B::Tags { rec, add, remove } => Body::TagsChange {
                key: note(*rec),
                add: add.iter().map(|t| format!("t{}", t % 3)).collect(),
                remove: remove.iter().map(|t| format!("t{}", t % 3)).collect(),
            },
            B::Review { card: c, grade } => Body::Review {
                card: card(*c),
                grade: grade % 5,
                duration_ms: 1000,
                state_before: vec![1],
                state_after: vec![2, *grade],
            },
            B::Undo { dev, seq } => Body::ReviewUndo {
                review: EventId::new(dev_id(dev % 4), (*seq % 8) as u64 + 1),
            },
            B::Schedule { card: c, op } => Body::ScheduleSet {
                card: card(*c),
                op: ScheduleOp::from_u8(op % 4).unwrap(),
                state: vec![9, *op],
            },
            B::Remap { old, new } => Body::CardRemap {
                old: card(*old),
                new: card(*new),
            },
            B::HistoryDelete { card: c } => Body::ReviewHistoryDelete {
                cards: vec![card(*c)],
            },
            B::Resolve {
                conflict,
                field,
                val: v,
                restore,
                base,
            } => {
                let cs = self.conflicts();
                let id = cs
                    .get(*conflict as usize % cs.len().max(1))
                    .cloned()
                    .unwrap_or_else(|| RecordId::from("nope"));
                let f = (*field % 4) as u32;
                // The base is the target's field, as a device builds it.
                let target = self
                    .record(&RecordKey {
                        rtype: CONFLICT_TYPE,
                        id: id.clone(),
                    })
                    .and_then(|r| inza_sync::outcome::parse_conflict(&id, &r).ok())
                    .map(|c| c.target)
                    .unwrap_or_else(|| note(0));
                Body::ConflictResolve {
                    conflict: id,
                    fields: vec![FieldChange {
                        field: f,
                        base: self.base(&target, Some(f), *base),
                        value: val(*v),
                    }],
                    restore: *restore,
                }
            }
            B::Fsrs { preset } => Body::FsrsParamsSet {
                preset: RecordId::from(format!("p{}", preset % 2)),
                params: vec![*preset],
                fsrs_version: "1".into(),
            },
            B::Reserved { rec } => Body::RecordCreate {
                key: RecordKey::new(CONFLICT_TYPE, format!("x{}", rec % 2)),
                fields: vec![(0, val(0))],
                tags: vec![],
            },
        }
    }

    fn time(&self, t: Time) -> i64 {
        match t {
            Time::Now => self.now,
            Time::Future => self.now + 10 * 60_000,
            Time::Any(x) => x,
        }
    }

    fn head(&self) -> Seq {
        self.server.store.account_row(&self.acct).head_seq
    }
}

/// The hash that a device must send for `seq` (§8.3 step 3).
fn point_hash(store: &MemServerStore, acct: &AccountId, seq: Seq) -> Option<Hash> {
    if seq == 0 {
        return Some([0; 32]);
    }
    let row = store.account_row(acct);
    if let Some(e) = store.events(acct).into_iter().find(|e| e.seq == seq) {
        return Some(e.body_hash);
    }
    row.jumps
        .iter()
        .find(|(s, _)| *s == seq)
        .map(|(s, e)| jump_hash(e, *s))
}

fn device_high(store: &mut MemServerStore, acct: &AccountId, d: &DeviceId) -> u64 {
    let mut tx = store.begin(acct, false).unwrap();
    tx.device(d).unwrap().map_or(0, |r| r.high_seq)
}

/// Store invariants that hold after every operation.
fn check_store(w: &mut World, replay: bool) {
    let store = &mut w.server.store;
    let acct = &w.acct;
    let row = store.account_row(acct);
    let events = store.events(acct);
    // Unique event IDs.
    let ids: BTreeSet<EventId> = events.iter().map(|e| e.id).collect();
    assert_eq!(ids.len(), events.len(), "two stored events share an ID");
    assert_eq!(row.event_count, events.len() as u64);
    // seq strictly increasing without gaps; head jumps of §9.2.
    let mut points: Vec<(Seq, bool)> = events.iter().map(|e| (e.seq, false)).collect();
    points.extend(row.jumps.iter().map(|(s, _)| (*s, true)));
    points.sort();
    let mut prev = 0;
    for (s, jump) in &points {
        let want = if *jump { prev + EPOCH_HEAD_JUMP } else { prev + 1 };
        assert_eq!(*s, want, "seq gap: {points:?}");
        prev = *s;
    }
    assert_eq!(row.head_seq, prev, "head is not the last seq");
    // device_seq from 1 without gaps, and device_high_seq.
    let mut per: BTreeMap<DeviceId, Vec<u64>> = BTreeMap::new();
    for e in &events {
        per.entry(e.id.device).or_default().push(e.id.seq);
    }
    for (d, mut seqs) in per {
        seqs.sort();
        assert!(
            seqs.iter().enumerate().all(|(i, s)| *s == i as u64 + 1),
            "device_seq gap for {d:?}: {seqs:?}"
        );
        assert_eq!(device_high(store, acct, &d), seqs.len() as u64);
    }
    // Stored digests equal the digests of the items.
    let mut st = store.state(acct);
    let d = dump(&mut st).unwrap();
    let want = d.digests(CARD);
    for b in 0..=255u8 {
        assert_eq!(st.bucket_digest(b).unwrap(), want[b as usize], "bucket {b}");
    }
    if replay && !w.pruned {
        // The state is the replay of the log with its outcomes (§6.4).
        let hooks = sim_hooks();
        let mut m = MemState::new(CARD);
        let mut pending: BTreeMap<GroupId, Vec<(Seq, Vec<u8>)>> = BTreeMap::new();
        for e in &events {
            let bytes = e.bytes.as_ref().unwrap().to_vec();
            let mut t = Tracked::new(&mut m, &hooks, true, false);
            if e.outcome.is_pending() {
                pending
                    .entry(e.group_id.unwrap())
                    .or_default()
                    .push((e.seq, bytes));
                continue;
            }
            if let (Some(g), true) = (e.group_id, e.group_end) {
                let ms = pending.remove(&g).unwrap_or_default();
                let ms: Vec<(Seq, &[u8])> = ms.iter().map(|(s, b)| (*s, b.as_slice())).collect();
                apply_group(&mut t, &ms, &bytes, &e.outcome, e.seq).expect("replay group");
            } else {
                apply_bytes(&mut t, &bytes, &e.outcome, Version::Seq(e.seq), e.seq)
                    .expect("replay");
            }
            t.finish().unwrap();
        }
        let r = dump(&mut m).unwrap();
        if let Some(diff) = d.diff(&r) {
            panic!("server state differs from the replay of its log (left: server): {diff}");
        }
        assert_eq!(state_digest(&mut m).unwrap(), state_digest(&mut st).unwrap());
    }
}

/// Why the server must refuse a request before it opens a transaction.
fn refused_early(w: &World, req: &SyncRequest) -> Option<u16> {
    if req.protocol < PROTOCOL_VERSION.saturating_sub(1) {
        return Some(426);
    }
    if req.protocol > PROTOCOL_VERSION {
        return Some(400);
    }
    if req.batch.len() > MAX_BATCH_EVENTS || req.retired.len() > MAX_RETIRED_IDS {
        return Some(413);
    }
    let sd = server_device_id(&w.acct);
    if req.device_id == sd || req.retired.contains(&sd) {
        return Some(400);
    }
    let size: usize = req.batch.iter().map(|b| b.len()).sum();
    if size > MAX_BATCH_BYTES && req.batch.len() > 1
        || req.batch.iter().any(|b| b.len() > MAX_BATCH_BYTES)
    {
        return Some(413);
    }
    None
}

/// Sends a request and checks the answer against §8.3.
fn send(w: &mut World, req: &SyncRequest, crash: u8) -> Option<SyncOk> {
    let pre = w.server.store.clone();
    let pre_row = pre.account_row(&w.acct);
    let mut pre_m = pre.clone();
    let epoch = pre_m.current_epoch().unwrap();
    w.server.faults = match crash {
        1 => Faults::at("server.before_commit", 0),
        2 => Faults::at("server.after_commit", 0),
        _ => Faults::none(),
    };
    let r = w.server.handle_sync(&w.acct, req, w.now);
    w.server.faults = Faults::none();
    let early = refused_early(w, req);
    let post_events = w.server.store.events(&w.acct);
    let unchanged = || {
        assert_eq!(post_events, pre.events(&w.acct), "a refused request changed the log");
    };
    let resp = match r {
        Err(e) => {
            let status = e.http_status();
            match (early, &e) {
                (Some(s), _) => assert_eq!(s, status, "{e:?}"),
                (None, ServerError::BadRequest(_)) => {
                    // Only a batch with an event that has no envelope or is
                    // under a device ID that the request does not hold.
                    let allowed: BTreeSet<DeviceId> = std::iter::once(req.device_id)
                        .chain(req.retired.iter().copied())
                        .collect();
                    assert!(
                        req.batch.iter().any(|b| match Event::decode_envelope(b) {
                            Err(_) => true,
                            Ok(env) => !allowed.contains(&env.id.device),
                        }),
                        "bad request without a bad event: {e:?}"
                    );
                }
                (None, ServerError::Internal(inza_sync::Error::Crash(p))) => {
                    if *p == "server.before_commit" {
                        unchanged();
                    }
                    return None;
                }
                (None, _) => panic!("server error: {e:?}"),
            }
            unchanged();
            return None;
        }
        Ok(r) => r,
    };
    assert!(early.is_none(), "{early:?} expected, got {resp:?}");
    // The epoch check and the head jump at the first write on a new epoch.
    let mut head0 = pre_row.head_seq;
    if pre_row.epoch.is_some_and(|e| e != epoch) {
        head0 += EPOCH_HEAD_JUMP;
    }
    let expected_early = if req.epoch.is_some_and(|e| e != epoch) {
        Some(ResetReason::Epoch)
    } else if req.cursor > head0 {
        Some(ResetReason::CursorAhead)
    } else {
        // A jump made by this request has no point hash yet in `pre`.
        let jumped = head0 != pre_row.head_seq && req.cursor == head0;
        let h = if jumped {
            Some(jump_hash(&epoch, head0))
        } else {
            point_hash(&pre, &w.acct, req.cursor)
        };
        (h != Some(req.cursor_hash)).then_some(ResetReason::CursorHash)
    };
    let ok = match resp {
        SyncResponse::Reset(info) => {
            assert_eq!(Some(info.reason), expected_early, "{info:?}");
            assert_eq!(info.epoch, epoch);
            unchanged();
            return None;
        }
        SyncResponse::SnapshotRequired { epoch: e, .. } => {
            assert!(expected_early.is_none());
            assert_eq!(e, epoch);
            let cfg = &w.server.cfg;
            assert!(
                req.cursor < pre_row.log_horizon
                    || (req.cursor == 0
                        && cfg.snapshot_min_events > 0
                        && pre_row.event_count >= cfg.snapshot_min_events)
            );
            unchanged();
            return None;
        }
        SyncResponse::Ok(ok) => ok,
    };
    assert!(expected_early.is_none(), "{expected_early:?} expected");
    if crash == 2 {
        // The response was lost after the commit; check the store only.
    }
    // The results (§8.3 step 4).
    let supported = w.server.cfg.supported.clone();
    let mut pre_s = pre.clone();
    let mut highs: BTreeMap<DeviceId, u64> = BTreeMap::new();
    let mut new: BTreeMap<EventId, (Hash, Seq, Outcome)> = BTreeMap::new();
    let mut next = head0 + 1;
    let mut stopped = false;
    let mut i = 0;
    for b in &req.batch {
        if stopped {
            break;
        }
        let env = Event::decode_envelope(b).expect("an Ok answer means every envelope decodes");
        let h = body_hash(b);
        assert!(i < ok.results.len(), "missing result for {:?}", env.id);
        let (rid, res) = &ok.results[i];
        assert_eq!(*rid, env.id);
        i += 1;
        let known = pre_s
            .event_by_id(&w.acct, &env.id)
            .map(|e| (e.body_hash, e.seq, e.outcome))
            .or_else(|| new.get(&env.id).cloned());
        if let Some((kh, kseq, kout)) = known {
            if kh == h {
                assert_eq!(
                    *res,
                    EventResult::Stored {
                        seq: kseq,
                        outcome: kout
                    },
                    "a retry gets the original result"
                );
                continue;
            }
            assert_eq!(*res, EventResult::DeviceIdClash);
            stopped = true;
            continue;
        }
        let high = *highs
            .entry(env.id.device)
            .or_insert_with(|| device_high(&mut pre_s, &w.acct, &env.id.device));
        if env.id.seq != high + 1 {
            assert_eq!(*res, EventResult::Gap);
            stopped = true;
            continue;
        }
        if !supported.contains(&(env.kind, env.kind_version)) {
            assert_eq!(*res, EventResult::Unsupported);
            stopped = true;
            continue;
        }
        let EventResult::Stored { seq, outcome } = res else {
            panic!("expected stored, got {res:?}");
        };
        assert_eq!(*seq, next);
        next += 1;
        highs.insert(env.id.device, env.id.seq);
        // The store has the event with these bytes and this outcome.
        let e = w
            .server
            .store
            .event_by_id(&w.acct, &env.id)
            .expect("stored event");
        assert_eq!(e.seq, *seq);
        assert_eq!(e.body_hash, h);
        assert_eq!(e.bytes.as_deref(), Some(b.as_slice()));
        assert_eq!(&e.outcome, outcome);
        if let Some(r) = outcome.rejection() {
            assert!(!r.is_empty());
        }
        new.insert(env.id, (h, *seq, outcome.clone()));
    }
    assert_eq!(i, ok.results.len(), "more results than events processed");
    assert_eq!(
        post_events.len(),
        pre.events(&w.acct).len() + new.len(),
        "events stored without a result"
    );
    check_ok(w, &ok, req.device_id, req.cursor, req.full_bodies, epoch);
    for (d, h) in &ok.retired_high {
        assert!(req.retired.contains(d));
        assert_eq!(*h, device_high(&mut w.server.store, &w.acct, d));
    }
    if crash == 2 {
        return None;
    }
    Some(ok)
}

/// The pulled part of an answer (§8.2, §8.3 step 6).
fn check_ok(w: &mut World, ok: &SyncOk, dev: DeviceId, cursor: Seq, full: bool, epoch: Epoch) {
    assert_eq!(ok.epoch, epoch);
    assert_eq!(ok.from_cursor, cursor);
    assert_eq!(ok.device_high_seq, device_high(&mut w.server.store, &w.acct, &dev));
    let events = w.server.store.events(&w.acct);
    let row = w.server.store.account_row(&w.acct);
    assert_eq!(ok.head, row.head_seq);
    let after: Vec<_> = events.iter().filter(|e| e.seq > cursor).collect();
    assert!(ok.events.len() <= after.len());
    if !after.is_empty() {
        assert!(!ok.events.is_empty(), "no events although some follow the cursor");
    }
    let mut size = 0;
    for (p, e) in ok.events.iter().zip(&after) {
        assert_eq!(p.seq, e.seq);
        assert_eq!(p.id, e.id);
        assert_eq!(p.body_hash, e.body_hash);
        assert_eq!(p.outcome, e.outcome);
        let own = e.id.device == dev && !full;
        if own {
            assert!(p.bytes.is_none(), "own event with a body");
        } else {
            assert_eq!(p.bytes.as_deref(), e.bytes.as_deref());
        }
        size += e.size();
    }
    if ok.events.len() > 1 {
        assert!(size <= MAX_BATCH_BYTES, "response events over 1 MiB");
    }
    let reach = ok.events.len() == after.len();
    assert_eq!(ok.digest.is_some(), reach, "digest only when events reach head");
    if let Some(d) = ok.digest {
        let mut st = w.server.store.state(&w.acct);
        assert_eq!(d, state_digest(&mut st).unwrap());
    }
}

fn mutate(w: &World, batch: &mut Vec<Vec<u8>>, m: &Mut) {
    if batch.is_empty() {
        return;
    }
    let n = batch.len();
    let ix = |i: &u8| *i as usize % n;
    match m {
        Mut::Swap(a, b) => batch.swap(ix(a), ix(b)),
        Mut::Dup(i) => {
            let b = batch[ix(i)].clone();
            batch.insert(ix(i), b);
        }
        Mut::Drop(i) => {
            batch.remove(ix(i));
        }
        Mut::Garbage(i, g) => batch[ix(i)] = g.clone(),
        Mut::Flip(i, p, v) => {
            let b = &mut batch[ix(i)];
            if !b.is_empty() {
                let p = *p as usize % b.len();
                b[p] ^= v | 1;
            }
        }
        Mut::Truncate(i) => {
            let b = &mut batch[ix(i)];
            b.truncate(b.len() / 2);
        }
        Mut::Reencode(i) | Mut::Seq(i, _) | Mut::Device(i, _) | Mut::Kind(i, ..) | Mut::BadBody(i) => {
            let i = ix(i);
            let Ok(mut ev) = Event::decode(&batch[i]) else {
                return;
            };
            match m {
                Mut::Reencode(_) => ev.device_time = ev.device_time.wrapping_add(1),
                Mut::Seq(_, d) => ev.id.seq = (ev.id.seq as i64 + *d as i64).max(1) as u64,
                Mut::Device(_, d) => {
                    ev.id.device = w.devs[*d as usize % w.devs.len()].id;
                }
                Mut::Kind(_, k, v) => {
                    batch[i] = raw_event(&ev, *k, *v, &[0xa0]);
                    return;
                }
                Mut::BadBody(_) => {
                    batch[i] = raw_event(&ev, ev.kind() as u16, 1, &[0xa1, 0x00, 0x00]);
                    return;
                }
                _ => {}
            }
            batch[i] = ev.encode();
        }
    }
}

fn cbor_head(out: &mut Vec<u8>, major: u8, v: u64) {
    let m = major << 5;
    if v < 24 {
        out.push(m | v as u8);
    } else {
        out.push(m | 27);
        out.extend(v.to_be_bytes());
    }
}

/// An event envelope with any kind, kind version, and body bytes.
fn raw_event(ev: &Event, kind: u16, ver: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = 6 + ev.group_id.is_some() as u64 + ev.group_end as u64;
    cbor_head(&mut out, 5, n);
    out.push(0);
    cbor_head(&mut out, 2, 16);
    out.extend(ev.id.device.0);
    out.push(1);
    cbor_head(&mut out, 0, ev.id.seq);
    out.push(2);
    cbor_head(&mut out, 0, kind as u64);
    out.push(3);
    cbor_head(&mut out, 0, ver as u64);
    out.push(4);
    if ev.device_time >= 0 {
        cbor_head(&mut out, 0, ev.device_time as u64);
    } else {
        cbor_head(&mut out, 1, !(ev.device_time as u64));
    }
    if let Some(g) = ev.group_id {
        out.push(5);
        cbor_head(&mut out, 2, 16);
        out.extend(g);
    }
    if ev.group_end {
        out.push(6);
        out.push(0xf5);
    }
    out.push(7);
    out.extend_from_slice(body);
    out
}

fn step(w: &mut World, op: &Op) {
    match op {
        Op::Commit {
            dev,
            body,
            group,
            time,
        } => {
            let d = *dev as usize % w.devs.len();
            let body = w.body(body);
            let (group_id, group_end) = match group {
                G::None => (None, false),
                G::Member { slot, end, shared } => {
                    let mut g = [slot % 3 + 1; 16];
                    if !shared {
                        g[1..].copy_from_slice(&w.devs[d].id.0[..15]);
                    }
                    (Some(g), *end)
                }
            };
            let fd = &w.devs[d];
            let ev = Event {
                id: EventId::new(fd.id, fd.log.len() as u64 + 1),
                kind_version: 1,
                device_time: w.time(*time),
                group_id,
                group_end,
                body,
            };
            w.devs[d].log.push(ev.encode());
        }
        Op::Send {
            dev,
            start,
            count,
            muts,
            cursor,
            epoch,
            proto,
            full,
            retired,
            crash,
        } => {
            let d = *dev as usize % w.devs.len();
            let fd = w.devs[d].clone();
            // The log of the current ID, or of a retired one.
            let mut all = fd.log.clone();
            for (_, l) in &fd.retired {
                all.extend(l.iter().cloned());
            }
            let s = (*start as usize).min(all.len());
            let e = (s + (*count as usize % 12)).min(all.len());
            let mut batch = all[s..e].to_vec();
            for m in muts.iter().take(4) {
                mutate(w, &mut batch, m);
            }
            let head = w.head();
            let (c, h) = match cursor {
                Cur::Tracked => (fd.cursor, fd.cursor_hash),
                Cur::Zero => (0, [0; 32]),
                Cur::Head => (
                    head,
                    point_hash(&w.server.store, &w.acct, head).unwrap_or([1; 32]),
                ),
                Cur::Any(s) => (*s, point_hash(&w.server.store, &w.acct, *s).unwrap_or([2; 32])),
                Cur::WrongHash => (fd.cursor, [3; 32]),
            };
            let mut retired_ids: Vec<DeviceId> = fd.retired.iter().map(|(r, _)| *r).collect();
            retired_ids.extend(retired.iter().take(3).map(|r| w.devs[*r as usize % 3].id));
            let req = SyncRequest {
                protocol: match proto {
                    Proto::Current => PROTOCOL_VERSION,
                    Proto::Previous => PROTOCOL_VERSION - 1,
                    Proto::Any(p) => *p,
                },
                client_version: "fuzz".into(),
                device_id: fd.id,
                epoch: match epoch {
                    Ep::Tracked => fd.epoch,
                    Ep::None => None,
                    Ep::Old => Some(w.old_epoch),
                    Ep::Any(e) => Some(Epoch(*e)),
                },
                cursor: c,
                cursor_hash: h,
                batch,
                full_bodies: *full,
                retired: retired_ids,
            };
            // Through the wire format, as the HTTP layer decodes it.
            let b = wire::encode(&req);
            let req: SyncRequest = wire::decode(b.content_type, &b.bytes).unwrap();
            if let Some(ok) = send(w, &req, *crash) {
                // The device applies the answer: its cursor moves to the end
                // of the events.
                let fd = &mut w.devs[d];
                fd.epoch = Some(ok.epoch);
                if let Some(last) = ok.events.last() {
                    fd.cursor = last.seq;
                    fd.cursor_hash = last.body_hash;
                }
            }
        }
        Op::Raw { zstd, bytes } => {
            let ct = if *zstd {
                wire::CONTENT_TYPE_CBOR_ZSTD
            } else {
                wire::CONTENT_TYPE_CBOR
            };
            if let Ok(req) = wire::decode::<SyncRequest>(ct, bytes) {
                send(w, &req, 0);
            }
        }
        Op::ServerWrite { bodies, group } => {
            let bodies: Vec<Body> = bodies.iter().take(4).map(|b| w.body(b)).collect();
            let pre = w.server.store.events(&w.acct).len();
            match w.server.write(&w.acct, bodies.clone(), *group, w.now) {
                Ok(outs) => {
                    assert_eq!(outs.len(), bodies.len());
                    assert_eq!(w.server.store.events(&w.acct).len(), pre + bodies.len());
                }
                Err(ServerError::BadRequest(_)) => {
                    assert!(bodies.iter().any(|b| !w
                        .server
                        .cfg
                        .supported
                        .contains(&(b.kind() as u16, 1))));
                }
                Err(e) => panic!("server write: {e:?}"),
            }
        }
        Op::Live { dev, from } => {
            let d = *dev as usize % w.devs.len();
            let id = w.devs[d].id;
            let from = match from {
                Cur::Tracked | Cur::WrongHash => w.devs[d].cursor,
                Cur::Zero => 0,
                Cur::Head => w.head(),
                Cur::Any(s) => *s % (w.head() + 2),
            };
            let msg = w.server.live_message(&w.acct, id, from).expect("live message");
            let epoch = w.server.store.current_epoch().unwrap();
            if let Some(m) = msg {
                assert!(m.results.is_empty());
                if from >= w.server.store.account_row(&w.acct).log_horizon {
                    check_ok(w, &m, id, from, false, epoch);
                }
            } else {
                assert!(
                    w.server.store.events(&w.acct).iter().all(|e| e.seq <= from),
                    "no live message although events follow"
                );
            }
        }
        Op::Supported { kind } => {
            let mut s: BTreeSet<(u16, u8)> =
                Kind::ALL.iter().map(|k| (*k as u16, 1)).collect();
            if let Some(k) = kind {
                s.remove(&(Kind::ALL[*k as usize % Kind::ALL.len()] as u16, 1));
            }
            w.server.cfg.supported = s;
        }
        Op::NewEpoch => {
            w.old_epoch = w.server.store.current_epoch().unwrap();
            w.epochs += 1;
            w.server.store.set_epoch(Epoch::from_postgres(7, w.epochs));
            w.server.clear_caches();
        }
        Op::Prune { days } => {
            w.now += *days as i64 * 24 * 3600 * 1000;
            let before = w.server.store.account_row(&w.acct).log_horizon;
            let h = w.server.prune_log(&w.acct, w.now).expect("prune");
            assert!(h >= before);
            if h > 0 {
                w.pruned = true;
            }
        }
        Op::Snapshot => {
            let info = w.server.snapshot_info(&w.acct, w.now).expect("snapshot");
            let mut bytes = Vec::new();
            while (bytes.len() as u64) < info.size {
                let c = w
                    .server
                    .snapshot_range(&w.acct, &info.hash, bytes.len() as u64, 1 << 20)
                    .unwrap();
                assert!(!c.is_empty());
                bytes.extend(c);
            }
            assert_eq!(inza_sync::types::blake3_hash(&bytes), info.hash);
            let data = inza_sync::snapshot::parse(&bytes, CARD).expect("own snapshot parses");
            assert_eq!(data.digest, info.digest);
            assert_eq!(data.seq, info.seq);
            assert_eq!(point_hash(&w.server.store, &w.acct, info.seq), Some(info.cursor_hash));
            if info.seq == w.head() {
                let mut st = w.server.store.state(&w.acct);
                assert_eq!(info.digest, state_digest(&mut st).unwrap());
            }
            let _ = Message::to_cbor(&info);
        }
        Op::Buckets { list } => {
            let bd = w.server.bucket_digests(&w.acct).unwrap();
            let mut st = w.server.store.state(&w.acct);
            let sum = inza_sync::digest::Digest::sum(bd.digests.iter());
            assert_eq!(sum, state_digest(&mut st).unwrap());
            let list: Vec<u8> = list.iter().take(8).copied().collect();
            let items = w.server.bucket_items(&w.acct, &list).unwrap();
            for (b, c) in list.iter().zip(&items.buckets) {
                assert_eq!(c.bucket, *b);
                assert_eq!(c.digest(CARD), bd.digests[*b as usize]);
            }
        }
        Op::Time { ms } => w.now += *ms as i64,
        Op::CopyDevice { from, to } => {
            let f = *from as usize % 3;
            let t = *to as usize % 3;
            w.devs[t] = w.devs[f].clone();
        }
        Op::Reidentify { dev } => {
            let d = *dev as usize % 3;
            let n = w.next_dev;
            w.next_dev = w.next_dev.wrapping_add(1).max(3);
            let fd = &mut w.devs[d];
            let old = std::mem::take(&mut fd.log);
            fd.retired.push((fd.id, old));
            if fd.retired.len() > 2 {
                fd.retired.remove(0);
            }
            fd.id = dev_id(n);
        }
        Op::SnapshotMin { n } => w.server.cfg.snapshot_min_events = (*n % 8) as u64,
    }
}

fuzz_target!(|input: Input| {
    let mut w = World::new();
    let n = input.ops.len().min(48);
    for (i, op) in input.ops.iter().take(n).enumerate() {
        step(&mut w, op);
        check_store(&mut w, i % 8 == 7 || i + 1 == n);
    }
});
