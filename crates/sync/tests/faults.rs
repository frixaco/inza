//! Deterministic fault tests (SYNC_DESIGN §8.5, §14).
//!
//! - `crash_at_every_point`: every crash point that the code checks with
//!   `Faults::check` fails once in a small two-device scenario (commit,
//!   sync, pull, groups, rejections, conflicts, a device ID clash, a server
//!   restore with snapshot installs). Then the devices recover and the
//!   invariants of §14 hold.
//! - Message faults: lost requests and responses, duplicated and stale
//!   responses, live messages from another cursor, and a group split across
//!   batches whose last part is lost and sent again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use proptest::prelude::*;
use rusqlite::Connection;

use inza_sync::device::{Device, DeviceConfig, Next, Transport, import_db};
use inza_sync::event::{Body, conflict_id};
use inza_sync::fault::Faults;
use inza_sync::protocol::{
    BucketDigests, BucketItems, RepairReport, SnapshotInfo, SyncRequest, SyncResponse,
};
use inza_sync::server::{MemServerStore, Server, ServerConfig};
use inza_sync::sim::{CARD, DirectTransport, NOTE, TestEnv, bad_value, sim_hooks};
use inza_sync::state::{dump, state_digest};
use inza_sync::types::{AccountId, CONFLICT_TYPE, Epoch, EventId, Hash, RecordKey};
use inza_sync::{Error, Result};

const T0: i64 = 1_800_000_000_000;

fn acct() -> AccountId {
    AccountId("a".into())
}

fn server() -> Server<MemServerStore> {
    let cfg = ServerConfig {
        snapshot_min_events: 0,
        ..ServerConfig::default()
    };
    Server::new(
        MemServerStore::new(CARD, Epoch::from_postgres(1, 1)),
        sim_hooks(),
        cfg,
    )
}

fn val(s: &str) -> Vec<u8> {
    inza_sync::cbor::enc(ciborium_text(s))
}

fn ciborium_text(s: &str) -> ciborium::value::Value {
    ciborium::value::Value::Text(s.into())
}

fn note(id: &str) -> RecordKey {
    RecordKey::new(NOTE, id)
}

fn create(id: &str, front: &str) -> Body {
    Body::RecordCreate {
        key: note(id),
        fields: vec![(0, val("basic")), (1, val(front)), (2, val("back"))],
        tags: vec!["t".into()],
    }
}

/// One install: its device, and the ground truth of what it committed.
struct Node {
    dev: Option<Device>,
    seed: u64,
    known: BTreeMap<EventId, Hash>,
    reid_seen: usize,
}

/// A server and devices, with the checks of §14.
struct World {
    server: Server<MemServerStore>,
    clock: Arc<AtomicI64>,
    nodes: Vec<Node>,
    faults: Faults,
    backup: Option<MemServerStore>,
}

impl World {
    fn new(n: usize, faults: Faults) -> World {
        let mut w = World {
            server: server(),
            clock: Arc::new(AtomicI64::new(T0)),
            nodes: Vec::new(),
            faults,
            backup: None,
        };
        w.server.faults = w.faults.clone();
        for i in 0..n {
            w.add(
                Connection::open_in_memory().unwrap(),
                i as u64 + 1,
                BTreeMap::new(),
            );
        }
        w
    }

    fn open(&self, conn: Connection, seed: u64) -> Device {
        let mut d = Device::open(
            conn,
            sim_hooks(),
            DeviceConfig::default(),
            TestEnv::new(self.clock.clone(), seed),
        )
        .unwrap();
        d.faults = self.faults.clone();
        d
    }

    fn add(&mut self, conn: Connection, seed: u64, known: BTreeMap<EventId, Hash>) {
        let dev = self.open(conn, seed);
        self.nodes.push(Node {
            dev: Some(dev),
            seed,
            known,
            reid_seen: 0,
        });
    }

    fn d(&mut self, i: usize) -> &mut Device {
        self.nodes[i].dev.as_mut().unwrap()
    }

    fn now(&self) -> i64 {
        self.clock.load(Ordering::Relaxed)
    }

    fn tick(&self) {
        self.clock.fetch_add(1000, Ordering::Relaxed);
    }

    /// A process restart: the device opens its database again.
    fn restart(&mut self, i: usize) {
        let d = self.nodes[i].dev.take().unwrap();
        let conn = d.into_connection();
        self.nodes[i].seed += 1000;
        let d = self.open(conn, self.nodes[i].seed);
        self.nodes[i].dev = Some(d);
    }

    fn harvest(&mut self, i: usize) {
        let n = &mut self.nodes[i];
        let dev = n.dev.as_ref().unwrap();
        let log = dev.reid_log().unwrap();
        for (old, _) in &log[n.reid_seen.min(log.len())..] {
            n.known.remove(old);
        }
        n.reid_seen = log.len();
        for r in dev.outbox().unwrap() {
            if r.acked_at.is_none() {
                n.known.insert(r.id, r.body_hash);
            } else {
                n.known.entry(r.id).or_insert(r.body_hash);
            }
        }
    }

    /// Handles the result of a device call: an injected crash restarts the
    /// device; a crashed server is a network error for the device.
    fn done<T>(&mut self, i: usize, r: Result<T>) -> Option<T> {
        let out = match r {
            Ok(v) => Some(v),
            Err(Error::Crash(_)) => {
                self.restart(i);
                None
            }
            Err(Error::Storage(m)) if m.contains("Crash") => None,
            Err(e) => panic!("device {i}: {e}"),
        };
        self.harvest(i);
        out
    }

    fn commit(&mut self, i: usize, bodies: Vec<Body>, group: bool) {
        self.tick();
        let r = self.d(i).commit(bodies, group).map(|_| ());
        self.done(i, r);
    }

    fn sync(&mut self, i: usize) -> bool {
        self.tick();
        let now = self.now();
        let mut t = DirectTransport {
            server: &mut self.server,
            account: acct(),
            now,
        };
        let r = self.nodes[i].dev.as_mut().unwrap().sync(&mut t);
        let r = self.done(i, r);
        if let Some(rep) = &r {
            assert_eq!(rep.repairs, 0, "device {i} needed a digest repair: {rep:?}");
        }
        r.is_some_and(|r| r.done)
    }

    fn edit(&mut self, i: usize, id: &str, f: u32, v: &str) {
        let Ok(b) = self.d(i).edit_body(&note(id), vec![(f, val(v))]) else {
            return;
        };
        self.commit(i, vec![b], false);
    }

    /// A copy of a device's database as a new install (§9.4).
    fn copy(&mut self, i: usize) {
        let bytes = self.d(i).export_db().unwrap();
        let known = self.nodes[i].known.clone();
        let seed = self.nodes[i].seed + 77;
        self.add(import_db(&bytes).unwrap(), seed, known);
        let last = self.nodes.len() - 1;
        self.nodes[last].reid_seen = self.nodes[i].reid_seen;
    }

    fn backup(&mut self) {
        self.backup = Some(self.server.store.clone());
    }

    /// A point-in-time restore: the backup with a new epoch (§9.2).
    fn restore(&mut self, epoch: u32) {
        let b = self.backup.take().unwrap();
        self.server.store = b;
        self.server.store.set_epoch(Epoch::from_postgres(1, epoch));
        self.server.clear_caches();
    }

    /// No faults, then sync every device until nothing changes.
    fn heal(&mut self) {
        self.faults = Faults::none();
        self.server.faults = Faults::none();
        for n in &mut self.nodes {
            n.dev.as_mut().unwrap().faults = Faults::none();
        }
        for _ in 0..12 {
            let head = self.server.store.account_row(&acct()).head_seq;
            let mut all = true;
            for i in 0..self.nodes.len() {
                all &= self.sync(i) || self.sync(i);
            }
            let unacked: usize = (0..self.nodes.len())
                .map(|i| self.nodes[i].dev.as_ref().unwrap().unacked().unwrap())
                .sum();
            if all && unacked == 0 && head == self.server.store.account_row(&acct()).head_seq {
                return;
            }
        }
        panic!("no convergence");
    }

    /// The invariants of §14.
    fn check(&mut self, what: &str) {
        let a = acct();
        let store = &self.server.store;
        let events = store.events(&a);
        let mut rejected = BTreeSet::new();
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
        let mut ss = store.state(&a);
        let sdump = dump(&mut ss).unwrap();
        let sdig = state_digest(&mut ss).unwrap();
        for (i, n) in self.nodes.iter().enumerate() {
            let dev = n.dev.as_ref().unwrap();
            // 1. Every committed event is on the server, with a final
            // outcome.
            for (id, h) in &n.known {
                let e = store
                    .event_by_id(&a, id)
                    .unwrap_or_else(|| panic!("{what}: device {i}: {id:?} is not on the server"));
                assert_eq!(
                    e.body_hash, *h,
                    "{what}: device {i}: {id:?} has other bytes"
                );
                if e.outcome.is_pending() {
                    assert!(
                        events.iter().any(|x| x.group_id == e.group_id
                            && x.group_end
                            && x.outcome.member(x.id.device, id).is_some()),
                        "{what}: device {i}: {id:?} has no final outcome"
                    );
                }
            }
            // 2. The same digest as the server.
            if let Some(d) = sdump.diff(&dev.confirmed_dump().unwrap()) {
                panic!("{what}: device {i}: confirmed state differs (left: server): {d}");
            }
            assert_eq!(dev.confirmed_digest().unwrap(), sdig, "{what}: device {i}");
            assert_eq!(dev.check_digest().unwrap(), None, "{what}: device {i}");
            // 3. Local view = confirmed + outbox.
            assert_eq!(dev.check_local_view().unwrap(), None, "{what}: device {i}");
            // 4. Every rejection and conflict is visible.
            let rj: BTreeSet<EventId> = dev.rejections().unwrap().iter().map(|r| r.event).collect();
            assert_eq!(rj, rejected, "{what}: device {i}: rejections");
            for e in &events {
                for c in &e.outcome.conflicts {
                    let key = RecordKey {
                        rtype: CONFLICT_TYPE,
                        id: conflict_id(&e.id, c.index),
                    };
                    assert!(
                        dev.record(&key).unwrap().is_some(),
                        "{what}: device {i}: conflict not visible"
                    );
                }
            }
            for r in dev.outbox().unwrap() {
                assert!(
                    r.acked_at.is_some() && r.in_confirmed,
                    "{what}: device {i}: outbox row {:?} not confirmed",
                    r.id
                );
            }
        }
        assert!(self.server.repairs.is_empty(), "{what}: repairs reported");
    }
}

/// A scenario that passes every crash point: commits (single and group),
/// syncs, pulls, a rejection, a conflict, a device ID clash (copied
/// database), and a server restore (reset, snapshot install).
fn scenario(w: &mut World) {
    w.commit(0, vec![create("n1", "a")], false);
    w.sync(0);
    w.sync(1);
    // A conflict and a rejection.
    w.edit(0, "n1", 1, "A");
    w.edit(1, "n1", 1, "B");
    w.commit(1, vec![create("bad", "x")], false);
    let b = Body::RecordCreate {
        key: note("rej"),
        fields: vec![(0, val("basic")), (1, bad_value())],
        tags: vec![],
    };
    w.commit(1, vec![b], false);
    w.sync(0);
    w.sync(1);
    w.sync(0);
    // A group.
    w.commit(
        0,
        vec![create("g1", "1"), create("g2", "2"), create("g3", "3")],
        true,
    );
    w.backup();
    w.sync(0);
    w.sync(1);
    // A device ID clash: install 2 is a copy of install 0 (§9.4).
    w.copy(0);
    w.commit(0, vec![create("c0", "zero")], false);
    w.commit(2, vec![create("c2", "two")], false);
    w.sync(0);
    w.sync(2);
    w.sync(2);
    w.sync(1);
    // A server restore to the backup: reset, re-send, snapshot (§9.2).
    w.restore(2);
    w.commit(1, vec![create("after", "r")], false);
    for i in 0..3 {
        w.sync(i);
    }
    w.edit(2, "n1", 2, "late");
    for i in 0..3 {
        w.sync(i);
    }
}

/// Every name passed to `Faults::check` in the crate's sources.
fn crash_points() -> BTreeSet<String> {
    fn walk(dir: &std::path::Path, out: &mut BTreeSet<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let s = std::fs::read_to_string(&p).unwrap();
                for part in s.split("faults.check(\"").skip(1) {
                    out.insert(part.split('"').next().unwrap().to_string());
                }
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut out,
    );
    out
}

#[test]
fn scenario_without_faults_converges() {
    let mut w = World::new(2, Faults::none());
    scenario(&mut w);
    w.heal();
    w.check("no faults");
}

#[test]
fn crash_at_every_point() {
    let points = crash_points();
    assert!(points.len() >= 15, "{points:?}");
    for p in &points {
        let p: &'static str = Box::leak(p.clone().into_boxed_str());
        let mut fired = 0;
        for skip in 0..4 {
            let f = Faults::at(p, skip);
            let mut w = World::new(2, f.clone());
            scenario(&mut w);
            fired += f.crashes();
            w.heal();
            w.check(&format!("crash at {p} (pass {skip})"));
        }
        assert!(fired > 0, "the scenario never passes {p}");
    }
}

// ---- message faults ----

/// A transport that runs a closure on each sync request and response.
struct Faulty<'a, F: FnMut(&SyncRequest, &mut Server<MemServerStore>) -> Result<SyncResponse>> {
    server: &'a mut Server<MemServerStore>,
    f: F,
}

impl<F: FnMut(&SyncRequest, &mut Server<MemServerStore>) -> Result<SyncResponse>> Transport
    for Faulty<'_, F>
{
    fn sync(&mut self, req: &SyncRequest) -> Result<SyncResponse> {
        (self.f)(req, self.server)
    }
    fn snapshot_info(&mut self) -> Result<SnapshotInfo> {
        Ok(self.server.snapshot_info(&acct(), T0).unwrap())
    }
    fn snapshot_range(&mut self, h: &Hash, o: u64, l: u64) -> Result<Vec<u8>> {
        Ok(self.server.snapshot_range(&acct(), h, o, l).unwrap())
    }
    fn bucket_digests(&mut self) -> Result<BucketDigests> {
        Ok(self.server.bucket_digests(&acct()).unwrap())
    }
    fn bucket_items(&mut self, b: &[u8]) -> Result<BucketItems> {
        Ok(self.server.bucket_items(&acct(), b).unwrap())
    }
    fn report_repair(&mut self, r: &RepairReport) -> Result<()> {
        self.server.report_repair(&acct(), r.clone());
        Ok(())
    }
}

fn call(s: &mut Server<MemServerStore>, req: &SyncRequest) -> SyncResponse {
    s.handle_sync(&acct(), req, T0).unwrap()
}

#[test]
fn lost_request_and_lost_response_are_retried_with_the_same_results() {
    let mut w = World::new(2, Faults::none());
    w.commit(0, vec![create("n1", "a"), create("n2", "b")], false);
    // The request is lost.
    {
        let mut t = Faulty {
            server: &mut w.server,
            f: |_: &SyncRequest, _: &mut Server<MemServerStore>| Err(Error::Network("lost".into())),
        };
        assert!(w.nodes[0].dev.as_mut().unwrap().sync(&mut t).is_err());
    }
    assert!(w.server.store.events(&acct()).is_empty());
    // The response is lost: the server stored the batch.
    let mut first = None;
    {
        let mut t = Faulty {
            server: &mut w.server,
            f: |req: &SyncRequest, s: &mut Server<MemServerStore>| {
                first = Some(call(s, req));
                Err(Error::Network("lost".into()))
            },
        };
        assert!(w.nodes[0].dev.as_mut().unwrap().sync(&mut t).is_err());
    }
    assert_eq!(w.server.store.events(&acct()).len(), 2);
    assert_eq!(w.d(0).unacked().unwrap(), 2);
    // The retry sends the same events and gets the same results.
    let req = w.d(0).build_request().unwrap();
    assert_eq!(req.batch.len(), 2);
    let again = call(&mut w.server, &req);
    let (SyncResponse::Ok(a), Some(SyncResponse::Ok(b))) = (&again, &first) else {
        panic!()
    };
    assert_eq!(a.results, b.results);
    assert_eq!(w.server.store.events(&acct()).len(), 2);
    w.d(0).handle_response(again).unwrap();
    w.heal();
    w.check("lost request and response");
}

#[test]
fn duplicated_and_stale_responses_are_dropped() {
    let mut w = World::new(2, Faults::none());
    w.commit(1, vec![create("other", "o")], false);
    w.sync(1);
    w.commit(0, vec![create("n1", "a")], false);
    let r1 = {
        let req = w.d(0).build_request().unwrap();
        call(&mut w.server, &req)
    };
    // The response arrives twice.
    assert_ne!(w.d(0).handle_response(r1.clone()).unwrap(), Next::Snapshot);
    let before = (w.d(0).confirmed_dump().unwrap(), w.d(0).state().unwrap());
    assert_eq!(w.d(0).handle_response(r1.clone()).unwrap(), Next::Again);
    assert_eq!(
        (w.d(0).confirmed_dump().unwrap(), w.d(0).state().unwrap()),
        before
    );
    // A stale response after a newer one: request A is answered late, after
    // request B was answered and applied.
    w.commit(0, vec![create("n2", "b")], false);
    let ra = {
        let req = w.d(0).build_request().unwrap();
        call(&mut w.server, &req)
    };
    w.commit(1, vec![create("other2", "o")], false);
    w.sync(1);
    let rb = {
        let req = w.d(0).build_request().unwrap();
        call(&mut w.server, &req)
    };
    w.d(0).handle_response(rb).unwrap();
    let before = (w.d(0).confirmed_dump().unwrap(), w.d(0).state().unwrap());
    assert_eq!(w.d(0).handle_response(ra).unwrap(), Next::Again);
    assert_eq!(w.d(0).handle_response(r1).unwrap(), Next::Again);
    assert_eq!(
        (w.d(0).confirmed_dump().unwrap(), w.d(0).state().unwrap()),
        before
    );
    w.heal();
    w.check("duplicated and stale responses");
}

#[test]
fn live_message_from_another_cursor_is_dropped() {
    let mut w = World::new(2, Faults::none());
    w.commit(1, vec![create("n1", "a")], false);
    w.sync(1);
    w.sync(0);
    let id = w.d(0).device_id().unwrap();
    let cursor = w.d(0).state().unwrap().cursor;
    w.commit(1, vec![create("n2", "b")], false);
    w.sync(1);
    for from in [0, cursor.saturating_sub(1), cursor + 1] {
        if from == cursor {
            continue;
        }
        if let Some(msg) = w.server.live_message(&acct(), id, from).unwrap() {
            let before = w.d(0).confirmed_dump().unwrap();
            assert_eq!(w.d(0).handle_live(msg).unwrap(), Next::Again);
            assert_eq!(w.d(0).confirmed_dump().unwrap(), before);
        }
    }
    // The message from the device cursor applies.
    let msg = w.server.live_message(&acct(), id, cursor).unwrap().unwrap();
    assert_eq!(w.d(0).handle_live(msg.clone()).unwrap(), Next::Done);
    assert!(w.d(0).record(&note("n2")).unwrap().is_some());
    // The same message again is from an old cursor now.
    assert_eq!(w.d(0).handle_live(msg).unwrap(), Next::Again);
    w.heal();
    w.check("live message");
}

/// A group larger than one batch (§5.3, §8.6): the last part is lost and
/// sent again. Until the group is complete, no replica applies it.
#[test]
fn group_split_across_batches_with_the_last_part_lost() {
    let mut w = World::new(2, Faults::none());
    let big = |i: usize| Body::RecordCreate {
        key: note(&format!("big{i}")),
        fields: vec![
            (0, val("basic")),
            (
                1,
                inza_sync::cbor::enc(ciborium::value::Value::Bytes(vec![i as u8; 400 * 1024])),
            ),
        ],
        tags: vec![],
    };
    w.commit(0, (0..3).map(big).collect(), true);
    // Batch 1 holds two members; batch 2 the last event.
    let req1 = w.d(0).build_request().unwrap();
    assert_eq!(req1.batch.len(), 2);
    let r1 = call(&mut w.server, &req1);
    assert_eq!(w.d(0).handle_response(r1).unwrap(), Next::Again);
    let req2 = w.d(0).build_request().unwrap();
    assert_eq!(req2.batch.len(), 1);
    // The other device pulls the pending members: nothing applies yet.
    w.sync(1);
    assert!(w.d(1).record(&note("big0")).unwrap().is_none());
    assert_eq!(w.d(1).pending_ids().unwrap().len(), 2);
    // The last part is lost on the way to the server, then its response.
    let _ = call(&mut w.server, &req2);
    let req3 = w.d(0).build_request().unwrap();
    assert_eq!(req3.batch, req2.batch);
    let r3 = call(&mut w.server, &req3);
    w.d(0).handle_response(r3).unwrap();
    w.heal();
    w.check("split group");
    for i in 0..3 {
        assert!(w.d(1).record(&note(&format!("big{i}"))).unwrap().is_some());
    }
    assert!(w.d(1).pending_ids().unwrap().is_empty());
}

// ---- random message fates (proptest) ----

#[derive(Clone, Debug)]
enum Step {
    Commit(usize, u8),
    /// A request whose answer is delivered (0), lost (1), delivered twice
    /// (2), or held back (3).
    Request(usize, u8),
    DeliverHeld(usize),
    Live(usize, bool),
    Restart(usize),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    prop::collection::vec(
        prop_oneof![
            (0..2usize, any::<u8>()).prop_map(|(d, v)| Step::Commit(d, v)),
            (0..2usize, 0..4u8).prop_map(|(d, f)| Step::Request(d, f)),
            (0..4usize).prop_map(Step::DeliverHeld),
            (0..2usize, any::<bool>()).prop_map(|(d, s)| Step::Live(d, s)),
            (0..2usize).prop_map(Step::Restart),
        ],
        1..40,
    )
}

fn follow(w: &mut World, i: usize, n: Result<Next>) {
    match n {
        Ok(Next::Repair) => panic!("device {i} needs a digest repair"),
        Ok(Next::Reidentify(d)) => {
            let r = w.d(i).reidentify(d).map(|_| ());
            w.done(i, r);
        }
        r => {
            w.done(i, r);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Lost, duplicated, late, and out-of-order answers and live messages,
    /// and restarts, in any order: after a sync with no faults, the
    /// invariants of §14 hold.
    #[test]
    fn random_message_fates_converge(steps in steps()) {
        let mut w = World::new(2, Faults::none());
        let mut held: Vec<(usize, SyncResponse)> = Vec::new();
        let ids = ["n0", "n1", "n2"];
        for s in steps {
            match s {
                Step::Commit(d, v) => {
                    let id = ids[v as usize % 3];
                    if w.d(d).record(&note(id)).unwrap().is_some() {
                        w.edit(d, id, 1 + (v as u32 % 2), &format!("v{v}"));
                    } else {
                        w.commit(d, vec![create(id, &format!("v{v}"))], v % 5 == 0);
                    }
                }
                Step::Request(d, fate) => {
                    if w.d(d).needs_snapshot().unwrap() {
                        w.sync(d);
                        continue;
                    }
                    let req = w.d(d).build_request().unwrap();
                    let resp = call(&mut w.server, &req);
                    match fate {
                        0 => { let r = w.d(d).handle_response(resp); follow(&mut w, d, r) }
                        1 => {}
                        2 => {
                            let r = w.d(d).handle_response(resp.clone());
                            follow(&mut w, d, r);
                            let r = w.d(d).handle_response(resp);
                            follow(&mut w, d, r);
                        }
                        _ => held.push((d, resp)),
                    }
                }
                Step::DeliverHeld(k) => {
                    if !held.is_empty() {
                        let (d, resp) = held.remove(k % held.len());
                        let r = w.d(d).handle_response(resp);
                        follow(&mut w, d, r);
                    }
                }
                Step::Live(d, stale) => {
                    let st = w.d(d).state().unwrap();
                    let from = if stale { st.cursor.saturating_sub(1) } else { st.cursor };
                    if let Some(msg) = w.server.live_message(&acct(), st.device_id, from).unwrap() {
                        let r = w.d(d).handle_live(msg);
                        if from != st.cursor {
                            prop_assert!(matches!(r, Ok(Next::Again)));
                        }
                        follow(&mut w, d, r);
                    }
                }
                Step::Restart(d) => w.restart(d),
            }
            for i in 0..2 {
                prop_assert_eq!(w.d(i).check_local_view().unwrap(), None);
                prop_assert_eq!(w.d(i).check_digest().unwrap(), None);
            }
        }
        w.heal();
        w.check("random message fates");
    }
}
