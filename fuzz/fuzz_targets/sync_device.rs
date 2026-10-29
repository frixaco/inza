//! Fuzzes the device sync engine (SYNC_DESIGN §8.4, §8.5, §9, §11).
//!
//! Two devices and one server (in-memory, simulation hooks). The input is a
//! sequence of operations:
//!
//! - realistic faults: commits, syncs, responses that are lost, duplicated,
//!   held back and delivered late (stale), live messages from any cursor,
//!   crashes at every check point and process restarts, re-identification;
//! - garbage: structurally mutated or raw responses, live messages,
//!   snapshots, and bucket items.
//!
//! After every operation: no panic, the local view equals the confirmed
//! state plus the outbox, the stored digests equal the items, and no
//! committed event is lost (it is in the outbox or on the server). When the
//! input used only realistic faults, the devices then sync with no faults
//! and the invariants of §14 must hold: every committed event on the server
//! with an outcome, equal digests, local view = confirmed + outbox,
//! rejections and conflicts visible everywhere, and no digest repair.

#![no_main]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;

use inza_sync::device::{Device, DeviceConfig, Next, Transport, import_db};
use inza_sync::digest::Digest;
use inza_sync::fault::{Faults, Rng};
use inza_sync::outcome::{Outcome, OutcomeStatus};
use inza_sync::protocol::{
    BucketDigests, BucketItems, EventResult, Message, RepairReport, SnapshotInfo, SyncOk,
    SyncRequest, SyncResponse,
};
use inza_sync::server::{MemServerStore, Server, ServerConfig};
use inza_sync::sim::{CARD, DirectTransport, TestEnv, sim_hooks, workload};
use inza_sync::state::{dump, state_digest};
use inza_sync::types::{AccountId, CONFLICT_TYPE, Epoch, EventId, Hash, RecordKey};
use inza_sync::wire;

const T0: i64 = 1_800_000_000_000;

/// Every crash point of the device (see `Faults::check` calls).
const POINTS: [&str; 13] = [
    "device.commit.mid",
    "device.commit.before",
    "device.commit.after",
    "device.restore.mid",
    "device.restore.before",
    "device.pull.results",
    "device.pull.mid",
    "device.pull.before",
    "device.pull.after",
    "device.snapshot.mid",
    "device.snapshot.before",
    "device.reid.mid",
    "device.reid.before",
];

#[derive(Arbitrary, Debug, Clone, Copy)]
enum Fate {
    Deliver,
    Lose,
    Twice,
    /// Kept and delivered later (stale, out of order).
    Hold,
}

#[derive(Arbitrary, Debug, Clone)]
enum MutResp {
    DropEvent(u8),
    DupEvent(u8),
    SwapEvents(u8, u8),
    Seq(u8, i16),
    ClearBytes(u8),
    OtherBytes(u8, u8),
    Hash(u8),
    Pending(u8),
    Reject(u8),
    Applied(u8, Vec<u32>),
    FromCursor(i8),
    Epoch([u8; 16]),
    High(u64),
    DropResult(u8),
    ResultKind(u8, u8),
    ResultSeq(u8, i16),
    Digest(Option<[u8; 32]>),
    Head(u64),
    Retired(u64),
    Reset(u8),
}

#[derive(Arbitrary, Debug, Clone)]
enum SnapMut {
    None,
    Flip(Vec<(u32, u8)>),
    Truncate(u32),
    Garbage(Vec<u8>),
    Seq(u64),
    Digest([u8; 32]),
    Epoch([u8; 16]),
    CursorHash([u8; 32]),
}

#[derive(Arbitrary, Debug, Clone)]
enum Op {
    Commit { dev: bool, seed: u64 },
    Sync { dev: bool },
    Request { dev: bool, fate: Fate },
    DeliverHeld { index: u8 },
    Live { dev: bool, from: Option<u64>, fate: Fate },
    CrashAt { dev: bool, point: u8, skip: u8 },
    Restart { dev: bool },
    Reidentify { dev: bool },
    Time { ms: u32 },
    ServerWrite { seed: u64 },
    Prune,
    // Garbage.
    Mutated { dev: bool, muts: Vec<MutResp>, live: bool },
    RawResponse { dev: bool, bytes: Vec<u8> },
    RawLive { dev: bool, bytes: Vec<u8> },
    Snapshot { dev: bool, m: SnapMut },
    Repair { dev: bool, flips: Vec<(u16, u8)> },
}

#[derive(Arbitrary, Debug)]
struct Input {
    snapshot_min: u8,
    ops: Vec<Op>,
}

struct Dev {
    dev: Option<Device>,
    /// Every committed event, by its current ID.
    committed: BTreeMap<EventId, Hash>,
    reid_seen: usize,
}

struct World {
    server: Server<MemServerStore>,
    acct: AccountId,
    clock: Arc<AtomicI64>,
    devs: Vec<Dev>,
    held: Vec<(usize, Held)>,
    garbage: bool,
    pruned: bool,
}

enum Held {
    Response(SyncResponse),
    Live(SyncOk),
}

/// A valid SQLite file with no device tables (an empty snapshot file; the
/// fuzz crate has no SQLite dependency of its own to open a database).
fn empty_db() -> &'static [u8] {
    static DB: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        let d = inza_sync::snapshot::SnapshotData {
            epoch: Epoch([0; 16]),
            seq: 0,
            cursor_hash: [0; 32],
            digest: Digest::ZERO,
            buckets: Vec::new(),
            pending: Vec::new(),
        };
        inza_sync::snapshot::build(&d, CARD).expect("empty file")
    })
}

/// A new install.
fn fresh(clock: &Arc<AtomicI64>, seed: u64) -> Device {
    let conn = import_db(empty_db()).expect("empty database");
    Device::open(
        conn,
        sim_hooks(),
        DeviceConfig::default(),
        TestEnv::new(clock.clone(), seed),
    )
    .expect("open device")
}

/// The same install after a process restart.
fn reopen(clock: &Arc<AtomicI64>, d: Device, seed: u64) -> Device {
    Device::open(
        d.into_connection(),
        sim_hooks(),
        DeviceConfig::default(),
        TestEnv::new(clock.clone(), seed),
    )
    .expect("reopen device")
}

fn roundtrip<M: Message>(m: &M) -> M {
    let b = wire::encode(m);
    wire::decode(b.content_type, &b.bytes).expect("wire roundtrip")
}

/// A transport that changes bucket items (garbage repair input).
struct BadItems<'a> {
    inner: DirectTransport<'a>,
    flips: Vec<(u16, u8)>,
}

impl Transport for BadItems<'_> {
    fn sync(&mut self, req: &SyncRequest) -> inza_sync::Result<SyncResponse> {
        self.inner.sync(req)
    }
    fn snapshot_info(&mut self) -> inza_sync::Result<SnapshotInfo> {
        self.inner.snapshot_info()
    }
    fn snapshot_range(&mut self, h: &Hash, o: u64, l: u64) -> inza_sync::Result<Vec<u8>> {
        self.inner.snapshot_range(h, o, l)
    }
    fn bucket_digests(&mut self) -> inza_sync::Result<BucketDigests> {
        self.inner.bucket_digests()
    }
    fn bucket_items(&mut self, buckets: &[u8]) -> inza_sync::Result<BucketItems> {
        let items = self.inner.bucket_items(buckets)?;
        let mut b = items.to_cbor();
        for (p, v) in &self.flips {
            if !b.is_empty() {
                let i = *p as usize % b.len();
                b[i] ^= v | 1;
            }
        }
        BucketItems::from_cbor(&b)
    }
    fn report_repair(&mut self, r: &RepairReport) -> inza_sync::Result<()> {
        self.inner.report_repair(r)
    }
}

impl World {
    fn new(snapshot_min: u8) -> World {
        let cfg = ServerConfig {
            snapshot_min_events: (snapshot_min % 4) as u64 * 3,
            snapshot_reuse_events: 2,
            log_retention_ms: 24 * 3600 * 1000,
            ..ServerConfig::default()
        };
        let clock = Arc::new(AtomicI64::new(T0));
        let devs = (0..2)
            .map(|i| Dev {
                dev: Some(fresh(&clock, i + 1)),
                committed: BTreeMap::new(),
                reid_seen: 0,
            })
            .collect();
        World {
            server: Server::new(
                MemServerStore::new(CARD, Epoch::from_postgres(3, 1)),
                sim_hooks(),
                cfg,
            ),
            acct: AccountId("a".into()),
            clock,
            devs,
            held: Vec::new(),
            garbage: false,
            pruned: false,
        }
    }

    fn now(&self) -> i64 {
        self.clock.load(Ordering::Relaxed)
    }

    fn d(&mut self, i: usize) -> &mut Device {
        self.devs[i].dev.as_mut().unwrap()
    }

    /// Reopens a device from its database, as after a process crash.
    fn restart(&mut self, i: usize) {
        let d = self.devs[i].dev.take().unwrap();
        self.devs[i].dev = Some(reopen(&self.clock, d, 100 + i as u64));
    }

    /// The outcome of a device call: a crash restarts the device.
    fn after(&mut self, i: usize, r: inza_sync::Result<()>) {
        if let Err(e) = r {
            match e {
                inza_sync::Error::Crash(_) => self.restart(i),
                // A realistic run never gets a decode or validation error
                // from a server answer.
                e if !self.garbage => match e {
                    inza_sync::Error::Invalid(m) if m.contains("larger than 512 KiB") => {}
                    e => panic!("device {i}: unexpected error: {e}"),
                },
                _ => {}
            }
        }
        self.harvest(i);
    }

    /// Follows the device's next step after an answer.
    fn next(&mut self, i: usize, n: inza_sync::Result<Next>) -> inza_sync::Result<()> {
        match n? {
            Next::Snapshot => {
                let mut t = DirectTransport {
                    server: &mut self.server,
                    account: self.acct.clone(),
                    now: self.clock.load(Ordering::Relaxed),
                };
                self.devs[i].dev.as_mut().unwrap().fetch_snapshot(&mut t)
            }
            Next::Reidentify(d) => self.d(i).reidentify(d).map(|_| ()),
            Next::Repair => {
                assert!(self.garbage, "device {i} needs a digest repair (a bug)");
                let mut t = DirectTransport {
                    server: &mut self.server,
                    account: self.acct.clone(),
                    now: self.clock.load(Ordering::Relaxed),
                };
                self.devs[i]
                    .dev
                    .as_mut()
                    .unwrap()
                    .repair(&mut t)
                    .map(|_| ())
            }
            _ => Ok(()),
        }
    }

    /// Records committed events and re-IDs.
    fn harvest(&mut self, i: usize) {
        let d = &mut self.devs[i];
        let dev = d.dev.as_ref().unwrap();
        let log = dev.reid_log().unwrap();
        for (old, new) in &log[d.reid_seen.min(log.len())..] {
            if d.committed.remove(old).is_some() {
                d.committed.insert(*new, [0; 32]);
            }
        }
        d.reid_seen = log.len();
        for r in dev.outbox().unwrap() {
            d.committed.insert(r.id, r.body_hash);
        }
    }

    /// `full`: also the state checks, which dump both layers (slow).
    fn check(&mut self, full: bool) {
        for i in 0..self.devs.len() {
            let dev = self.devs[i].dev.as_ref().unwrap();
            if full {
                if let Some(m) = dev.check_local_view().expect("check local view") {
                    panic!("device {i}: {m}");
                }
                if let Some(m) = dev.check_digest().expect("check digest") {
                    panic!("device {i}: {m}");
                }
            }
            // No committed event is lost: it is in the outbox or on the
            // server (§9.3 lets a device drop an acked row only after 30
            // days).
            let outbox: BTreeSet<EventId> = dev.outbox().unwrap().iter().map(|r| r.id).collect();
            for id in self.devs[i].committed.keys() {
                assert!(
                    outbox.contains(id) || self.server.store.event_by_id(&self.acct, id).is_some(),
                    "device {i}: committed event {id:?} is lost"
                );
            }
        }
    }

    /// Syncs every device with no faults until nothing changes, then checks
    /// the invariants of §14.
    fn heal_and_check(&mut self) {
        for i in 0..2 {
            self.d(i).faults = Faults::none();
        }
        let mut done = false;
        for _ in 0..8 {
            let head = self.server.store.account_row(&self.acct).head_seq;
            let mut all = true;
            for i in 0..2 {
                let now = self.now();
                let mut t = DirectTransport {
                    server: &mut self.server,
                    account: self.acct.clone(),
                    now,
                };
                let r = self.devs[i]
                    .dev
                    .as_mut()
                    .unwrap()
                    .sync(&mut t)
                    .unwrap_or_else(|e| panic!("device {i} heal sync: {e}"));
                assert_eq!(r.repairs, 0, "device {i} needed a digest repair: {r:?}");
                all &= r.done;
                self.harvest(i);
            }
            let head2 = self.server.store.account_row(&self.acct).head_seq;
            if all && head == head2 {
                done = true;
                break;
            }
        }
        assert!(done, "no convergence after the faults stopped");
        assert!(self.server.repairs.is_empty());
        let mut ss = self.server.store.state(&self.acct);
        let sdump = dump(&mut ss).unwrap();
        let sdig = state_digest(&mut ss).unwrap();
        let events = self.server.store.events(&self.acct);
        let mut rejected: BTreeSet<EventId> = BTreeSet::new();
        for e in &events {
            if e.outcome.rejection().is_some() {
                rejected.insert(e.id);
            }
            for g in &e.outcome.group {
                if g.outcome.rejection().is_some() {
                    rejected.insert(g.id(e.id.device));
                }
            }
        }
        for i in 0..2 {
            let dev = self.devs[i].dev.as_ref().unwrap();
            // Every committed event is on the server with its bytes.
            for (id, h) in &self.devs[i].committed {
                let e = self
                    .server
                    .store
                    .event_by_id(&self.acct, id)
                    .unwrap_or_else(|| panic!("device {i}: {id:?} is not on the server"));
                if *h != [0; 32] {
                    assert_eq!(e.body_hash, *h, "device {i}: {id:?} has other bytes");
                }
            }
            let c = dev.confirmed_dump().unwrap();
            if let Some(diff) = sdump.diff(&c) {
                panic!("device {i}: confirmed state differs from the server: {diff}");
            }
            assert_eq!(dev.confirmed_digest().unwrap(), sdig);
            assert!(dev.check_local_view().unwrap().is_none());
            let rj: BTreeSet<EventId> = dev.rejections().unwrap().iter().map(|r| r.event).collect();
            assert_eq!(rj, rejected, "device {i}: rejections differ");
            for e in &events {
                for c in &e.outcome.conflicts {
                    let key = RecordKey {
                        rtype: CONFLICT_TYPE,
                        id: inza_sync::event::conflict_id(&e.id, c.index),
                    };
                    assert!(dev.record(&key).unwrap().is_some(), "conflict not visible");
                }
            }
            for r in dev.outbox().unwrap() {
                assert!(r.acked_at.is_some() && r.in_confirmed, "outbox row {:?}", r.id);
            }
        }
    }
}

fn mutate_ok(ok: &mut SyncOk, m: &MutResp) {
    let n = ok.events.len();
    let ix = |i: &u8| *i as usize % n.max(1);
    match m {
        MutResp::DropEvent(i) if n > 0 => {
            ok.events.remove(ix(i));
        }
        MutResp::DupEvent(i) if n > 0 => {
            let e = ok.events[ix(i)].clone();
            ok.events.insert(ix(i), e);
        }
        MutResp::SwapEvents(a, b) if n > 0 => ok.events.swap(ix(a), ix(b)),
        MutResp::Seq(i, d) if n > 0 => {
            let e = &mut ok.events[ix(i)];
            e.seq = (e.seq as i64 + *d as i64).max(0) as u64;
        }
        MutResp::ClearBytes(i) if n > 0 => ok.events[ix(i)].bytes = None,
        MutResp::OtherBytes(i, j) if n > 0 => {
            let b = ok.events[ix(j)].bytes.clone();
            let e = &mut ok.events[ix(i)];
            e.bytes = b.clone();
            if let Some(b) = b {
                e.body_hash = inza_sync::types::blake3_hash(&b);
            }
        }
        MutResp::Hash(i) if n > 0 => ok.events[ix(i)].body_hash[0] ^= 1,
        MutResp::Pending(i) if n > 0 => ok.events[ix(i)].outcome = Outcome::pending(),
        MutResp::Reject(i) if n > 0 => ok.events[ix(i)].outcome = Outcome::rejected("fuzz"),
        MutResp::Applied(i, f) if n > 0 => {
            let o = &mut ok.events[ix(i)].outcome;
            o.status = OutcomeStatus::Applied;
            o.applied = f.iter().take(4).copied().collect();
        }
        MutResp::FromCursor(d) => {
            ok.from_cursor = (ok.from_cursor as i64 + *d as i64).max(0) as u64
        }
        MutResp::Epoch(e) => ok.epoch = Epoch(*e),
        MutResp::High(h) => ok.device_high_seq = *h % 64,
        MutResp::DropResult(i) if !ok.results.is_empty() => {
            let k = *i as usize % ok.results.len();
            ok.results.remove(k);
        }
        MutResp::ResultKind(i, k) if !ok.results.is_empty() => {
            let k2 = *i as usize % ok.results.len();
            ok.results[k2].1 = match k % 4 {
                0 => EventResult::Gap,
                1 => EventResult::Unsupported,
                2 => EventResult::DeviceIdClash,
                _ => EventResult::Stored {
                    seq: 1,
                    outcome: Outcome::applied(),
                },
            };
        }
        MutResp::ResultSeq(i, d) if !ok.results.is_empty() => {
            let k = *i as usize % ok.results.len();
            if let EventResult::Stored { seq, .. } = &mut ok.results[k].1 {
                *seq = (*seq as i64 + *d as i64).max(0) as u64;
            }
        }
        MutResp::Digest(d) => ok.digest = d.map(Digest),
        MutResp::Head(h) => ok.head = *h % 128,
        MutResp::Retired(h) => {
            if let Some(r) = ok.retired_high.first_mut() {
                r.1 = *h % 64;
            }
        }
        _ => {}
    }
}

fn step(w: &mut World, op: &Op) {
    match op {
        Op::Commit { dev, seed } => {
            let i = *dev as usize;
            let mut rng = Rng::new(*seed);
            let now = w.now();
            let (bodies, group) = workload::generate(&mut rng, w.d(i), now).unwrap();
            let r = w.d(i).commit(bodies, group).map(|_| ());
            w.after(i, r);
        }
        Op::Sync { dev } => {
            let i = *dev as usize;
            let now = w.now();
            let mut t = DirectTransport {
                server: &mut w.server,
                account: w.acct.clone(),
                now,
            };
            let r = w.devs[i].dev.as_mut().unwrap().sync(&mut t);
            if let Ok(rep) = &r {
                assert!(w.garbage || rep.repairs == 0, "a digest repair (a bug): {rep:?}");
            }
            w.after(i, r.map(|_| ()));
        }
        Op::Request { dev, fate } => {
            let i = *dev as usize;
            if w.d(i).needs_snapshot().unwrap() {
                let r = {
                    let now = w.now();
                    let mut t = DirectTransport {
                        server: &mut w.server,
                        account: w.acct.clone(),
                        now,
                    };
                    w.devs[i].dev.as_mut().unwrap().fetch_snapshot(&mut t)
                };
                w.after(i, r);
                return;
            }
            let req = roundtrip(&w.d(i).build_request().unwrap());
            let now = w.now();
            let resp = match w.server.handle_sync(&w.acct, &req, now) {
                Ok(r) => roundtrip(&r),
                Err(e) => panic!("server error on a device request: {e:?}"),
            };
            match fate {
                Fate::Lose => {}
                Fate::Hold => w.held.push((i, Held::Response(resp))),
                Fate::Deliver | Fate::Twice => {
                    let r = w.d(i).handle_response(resp.clone());
                    let r = w.next(i, r);
                    w.after(i, r);
                    if matches!(fate, Fate::Twice) {
                        let r = w.d(i).handle_response(resp);
                        let r = w.next(i, r);
                        w.after(i, r);
                    }
                }
            }
        }
        Op::DeliverHeld { index } => {
            if w.held.is_empty() {
                return;
            }
            let (i, h) = w.held.remove(*index as usize % w.held.len());
            let r = match h {
                Held::Response(r) => w.d(i).handle_response(r),
                Held::Live(m) => w.d(i).handle_live(m),
            };
            let r = w.next(i, r);
            w.after(i, r);
        }
        Op::Live { dev, from, fate } => {
            let i = *dev as usize;
            let st = w.d(i).state().unwrap();
            let id = st.device_id;
            let head = w.server.store.account_row(&w.acct).head_seq;
            let from = from.map_or(st.cursor, |f| f % (head + 2));
            let Ok(Some(msg)) = w.server.live_message(&w.acct, id, from) else {
                return;
            };
            let msg = roundtrip(&msg);
            match fate {
                Fate::Lose => {}
                Fate::Hold => w.held.push((i, Held::Live(msg))),
                Fate::Deliver | Fate::Twice => {
                    let r = w.d(i).handle_live(msg.clone());
                    if from != st.cursor {
                        assert!(
                            matches!(r, Ok(Next::Again)),
                            "a live message from another cursor applied: {r:?}"
                        );
                    }
                    let r = w.next(i, r);
                    w.after(i, r);
                    if matches!(fate, Fate::Twice) {
                        let r = w.d(i).handle_live(msg);
                        let r = w.next(i, r);
                        w.after(i, r);
                    }
                }
            }
        }
        Op::CrashAt { dev, point, skip } => {
            let i = *dev as usize;
            w.d(i).faults = Faults::at(POINTS[*point as usize % POINTS.len()], (*skip % 3) as u64);
        }
        Op::Restart { dev } => {
            let i = *dev as usize;
            w.restart(i);
        }
        Op::Reidentify { dev } => {
            let i = *dev as usize;
            let id = w.d(i).device_id().unwrap();
            let r = w.d(i).reidentify(id).map(|_| ());
            w.after(i, r);
        }
        Op::Time { ms } => {
            w.clock.fetch_add(*ms as i64, Ordering::Relaxed);
        }
        Op::ServerWrite { seed } => {
            let mut rng = Rng::new(*seed);
            let mut st = w.server.store.state(&w.acct);
            let hooks = w.server.hooks.clone();
            let bodies = workload::gen_server(&mut rng, &mut st, &hooks).unwrap();
            let now = w.now();
            w.server.write(&w.acct, bodies, false, now).expect("server write");
        }
        Op::Prune => {
            // Only within the outbox retention, so §9.3 holds.
            w.clock.fetch_add(2 * 24 * 3600 * 1000, Ordering::Relaxed);
            let now = w.now();
            if w.server.prune_log(&w.acct, now).unwrap() > 0 {
                w.pruned = true;
            }
        }
        Op::Mutated { dev, muts, live } => {
            w.garbage = true;
            let i = *dev as usize;
            let req = w.d(i).build_request().unwrap();
            let now = w.now();
            let Ok(resp) = w.server.handle_sync(&w.acct, &req, now) else {
                return;
            };
            let resp = match resp {
                SyncResponse::Ok(mut ok) => {
                    let mut reset = None;
                    for m in muts.iter().take(6) {
                        if let MutResp::Reset(k) = m {
                            reset = Some(*k);
                        }
                        mutate_ok(&mut ok, m);
                    }
                    if *live {
                        let r = w.d(i).handle_live(ok);
                        w.after(i, r.map(|_| ()));
                        return;
                    }
                    match reset {
                        Some(k) if k % 2 == 0 => SyncResponse::SnapshotRequired {
                            epoch: ok.epoch,
                            head: ok.head,
                        },
                        _ => SyncResponse::Ok(ok),
                    }
                }
                r => r,
            };
            let r = w.d(i).handle_response(resp).map(|_| ());
            w.after(i, r);
        }
        Op::RawResponse { dev, bytes } => {
            w.garbage = true;
            let i = *dev as usize;
            let _ = w.d(i).build_request();
            if let Ok(resp) = SyncResponse::from_cbor(bytes) {
                let r = w.d(i).handle_response(resp).map(|_| ());
                w.after(i, r);
            }
        }
        Op::RawLive { dev, bytes } => {
            w.garbage = true;
            let i = *dev as usize;
            if let Ok(msg) = SyncOk::from_cbor(bytes) {
                let r = w.d(i).handle_live(msg).map(|_| ());
                w.after(i, r);
            }
        }
        Op::Snapshot { dev, m } => {
            let i = *dev as usize;
            let now = w.now();
            let Ok(mut info) = w.server.snapshot_info(&w.acct, now) else {
                return;
            };
            let mut bytes = w
                .server
                .snapshot_range(&w.acct, &info.hash, 0, info.size)
                .unwrap();
            match m {
                SnapMut::None => {}
                SnapMut::Flip(f) => {
                    w.garbage = true;
                    for (p, v) in f.iter().take(8) {
                        if !bytes.is_empty() {
                            let k = *p as usize % bytes.len();
                            bytes[k] ^= v | 1;
                        }
                    }
                    info.hash = inza_sync::types::blake3_hash(&bytes);
                }
                SnapMut::Truncate(n) => {
                    w.garbage = true;
                    bytes.truncate(*n as usize % (bytes.len() + 1));
                    info.hash = inza_sync::types::blake3_hash(&bytes);
                }
                SnapMut::Garbage(g) => {
                    w.garbage = true;
                    bytes = g.clone();
                    info.hash = inza_sync::types::blake3_hash(&bytes);
                }
                SnapMut::Seq(s) => {
                    w.garbage = true;
                    info.seq = *s;
                }
                SnapMut::Digest(d) => {
                    w.garbage = true;
                    info.digest = Digest(*d);
                }
                SnapMut::Epoch(e) => {
                    w.garbage = true;
                    info.epoch = Epoch(*e);
                }
                SnapMut::CursorHash(h) => {
                    w.garbage = true;
                    info.cursor_hash = *h;
                }
            }
            let r = w.d(i).install_snapshot(&info, &bytes);
            if matches!(m, SnapMut::None) {
                // A real snapshot at head installs (§11).
                if let Err(e) = &r
                    && !matches!(e, inza_sync::Error::Crash(_))
                {
                    panic!("installing a real snapshot: {e}");
                }
            }
            w.after(i, r);
        }
        Op::Repair { dev, flips } => {
            let i = *dev as usize;
            if !flips.is_empty() {
                w.garbage = true;
            }
            let now = w.now();
            let mut t = BadItems {
                inner: DirectTransport {
                    server: &mut w.server,
                    account: w.acct.clone(),
                    now,
                },
                flips: flips.iter().take(4).copied().collect(),
            };
            let r = w.devs[i].dev.as_mut().unwrap().repair(&mut t);
            if let Ok(Some(rep)) = &r {
                assert!(w.garbage, "a repair without garbage (a bug): {rep:?}");
            }
            w.after(i, r.map(|_| ()));
        }
    }
}

fuzz_target!(|input: Input| {
    let mut w = World::new(input.snapshot_min);
    let n = input.ops.len().min(30);
    for (k, op) in input.ops.iter().take(n).enumerate() {
        step(&mut w, op);
        // The heal check at the end covers the last step of a clean run.
        w.check(k % 6 == 5 || (k + 1 == n && w.garbage));
    }
    if !w.garbage {
        w.heal_and_check();
    }
});
