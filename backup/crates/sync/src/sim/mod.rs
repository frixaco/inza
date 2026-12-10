//! Deterministic simulation (§14).
//!
//! One process runs the server (in-memory store) and N devices (in-memory
//! SQLite), with simulated time, network, and storage. A seeded RNG drives
//! a random workload and injects faults:
//!
//! - lost requests and responses, duplicated requests, late and duplicated
//!   live messages;
//! - crashes at every device transaction boundary (inside, before commit,
//!   after commit) and at the server commit (before, after);
//! - clock skew, including clocks far in the future (clock guard);
//! - device ID clashes (a device's database copied to a new install);
//! - server restores (the store rolled back to an earlier backup, with a
//!   new epoch), failovers that lose the last commits but keep the epoch
//!   (detected only by `cursor_hash` and `device_high_seq`, §9.2), and
//!   server rollbacks (the server stops knowing a kind);
//! - large field values (batches and responses split at 1 MiB, §8.6) and
//!   media references (server reference counts, §10);
//! - old device builds that do not know a kind, log pruning, snapshots,
//!   writes by the server device (MCP).
//!
//! After the run, the faults stop and every device syncs until nothing
//! changes. Then the four invariants of §14 are checked, and also that the
//! stored digests match the items, that no device needed a digest repair
//! (each repair is a bug), and that pending groups agree. Every failure
//! names its seed.

pub mod workload;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use rusqlite::Connection;

use crate::device::{Device, DeviceConfig, Env, Next, Transport, import_db};
use crate::error::{Error, Result};
use crate::event::Kind;
use crate::fault::{Faults, Rng};
use crate::hooks::{Hooks, MediaRefs, RejectValues, ReplayReview, Schema};
use crate::protocol::{
    BucketDigests, BucketItems, Message, RepairReport, SnapshotInfo, SyncOk, SyncRequest,
    SyncResponse,
};
use crate::record::Record;
use crate::server::live::end_cursor;
use crate::server::{LiveHub, MemServerStore, Server, ServerConfig, ServerError, ServerStore};
use crate::state::{dump, record_media_refs, state_digest};
use crate::types::{AccountId, Epoch, EventId, Hash, RecordId, RecordKey};
use crate::wire;

/// Record types of the simulated domain.
pub const NOTE: u16 = 1;
pub const CARD: u16 = 2;
pub const DECK: u16 = 3;
/// Records that only the device that created them changes (fresh random
/// IDs, never picked by other workload ops). A conflict or rejection on one
/// is a bug, unless a server restore made a base stale (§9.2).
pub const PRIVATE: u16 = 4;
/// The note type field of notes.
pub const NOTE_TYPE_FIELD: u32 = 0;

const DAY: i64 = 24 * 3600 * 1000;
const START_TIME: i64 = 1_800_000_000_000;

/// The value that the simulation's validator rejects.
pub fn bad_value() -> Vec<u8> {
    crate::cbor::enc(ciborium::value::Value::Text("bad".into()))
}

/// A field value that references a media blob: the CBOR byte string
/// `m:` + SHA-256.
pub fn media_value(sha: &Hash) -> Vec<u8> {
    let mut b = b"m:".to_vec();
    b.extend_from_slice(sha);
    crate::cbor::enc(ciborium::value::Value::Bytes(b))
}

struct SimMedia;

impl MediaRefs for SimMedia {
    fn refs(&self, _: crate::types::RecordType, _: u32, v: &[u8]) -> Vec<Hash> {
        match crate::cbor::from_bytes(v) {
            Ok(ciborium::value::Value::Bytes(b)) if b.len() == 34 && b.starts_with(b"m:") => {
                vec![b[2..].try_into().expect("32 bytes")]
            }
            _ => Vec::new(),
        }
    }
}

/// The hooks of the simulated domain: notes with a type field, cards,
/// decks; a validator that rejects one value; an order-sensitive memory
/// replay; media references ([`media_value`]).
pub fn sim_hooks() -> Hooks {
    Hooks::new(Schema::new(CARD).with_type_field(NOTE, NOTE_TYPE_FIELD))
        .with_validator(RejectValues {
            bad: vec![bad_value()],
        })
        .with_media(SimMedia)
        .with_replay(|card: &RecordId, reviews: &[ReplayReview<'_>]| {
            let mut h = blake3::Hasher::new();
            h.update(&card.0);
            for r in reviews {
                h.update(&r.id.to_bytes());
                h.update(&r.time.to_be_bytes());
                h.update(&[r.grade]);
            }
            Some(h.finalize().as_bytes()[..8].to_vec())
        })
}

/// Settings of one run.
#[derive(Clone, Debug)]
pub struct SimConfig {
    pub seed: u64,
    pub steps: usize,
    pub devices: usize,
    /// Check the local view invariant after every this many steps (0: only
    /// at the end).
    pub check_every: usize,
}

impl SimConfig {
    /// A configuration derived from the seed.
    pub fn from_seed(seed: u64, steps: usize) -> SimConfig {
        let mut r = Rng::new(seed ^ 0x5eed);
        SimConfig {
            seed,
            steps,
            devices: 2 + r.below(3) as usize,
            check_every: 25,
        }
    }
}

/// Counters of one run.
#[derive(Clone, Debug, Default)]
pub struct SimStats {
    pub steps: usize,
    pub local_commits: usize,
    pub syncs: usize,
    pub sync_errors: usize,
    pub device_crashes: usize,
    pub server_crashes: usize,
    pub lost_requests: usize,
    pub lost_responses: usize,
    pub dup_requests: usize,
    pub live_messages: usize,
    pub live_dropped: usize,
    pub late_delivered: usize,
    pub device_copies: usize,
    pub reidentified: usize,
    pub server_restores: usize,
    /// Failovers that lost commits but kept the epoch.
    pub failovers: usize,
    pub server_rollbacks: usize,
    pub snapshots: usize,
    pub server_writes: usize,
    pub prunes: usize,
    pub new_devices: usize,
    pub events: u64,
    pub rejections: usize,
    pub conflicts: usize,
    pub heal_rounds: usize,
    /// Media blobs referenced at the end.
    pub media_blobs: usize,
}

impl SimStats {
    pub fn add(&mut self, o: &SimStats) {
        macro_rules! a { ($($f:ident),*) => { $( self.$f += o.$f; )* } }
        a!(
            steps,
            local_commits,
            syncs,
            sync_errors,
            device_crashes,
            server_crashes,
            lost_requests,
            lost_responses,
            dup_requests,
            live_messages,
            live_dropped,
            late_delivered,
            device_copies,
            reidentified,
            server_restores,
            failovers,
            server_rollbacks,
            snapshots,
            server_writes,
            prunes,
            new_devices,
            events,
            rejections,
            conflicts,
            heal_rounds,
            media_blobs
        );
    }
}

/// A failed run.
#[derive(Clone, Debug)]
pub struct SimFailure {
    pub seed: u64,
    pub steps: usize,
    pub message: String,
    pub trace: Vec<String>,
}

impl fmt::Display for SimFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "simulation failed, seed {}: {}", self.seed, self.message)?;
        writeln!(
            f,
            "reproduce: INZA_SIM_SEED={} INZA_SIM_STEPS={} cargo test -p inza-sync --release --test sim sim_one_seed -- --ignored --nocapture",
            self.seed, self.steps
        )?;
        writeln!(f, "last actions:")?;
        for t in &self.trace {
            writeln!(f, "  {t}")?;
        }
        Ok(())
    }
}

/// Fault and action probabilities, varied per seed.
#[derive(Clone, Debug)]
struct Profile {
    req_lost: f64,
    resp_lost: f64,
    dup: f64,
    late: f64,
    live_drop: f64,
    device_crash_point: f64,
    server_crash: f64,
    copy: f64,
    restore: f64,
    rollback: f64,
    skew: f64,
    new_device: f64,
    old_build: f64,
    prune: f64,
    server_write: f64,
    time_jump: f64,
    socket: f64,
}

impl Profile {
    fn random(r: &mut Rng) -> Profile {
        let mut p = |hi: f64| {
            if r.chance(0.2) {
                0.0
            } else {
                hi * (r.below(1000) as f64 / 1000.0)
            }
        };
        Profile {
            req_lost: p(0.15),
            resp_lost: p(0.2),
            dup: p(0.1),
            late: p(0.5),
            live_drop: p(0.3),
            device_crash_point: p(0.03),
            server_crash: p(0.1),
            copy: p(0.01),
            restore: p(0.01),
            rollback: p(0.01),
            skew: p(0.02),
            new_device: p(0.005),
            old_build: p(0.3),
            prune: p(0.01),
            server_write: p(0.05),
            time_jump: p(0.01),
            socket: p(0.05),
        }
    }

    fn quiet() -> Profile {
        Profile {
            req_lost: 0.0,
            resp_lost: 0.0,
            dup: 0.0,
            late: 0.0,
            live_drop: 0.0,
            device_crash_point: 0.0,
            server_crash: 0.0,
            copy: 0.0,
            restore: 0.0,
            rollback: 0.0,
            skew: 0.0,
            new_device: 0.0,
            old_build: 0.0,
            prune: 0.0,
            server_write: 0.0,
            time_jump: 0.0,
            socket: 0.0,
        }
    }
}

struct SimEnv {
    clock: Arc<AtomicI64>,
    skew: Arc<AtomicI64>,
    rng: Rng,
}

impl Env for SimEnv {
    fn now_ms(&mut self) -> i64 {
        self.clock.load(Ordering::Relaxed) + self.skew.load(Ordering::Relaxed)
    }

    fn random_u64(&mut self) -> u64 {
        self.rng.next_u64()
    }
}

struct SimDevice {
    name: String,
    dev: Option<Device>,
    /// Ground truth: every event this device committed, by current ID.
    known: BTreeMap<EventId, Hash>,
    reid_seen: usize,
    skew: Arc<AtomicI64>,
    backoff: wire::Backoff,
    backoff_until: i64,
    socket: bool,
    old_build: bool,
}

struct Late {
    device: usize,
    at: i64,
    msg: SyncOk,
}

fn full_supported() -> BTreeSet<(u16, u8)> {
    Kind::ALL
        .iter()
        .map(|k| (*k as u16, k.current_version()))
        .collect()
}

fn old_supported() -> BTreeSet<(u16, u8)> {
    let mut s = full_supported();
    s.remove(&(Kind::FsrsParamsSet as u16, 1));
    s
}

/// The simulated network between one device and the server.
struct Net<'a> {
    server: &'a mut Server<MemServerStore>,
    live: &'a mut LiveHub,
    rng: &'a mut Rng,
    prof: &'a Profile,
    stats: &'a mut SimStats,
    late: &'a mut Vec<Late>,
    account: &'a AccountId,
    now: i64,
    device: usize,
    socket: bool,
    bug: &'a mut Option<String>,
}

fn net_err(s: &str) -> Error {
    Error::Network(s.to_string())
}

fn roundtrip<M: Message>(m: &M) -> Result<M> {
    let b = wire::encode(m);
    wire::decode(b.content_type, &b.bytes)
}

impl Net<'_> {
    fn server_err(&mut self, e: ServerError) -> Error {
        match e {
            ServerError::Internal(Error::Crash(_)) => {
                self.stats.server_crashes += 1;
                net_err("server crashed")
            }
            ServerError::Internal(e) => {
                if self.bug.is_none() {
                    *self.bug = Some(format!("server internal error: {e}"));
                }
                net_err("server error")
            }
            other => Error::Http {
                status: other.http_status(),
                retry_after_ms: match other {
                    ServerError::TooManyRequests { retry_after_ms } => Some(retry_after_ms),
                    _ => None,
                },
            },
        }
    }

    fn call(&mut self, req: &SyncRequest) -> Result<SyncResponse> {
        match self.server.handle_sync(self.account, req, self.now) {
            Ok(r) => Ok(r),
            Err(e) => Err(self.server_err(e)),
        }
    }

    fn flaky(&mut self) -> Result<()> {
        if self.rng.chance(self.prof.req_lost / 2.0) {
            self.stats.lost_requests += 1;
            return Err(net_err("lost"));
        }
        Ok(())
    }
}

impl Transport for Net<'_> {
    fn sync(&mut self, req: &SyncRequest) -> Result<SyncResponse> {
        let req = roundtrip(req)?;
        if self.rng.chance(self.prof.req_lost) {
            self.stats.lost_requests += 1;
            return Err(net_err("request lost"));
        }
        let mut resp = self.call(&req)?;
        if self.rng.chance(self.prof.dup) {
            // The request arrives twice; the device sees the second answer.
            // A retry gets the original results, with the same seqs,
            // rejections, and conflict IDs (§8.2).
            self.stats.dup_requests += 1;
            let first = resp;
            resp = self.call(&req)?;
            if let (SyncResponse::Ok(a), SyncResponse::Ok(b)) = (&first, &resp)
                && a.results != b.results
                && self.bug.is_none()
            {
                *self.bug = Some(format!(
                    "a retried request got other results (§8.2): {:?}, then {:?}",
                    a.results, b.results
                ));
            }
        }
        if let SyncResponse::Ok(ok) = &resp
            && self.socket
        {
            self.live
                .synced(self.account, req.device_id, end_cursor(ok));
        }
        if self.rng.chance(self.prof.resp_lost) {
            self.stats.lost_responses += 1;
            if let SyncResponse::Ok(ok) = &resp
                && self.rng.chance(self.prof.late)
            {
                let at = self.now + self.rng.range(0, 60_000);
                self.late.push(Late {
                    device: self.device,
                    at,
                    msg: ok.clone(),
                });
            }
            return Err(net_err("response lost"));
        }
        roundtrip(&resp)
    }

    fn snapshot_info(&mut self) -> Result<SnapshotInfo> {
        self.flaky()?;
        let r = self
            .server
            .snapshot_info(self.account, self.now)
            .map_err(|e| self.server_err(e))?;
        roundtrip(&r)
    }

    fn snapshot_range(&mut self, hash: &Hash, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.flaky()?;
        self.server
            .snapshot_range(self.account, hash, offset, len)
            .map_err(|e| self.server_err(e))
    }

    fn bucket_digests(&mut self) -> Result<BucketDigests> {
        self.flaky()?;
        let r = self
            .server
            .bucket_digests(self.account)
            .map_err(|e| self.server_err(e))?;
        roundtrip(&r)
    }

    fn bucket_items(&mut self, buckets: &[u8]) -> Result<BucketItems> {
        self.flaky()?;
        let r = self
            .server
            .bucket_items(self.account, buckets)
            .map_err(|e| self.server_err(e))?;
        roundtrip(&r)
    }

    fn report_repair(&mut self, report: &RepairReport) -> Result<()> {
        self.server.report_repair(self.account, roundtrip(report)?);
        Ok(())
    }
}

/// One simulation run.
pub struct Sim {
    seed: u64,
    rng: Rng,
    prof: Profile,
    clock: Arc<AtomicI64>,
    hooks: Hooks,
    account: AccountId,
    server: Server<MemServerStore>,
    backups: Vec<(i64, MemServerStore)>,
    epochs: u64,
    rollback_until: Option<i64>,
    devices: Vec<SimDevice>,
    live: LiveHub,
    late: Vec<Late>,
    stats: SimStats,
    trace: Vec<String>,
    bug: Option<String>,
    device_faults: bool,
    /// Private records with unsent events in a database that was copied:
    /// two installs can send the same change under two device IDs after
    /// both re-identify (§9.4), so these may conflict.
    shared_private: BTreeSet<RecordId>,
}

type SimResult<T> = std::result::Result<T, String>;

impl Sim {
    pub fn new(cfg: &SimConfig) -> Sim {
        let mut rng = Rng::new(cfg.seed);
        let prof = Profile::random(&mut rng);
        let hooks = sim_hooks();
        let mut scfg = ServerConfig::default();
        if rng.chance(0.5) {
            scfg.snapshot_min_events = 20 + rng.below(100);
        }
        scfg.snapshot_reuse_events = rng.below(30);
        if rng.chance(0.3) {
            scfg.log_retention_ms = DAY * (1 + rng.below(5) as i64);
        }
        let store = MemServerStore::new(CARD, Epoch::from_postgres(cfg.seed, 1));
        let mut server = Server::new(store, hooks.clone(), scfg);
        server.faults = Faults::random(rng.next_u64(), prof.server_crash);
        let mut sim = Sim {
            seed: cfg.seed,
            rng,
            prof,
            clock: Arc::new(AtomicI64::new(START_TIME)),
            hooks,
            account: AccountId("acct".into()),
            server,
            backups: Vec::new(),
            epochs: 1,
            rollback_until: None,
            devices: Vec::new(),
            live: LiveHub::new(),
            late: Vec::new(),
            stats: SimStats::default(),
            trace: Vec::new(),
            bug: None,
            device_faults: true,
            shared_private: BTreeSet::new(),
        };
        for _ in 0..cfg.devices {
            sim.add_device(None).expect("new device");
        }
        sim
    }

    fn now(&self) -> i64 {
        self.clock.load(Ordering::Relaxed)
    }

    fn log(&mut self, s: String) {
        if self.trace.len() >= 60 {
            self.trace.remove(0);
        }
        self.trace
            .push(format!("t+{}s {s}", (self.now() - START_TIME) / 1000));
    }

    fn env(&mut self, skew: &Arc<AtomicI64>) -> Box<dyn Env> {
        Box::new(SimEnv {
            clock: self.clock.clone(),
            skew: skew.clone(),
            rng: Rng::new(self.rng.next_u64()),
        })
    }

    fn device_cfg(old: bool) -> DeviceConfig {
        DeviceConfig {
            supported: if old {
                old_supported()
            } else {
                full_supported()
            },
            ..DeviceConfig::default()
        }
    }

    fn open_device(
        &mut self,
        conn: Connection,
        skew: &Arc<AtomicI64>,
        old: bool,
    ) -> Result<Device> {
        let env = self.env(skew);
        let mut d = Device::open(conn, self.hooks.clone(), Self::device_cfg(old), env)?;
        let p = if self.device_faults {
            self.prof.device_crash_point
        } else {
            0.0
        };
        d.faults = Faults::random(self.rng.next_u64(), p);
        Ok(d)
    }

    /// Adds a new install, empty or as a copy of a database.
    fn add_device(&mut self, copy_of: Option<usize>) -> Result<()> {
        let skew = Arc::new(AtomicI64::new(0));
        let old = self.rng.chance(self.prof.old_build);
        let (conn, known, reid_seen, name) = match copy_of {
            None => (
                Connection::open_in_memory()?,
                BTreeMap::new(),
                0,
                format!("d{}", self.devices.len()),
            ),
            Some(i) => {
                let n = self.devices.len();
                let src = &mut self.devices[i];
                let d = src.dev.as_mut().expect("alive");
                for r in d.outbox()? {
                    if r.acked_at.is_none()
                        && let Ok(ev) = crate::event::Event::decode(&r.bytes)
                        && let Some(k) = workload::body_key(&ev.body)
                        && k.rtype == PRIVATE
                    {
                        self.shared_private.insert(k.id.clone());
                    }
                }
                let bytes = d.export_db()?;
                (
                    import_db(&bytes)?,
                    src.known.clone(),
                    src.reid_seen,
                    format!("d{n}(copy of {})", src.name),
                )
            }
        };
        let dev = self.open_device(conn, &skew, old)?;
        self.devices.push(SimDevice {
            name,
            dev: Some(dev),
            known,
            reid_seen,
            skew,
            backoff: wire::Backoff::new(),
            backoff_until: 0,
            socket: false,
            old_build: old,
        });
        Ok(())
    }

    /// Reopens a device from its database, as after a process crash.
    fn crash_device(&mut self, i: usize) -> SimResult<()> {
        self.stats.device_crashes += 1;
        let d = self.devices[i].dev.take().expect("alive");
        let conn = d.into_connection();
        let skew = self.devices[i].skew.clone();
        let old = self.devices[i].old_build;
        let d = self
            .open_device(conn, &skew, old)
            .map_err(|e| format!("reopen after crash: {e}"))?;
        self.devices[i].dev = Some(d);
        if self.devices[i].socket {
            let id = self.devices[i]
                .dev
                .as_ref()
                .unwrap()
                .device_id()
                .map_err(|e| e.to_string())?;
            self.live.close(&self.account, id);
            self.devices[i].socket = false;
        }
        Ok(())
    }

    /// Records committed outbox rows and re-IDs in the ground truth.
    fn harvest(&mut self, i: usize) -> SimResult<()> {
        let sd = &mut self.devices[i];
        let dev = sd.dev.as_ref().expect("alive");
        let log = dev.reid_log().map_err(|e| e.to_string())?;
        let rows = dev.outbox().map_err(|e| e.to_string())?;
        sd.known = reid_known(
            &sd.name,
            std::mem::take(&mut sd.known),
            &log[sd.reid_seen.min(log.len())..],
            &rows,
        )?;
        sd.reid_seen = log.len();
        for r in rows {
            if r.acked_at.is_none() {
                sd.known.insert(r.id, r.body_hash);
            } else {
                sd.known.entry(r.id).or_insert(r.body_hash);
            }
        }
        Ok(())
    }

    /// Handles an error of a device operation.
    fn device_error(&mut self, i: usize, e: Error, what: &str) -> SimResult<()> {
        match e {
            Error::Crash(p) => {
                self.log(format!(
                    "{} crash at {p} during {what}",
                    self.devices[i].name
                ));
                self.crash_device(i)
            }
            Error::Network(_) | Error::Http { .. } => {
                self.stats.sync_errors += 1;
                let r = self.rng.next_u64();
                let now = self.now();
                let sd = &mut self.devices[i];
                let retry = match e {
                    Error::Http { retry_after_ms, .. } => retry_after_ms,
                    _ => None,
                };
                let delay = sd.backoff.next_delay(r, retry);
                sd.backoff_until = now + delay as i64;
                Ok(())
            }
            e => Err(format!(
                "{} {what}: unexpected error: {e}",
                self.devices[i].name
            )),
        }
    }

    fn net<'a>(&'a mut self, i: usize, prof: &'a Profile) -> (Net<'a>, &'a mut Device) {
        let now = self.now();
        let socket = self.devices[i].socket;
        let dev = self.devices[i].dev.as_mut().expect("alive");
        (
            Net {
                server: &mut self.server,
                live: &mut self.live,
                rng: &mut self.rng,
                prof,
                stats: &mut self.stats,
                late: &mut self.late,
                account: &self.account,
                now,
                device: i,
                socket,
                bug: &mut self.bug,
            },
            dev,
        )
    }

    fn sync_device(&mut self, i: usize, prof: &Profile) -> SimResult<bool> {
        self.stats.syncs += 1;
        let r = {
            let (mut net, dev) = self.net(i, prof);
            dev.sync(&mut net)
        };
        let res = match r {
            Ok(rep) => {
                self.stats.snapshots += rep.snapshots;
                self.stats.reidentified += rep.reidentified;
                if rep.repairs > 0 {
                    return Err(format!(
                        "{} needed a digest repair (a bug)",
                        self.devices[i].name
                    ));
                }
                self.log(format!("{} sync {:?}", self.devices[i].name, rep));
                let now = self.now();
                let r = self.rng.next_u64();
                let sd = &mut self.devices[i];
                if rep.backoff {
                    sd.backoff_until = now + sd.backoff.next_delay(r, None) as i64;
                } else {
                    sd.backoff.reset();
                }
                Ok(rep.done)
            }
            Err(e) => {
                self.log(format!("{} sync error {e}", self.devices[i].name));
                self.device_error(i, e, "sync").map(|_| false)
            }
        };
        if let Some(b) = self.bug.take() {
            return Err(b);
        }
        self.harvest(i)?;
        res
    }

    /// Creates a private record and changes it right away in 1–3 more
    /// commits, so the later events name unsent events in their bases.
    fn private_op(&mut self, i: usize) -> SimResult<()> {
        let key = RecordKey::new(PRIVATE, format!("p{:016x}", self.rng.next_u64()));
        let mut commits = vec![(
            workload::private_create(&mut self.rng, &key),
            self.rng.chance(0.3),
        )];
        let steps = 1 + self.rng.below(3);
        for step in 0..=steps {
            if step > 0 {
                let dev = self.devices[i].dev.as_ref().expect("alive");
                let last = step == steps;
                match workload::private_change(&mut self.rng, dev, &key, last)
                    .map_err(|e| format!("workload: {e}"))?
                {
                    Some(c) => commits.push(c),
                    None => return Ok(()),
                }
            }
            let (bodies, group) = commits.pop().expect("one commit");
            let desc = workload::describe(&bodies);
            let dev = self.devices[i].dev.as_mut().expect("alive");
            match dev.commit(bodies, group) {
                Ok(_) => {
                    self.stats.local_commits += 1;
                    self.log(format!("{} commit (private) {desc}", self.devices[i].name));
                    self.harvest(i)?;
                }
                Err(e) => {
                    self.device_error(i, e, "commit")?;
                    return self.harvest(i);
                }
            }
        }
        Ok(())
    }

    fn local_op(&mut self, i: usize) -> SimResult<()> {
        if self.rng.chance(0.06) {
            return self.private_op(i);
        }
        let now = self.now();
        let dev = self.devices[i].dev.as_ref().expect("alive");
        let (bodies, group) =
            workload::generate(&mut self.rng, dev, now).map_err(|e| format!("workload: {e}"))?;
        if bodies.is_empty() {
            return Ok(());
        }
        let desc = workload::describe(&bodies);
        let dev = self.devices[i].dev.as_mut().expect("alive");
        match dev.commit(bodies, group) {
            Ok(ids) => {
                self.stats.local_commits += 1;
                self.log(format!(
                    "{} commit {desc} -> {:?}",
                    self.devices[i].name,
                    ids.first()
                ));
            }
            Err(Error::Invalid(m)) => {
                self.log(format!("{} refused {desc}: {m}", self.devices[i].name))
            }
            Err(e) => self.device_error(i, e, "commit")?,
        }
        self.harvest(i)
    }

    fn live_push(&mut self, prof: &Profile) -> SimResult<()> {
        let msgs = match self.live.poll(&mut self.server, &self.account) {
            Ok(m) => m,
            Err(e) => return Err(format!("live poll: {e:?}")),
        };
        for (dev_id, msg) in msgs {
            let Some(i) = self.devices.iter().position(|d| {
                d.socket && d.dev.as_ref().and_then(|x| x.device_id().ok()) == Some(dev_id)
            }) else {
                continue;
            };
            self.stats.live_messages += 1;
            let msg = roundtrip(&msg).map_err(|e| e.to_string())?;
            if self.rng.chance(prof.live_drop) {
                self.stats.live_dropped += 1;
                continue;
            }
            if self.rng.chance(prof.late) {
                let at = self.now() + self.rng.range(0, 30_000);
                self.late.push(Late {
                    device: i,
                    at,
                    msg: msg.clone(),
                });
            }
            self.deliver_live(i, msg, prof)?;
        }
        Ok(())
    }

    fn deliver_live(&mut self, i: usize, msg: SyncOk, prof: &Profile) -> SimResult<()> {
        let Some(dev) = self.devices[i].dev.as_mut() else {
            return Ok(());
        };
        let r = dev.handle_live(msg);
        self.harvest(i)?;
        match r {
            Ok(Next::Again | Next::Repair | Next::Reidentify(_) | Next::Snapshot) => {
                self.sync_device(i, prof)?;
            }
            Ok(_) => {}
            Err(e) => self.device_error(i, e, "live")?,
        }
        Ok(())
    }

    fn deliver_late(&mut self, prof: &Profile) -> SimResult<()> {
        let now = self.now();
        if let Some(pos) = self.late.iter().position(|l| l.at <= now) {
            let l = self.late.remove(pos);
            if l.device < self.devices.len() {
                self.stats.late_delivered += 1;
                self.log(format!(
                    "{} late message from {}",
                    self.devices[l.device].name, l.msg.from_cursor
                ));
                self.deliver_live(l.device, l.msg, prof)?;
            }
        }
        Ok(())
    }

    fn server_write(&mut self) -> SimResult<()> {
        let mut st = self.server.store.state(&self.account);
        let now = self.now();
        let bodies =
            workload::gen_server(&mut self.rng, &mut st, &self.hooks).map_err(|e| e.to_string())?;
        if bodies.is_empty() {
            return Ok(());
        }
        let desc = workload::describe(&bodies);
        match self.server.write(&self.account, bodies, false, now) {
            Ok(_) => {
                self.stats.server_writes += 1;
                self.log(format!("server write {desc}"));
                Ok(())
            }
            Err(ServerError::BadRequest(m)) => {
                self.log(format!("server refused write {desc}: {m}"));
                Ok(())
            }
            Err(e) => Err(format!("server write: {e:?}")),
        }
    }

    /// Rolls the server back to a backup. A restore gets a new epoch; a
    /// failover (`keep_epoch`) keeps it, so only `cursor_hash` and
    /// `device_high_seq` show the loss (§9.2).
    fn server_restore(&mut self, keep_epoch: bool) {
        let now = self.now();
        // Restores stay inside the outbox retention (§9.3).
        self.backups.retain(|(t, _)| *t > now - 29 * DAY);
        if self.backups.is_empty() {
            return;
        }
        let i = self.rng.below(self.backups.len() as u64) as usize;
        let (t, b) = self.backups[i].clone();
        let epoch = self.server.store.current_epoch().expect("epoch");
        self.server.store = b;
        if keep_epoch {
            self.server.store.set_epoch(epoch);
        } else {
            self.epochs += 1;
            self.server
                .store
                .set_epoch(Epoch::from_postgres(self.seed, self.epochs as u32));
        }
        self.server.clear_caches();
        self.live = LiveHub::new();
        for d in &mut self.devices {
            d.socket = false;
        }
        self.stats.server_restores += 1;
        self.stats.failovers += keep_epoch as usize;
        self.log(format!(
            "server {} to backup from t+{}s",
            if keep_epoch {
                "failed over (same epoch)"
            } else {
                "restored"
            },
            (t - START_TIME) / 1000
        ));
    }

    fn step(&mut self) -> SimResult<()> {
        self.stats.steps += 1;
        let prof = self.prof.clone();
        // Time.
        let dt = if self.rng.chance(prof.time_jump) {
            self.rng.range(DAY / 2, 12 * DAY)
        } else {
            self.rng.range(0, 3000)
        };
        self.clock.fetch_add(dt, Ordering::Relaxed);
        if let Some(until) = self.rollback_until
            && self.now() >= until
        {
            self.server.cfg.supported = full_supported();
            self.rollback_until = None;
            self.log("server rolled forward".into());
        }
        let n = self.devices.len();
        let i = self.rng.below(n as u64) as usize;
        let roll = self.rng.below(1000);
        match roll {
            0..=419 => self.local_op(i)?,
            420..=699 => {
                if self.devices[i].backoff_until <= self.now() {
                    self.sync_device(i, &prof)?;
                }
            }
            700..=779 => self.live_push(&prof)?,
            780..=829 => self.deliver_late(&prof)?,
            830..=849 => {
                self.log(format!("{} process crash", self.devices[i].name));
                self.crash_device(i)?;
            }
            _ => {
                // Rare actions: one is picked, then runs with its profile
                // probability (scaled).
                let scale = 15.0;
                let action = self.rng.below(11);
                let p = [
                    prof.copy,
                    prof.restore,
                    prof.rollback,
                    prof.skew,
                    prof.new_device,
                    prof.prune,
                    prof.server_write,
                    prof.socket,
                    0.05,
                    0.1,
                    prof.socket,
                ][action as usize];
                if !self.rng.chance(p * scale) {
                    return Ok(());
                }
                match action {
                    0 if self.devices.len() < 8 => {
                        self.stats.device_copies += 1;
                        self.log(format!("copy {} to a new install", self.devices[i].name));
                        self.add_device(Some(i)).map_err(|e| e.to_string())?;
                    }
                    1 => {
                        let keep = self.rng.chance(0.5);
                        self.server_restore(keep)
                    }
                    2 => {
                        let mut s = full_supported();
                        for k in [Kind::FsrsParamsSet, Kind::CardRemap, Kind::TagsChange] {
                            if self.rng.chance(0.5) {
                                s.remove(&(k as u16, 1));
                            }
                        }
                        self.server.cfg.supported = s;
                        self.rollback_until = Some(self.now() + self.rng.range(1000, 120_000));
                        self.stats.server_rollbacks += 1;
                        self.log("server rolled back to an older build".into());
                    }
                    3 => {
                        let s = if self.rng.chance(0.3) {
                            self.rng.range(6 * 60_000, 3 * 3_600_000)
                        } else {
                            self.rng.range(-3_600_000, 120_000)
                        };
                        self.devices[i].skew.store(s, Ordering::Relaxed);
                        self.log(format!("{} clock skew {s} ms", self.devices[i].name));
                    }
                    4 if self.devices.len() < 8 => {
                        self.stats.new_devices += 1;
                        self.add_device(None).map_err(|e| e.to_string())?;
                        self.log("new device".into());
                    }
                    5 => {
                        let now = self.now();
                        let h = self
                            .server
                            .prune_log(&self.account, now)
                            .map_err(|e| format!("prune: {e:?}"))?;
                        self.stats.prunes += 1;
                        self.log(format!("server pruned log to {h}"));
                    }
                    6 => self.server_write()?,
                    7 | 10 => {
                        let dev = self.devices[i].dev.as_ref().unwrap();
                        let id = dev.device_id().map_err(|e| e.to_string())?;
                        if self.devices[i].socket {
                            self.live.close(&self.account, id);
                            self.devices[i].socket = false;
                        } else if self.sync_device(i, &prof)? {
                            // As the server does, a socket starts at the end
                            // of a request it answered, not at a cursor the
                            // device claims: after a failover that kept the
                            // epoch, that cursor can be on the lost timeline.
                            let dev = self.devices[i].dev.as_ref().unwrap();
                            let id = dev.device_id().map_err(|e| e.to_string())?;
                            let c = dev.state().map_err(|e| e.to_string())?.cursor;
                            self.live.open(&self.account, id, c);
                            self.devices[i].socket = true;
                        }
                    }
                    8 => {
                        let now = self.now();
                        self.backups.push((now, self.server.store.clone()));
                        if self.backups.len() > 4 {
                            self.backups.remove(0);
                        }
                        self.log("server backup".into());
                    }
                    9 if self.devices[i].old_build => {
                        self.devices[i].old_build = false;
                        self.devices[i].dev.as_mut().unwrap().config_mut().supported =
                            full_supported();
                        self.log(format!("{} updated", self.devices[i].name));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Stops all faults and syncs every device until nothing changes.
    fn heal(&mut self) -> SimResult<()> {
        self.device_faults = false;
        self.server.faults = Faults::none();
        self.server.cfg.supported = full_supported();
        self.rollback_until = None;
        for d in &mut self.devices {
            if let Some(dev) = d.dev.as_mut() {
                dev.faults = Faults::none();
                dev.config_mut().supported = full_supported();
            }
            d.old_build = false;
            d.backoff_until = 0;
        }
        let quiet = Profile::quiet();
        for round in 0..30 {
            self.stats.heal_rounds += 1;
            self.clock.fetch_add(1000, Ordering::Relaxed);
            let head = self.server.store.account_row(&self.account).head_seq;
            let mut all_done = true;
            for i in 0..self.devices.len() {
                let mut done = false;
                for _ in 0..4 {
                    if self.sync_device(i, &quiet)? {
                        done = true;
                        break;
                    }
                }
                all_done &= done;
            }
            let head2 = self.server.store.account_row(&self.account).head_seq;
            let unacked: usize = self
                .devices
                .iter()
                .map(|d| d.dev.as_ref().unwrap().unacked().unwrap_or(1))
                .sum();
            if all_done && head == head2 && unacked == 0 && round > 0 {
                return Ok(());
            }
        }
        Err("no convergence after the faults stopped".into())
    }

    /// The checks that only the simulation's workload allows (media
    /// reference counts, private records), then the invariants of §14
    /// ([`check_replicas`]).
    fn check(&mut self) -> SimResult<()> {
        let acct = self.account.clone();
        let store = &self.server.store;
        let mut ss = store.state(&acct);
        let sdump = dump(&mut ss).map_err(|e| e.to_string())?;
        // Media references (§10): every blob that the server state or the
        // retained snapshot names is counted. Without a restore the counts
        // are exact. A restore loses the in-memory snapshot cache, so it can
        // only leave extra references, never fewer (a bad delete).
        let mut want: BTreeMap<Hash, i64> = BTreeMap::new();
        for b in &sdump.buckets {
            for (k, r) in &b.records {
                for h in record_media_refs(&self.server.hooks, k, r) {
                    *want.entry(h).or_default() += 1;
                }
            }
        }
        for h in self.server.snapshot_refs(&acct) {
            *want.entry(h).or_default() += 1;
        }
        let blobs = &store.media.blobs;
        for (h, n) in &want {
            let got = blobs.get(h).map_or(0, |r| r.ref_count);
            if got < *n || (self.stats.server_restores == 0 && got != *n) {
                return Err(format!(
                    "media {:?}: ref count {got}, references {n}",
                    &h[..2]
                ));
            }
        }
        if self.stats.server_restores == 0
            && let Some((h, r)) = blobs
                .iter()
                .find(|(h, r)| r.ref_count != 0 && !want.contains_key(*h))
        {
            return Err(format!(
                "media {:?}: ref count {} with no reference",
                &h[..2],
                r.ref_count
            ));
        }
        self.stats.media_blobs = want.len();
        let events = store.events(&acct);
        let rejected: BTreeSet<EventId> = events
            .iter()
            .flat_map(|e| {
                let mut v = Vec::new();
                if e.outcome.rejection().is_some() {
                    v.push(e.id);
                }
                for g in &e.outcome.group {
                    if g.outcome.rejection().is_some() {
                        v.push(g.id(e.id.device));
                    }
                }
                v
            })
            .collect();
        self.stats.events = events.len() as u64;
        self.stats.rejections = rejected.len();
        if self.stats.server_restores == 0 {
            for e in &events {
                let mut outs = vec![(e.id, &e.outcome)];
                outs.extend(
                    e.outcome
                        .group
                        .iter()
                        .map(|g| (g.id(e.id.device), &g.outcome)),
                );
                for (id, o) in outs {
                    if let Some(c) = o.conflicts.iter().find(|c| {
                        c.target.rtype == PRIVATE && !self.shared_private.contains(&c.target.id)
                    }) {
                        return Err(format!(
                            "event {id:?} made a conflict on private record {:?}: {c:?}",
                            c.target.id
                        ));
                    }
                }
                if rejected.contains(&e.id)
                    && let Some(b) = &e.bytes
                    && let Ok(ev) = crate::event::Event::decode(b)
                    && workload::body_key(&ev.body)
                        .is_some_and(|k| k.rtype == PRIVATE && !self.shared_private.contains(&k.id))
                {
                    return Err(format!("event {:?} on a private record was rejected", e.id));
                }
            }
        }
        self.stats.conflicts = events
            .iter()
            .map(|e| {
                e.outcome.conflicts.len()
                    + e.outcome
                        .group
                        .iter()
                        .map(|g| g.outcome.conflicts.len())
                        .sum::<usize>()
            })
            .sum();
        let replicas: Vec<Replica<'_>> = self
            .devices
            .iter()
            .map(|d| Replica {
                name: &d.name,
                dev: d.dev.as_ref().expect("alive"),
                known: &d.known,
            })
            .collect();
        check_replicas(&self.server, &acct, &replicas)
    }

    fn check_local_views(&self) -> SimResult<()> {
        for d in &self.devices {
            if let Some(dev) = &d.dev
                && let Some(m) = dev.check_local_view().map_err(|e| e.to_string())?
            {
                return Err(format!("{}: {m}", d.name));
            }
        }
        Ok(())
    }

    fn fail(&self, steps: usize, message: String) -> SimFailure {
        SimFailure {
            seed: self.seed,
            steps,
            message,
            trace: self.trace.clone(),
        }
    }
}

/// Runs one simulation.
pub fn run(cfg: &SimConfig) -> std::result::Result<SimStats, SimFailure> {
    let mut sim = Sim::new(cfg);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> SimResult<()> {
        for s in 0..cfg.steps {
            sim.step()?;
            if cfg.check_every > 0 && s % cfg.check_every == 0 {
                sim.check_local_views()?;
            }
        }
        sim.heal()?;
        sim.check()
    }));
    match r {
        Ok(Ok(())) => Ok(sim.stats.clone()),
        Ok(Err(m)) => Err(sim.fail(cfg.steps, m)),
        Err(p) => {
            let m = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()));
            Err(sim.fail(cfg.steps, format!("panic: {}", m.unwrap_or_default())))
        }
    }
}

/// The ground truth of one device for [`check_replicas`].
pub struct Replica<'a> {
    pub name: &'a str,
    pub dev: &'a Device,
    /// Every event that the device committed, by current ID, with its
    /// `body_hash`.
    pub known: &'a BTreeMap<EventId, Hash>,
}

/// Follows new re-ID log rows `(old, new)` (§9.4) in a device's ground
/// truth: the old ID goes, and the new ID must name an outbox row, else the
/// event was lost while it was re-identified. Returns the updated map.
pub fn reid_known(
    name: &str,
    mut known: BTreeMap<EventId, Hash>,
    new_log: &[(EventId, EventId)],
    rows: &[crate::device::OutboxRow],
) -> std::result::Result<BTreeMap<EventId, Hash>, String> {
    let mut renamed = BTreeSet::new();
    for (old, new) in new_log {
        known.remove(old);
        renamed.remove(old);
        renamed.insert(*new);
    }
    for id in renamed {
        let Some(r) = rows.iter().find(|r| r.id == id) else {
            return Err(format!(
                "{name}: re-identified event {id:?} has no outbox row (lost during re-identify)"
            ));
        };
        known.insert(id, r.body_hash);
    }
    Ok(known)
}

/// The invariants of §14 after a heal, for the simulation and the fault
/// tests:
///
/// 1. every committed event is on the server with its bytes and a final
///    outcome (a pending member needs a non-pending outcome in its group's
///    last event);
/// 2. every confirmed state equals the server's, with the same digest, and
///    every stored digest matches its items;
/// 3. every local view is the confirmed state plus the outbox;
/// 4. every rejection and every conflict (also those of group members) is
///    visible on every device.
///
/// Also: the clock guard (§7) holds in every stored outcome, no review is
/// rejected (§9.5), pending groups agree, every outbox row is confirmed,
/// and no device reported a digest repair.
pub fn check_replicas(
    server: &Server<MemServerStore>,
    acct: &AccountId,
    replicas: &[Replica<'_>],
) -> std::result::Result<(), String> {
    use crate::check::CLOCK_GUARD_MS;
    use crate::event::{Body, Event, conflict_id};
    use crate::outcome::Outcome;
    use crate::state::StateStore;
    use crate::types::CONFLICT_TYPE;

    let store = &server.store;
    let events = store.events(acct);
    // 1.
    for d in replicas {
        for (id, h) in d.known {
            let Some(e) = store.event_by_id(acct, id) else {
                return Err(format!(
                    "{}: committed event {id:?} is not on the server",
                    d.name
                ));
            };
            if e.body_hash != *h {
                return Err(format!(
                    "{}: event {id:?} is on the server with other bytes",
                    d.name
                ));
            }
            if e.outcome.is_pending() {
                // A member's final outcome is carried by its group's last
                // event (§5.3, §6.4).
                let done = events.iter().any(|x| {
                    x.group_id == e.group_id
                        && x.group_end
                        && x.outcome
                            .member(x.id.device, &e.id)
                            .is_some_and(|o| !o.is_pending())
                });
                if !done {
                    return Err(format!(
                        "{}: event {id:?} has no final outcome on the server",
                        d.name
                    ));
                }
            }
        }
    }
    // Server digest consistency.
    let mut ss = store.state(acct);
    let sdump = dump(&mut ss).map_err(|e| e.to_string())?;
    let sdig = state_digest(&mut ss).map_err(|e| e.to_string())?;
    let want = sdump.digests(CARD);
    for b in 0..=255u8 {
        if ss.bucket_digest(b).map_err(|e| e.to_string())? != want[b as usize] {
            return Err(format!(
                "server: stored digest of bucket {b} does not match its items"
            ));
        }
    }
    // Every final outcome with its event: (id, bytes, outcome, the server
    // time of the event). A member is decided when its group completes,
    // but the clock guard uses the time the server stored the member.
    let mut finals: Vec<(EventId, Option<&[u8]>, &Outcome, i64)> = Vec::new();
    for e in &events {
        if !e.outcome.is_pending() {
            finals.push((e.id, e.bytes.as_deref(), &e.outcome, e.server_time));
        }
        for g in &e.outcome.group {
            let id = g.id(e.id.device);
            let m = events.iter().find(|m| m.id == id);
            let bytes = m.and_then(|m| m.bytes.as_deref());
            let stored = m.map_or(e.server_time, |m| m.server_time);
            finals.push((id, bytes, &g.outcome, stored));
        }
    }
    let mut rejected = BTreeSet::new();
    let mut conflicts = Vec::new();
    for (id, bytes, o, server_time) in &finals {
        if o.rejection().is_some() {
            rejected.insert(*id);
            // §9.5: a review is never rejected.
            if let Some(b) = bytes
                && let Ok(ev) = Event::decode(b)
                && matches!(ev.body, Body::Review { .. })
            {
                return Err(format!(
                    "review {id:?} was rejected (§9.5): {:?}",
                    o.rejection()
                ));
            }
            continue;
        }
        // §7 clock guard.
        if let Some(b) = bytes
            && let Ok(env) = Event::decode_envelope(b)
            && env.device_time > server_time.saturating_add(CLOCK_GUARD_MS)
            && o.device_time != Some(*server_time)
        {
            return Err(format!(
                "event {id:?}: device_time {} is more than 5 min after server time {server_time}, outcome device_time {:?}",
                env.device_time, o.device_time
            ));
        }
        for c in &o.conflicts {
            conflicts.push(RecordKey {
                rtype: CONFLICT_TYPE,
                id: conflict_id(id, c.index),
            });
        }
    }
    // Pending groups on the server.
    let ended: BTreeSet<_> = events
        .iter()
        .filter(|e| e.group_end)
        .map(|e| e.group_id)
        .collect();
    let mut server_pending: Vec<EventId> = events
        .iter()
        .filter(|e| e.outcome.is_pending() && !ended.contains(&e.group_id))
        .map(|e| e.id)
        .collect();
    server_pending.sort();
    for d in replicas {
        let dev = d.dev;
        let e = |e: Error| format!("{}: {e}", d.name);
        // 2.
        if let Some(diff) = sdump.diff(&dev.confirmed_dump().map_err(e)?) {
            return Err(format!(
                "{}: confirmed state differs from the server (left: server): {diff}",
                d.name
            ));
        }
        let dd = dev.confirmed_digest().map_err(e)?;
        if dd != sdig {
            return Err(format!(
                "{}: digest {dd:?} differs from the server {sdig:?}",
                d.name
            ));
        }
        if let Some(m) = dev.check_digest().map_err(e)? {
            return Err(format!("{}: {m}", d.name));
        }
        // 3.
        if let Some(m) = dev.check_local_view().map_err(e)? {
            return Err(format!("{}: {m}", d.name));
        }
        // 4.
        let rj: BTreeSet<EventId> = dev
            .rejections()
            .map_err(e)?
            .into_iter()
            .map(|r| r.event)
            .collect();
        if rj != rejected {
            return Err(format!(
                "{}: rejections differ from the server: {rj:?} vs {rejected:?}",
                d.name
            ));
        }
        for key in &conflicts {
            if dev.record(key).map_err(e)?.is_none() {
                return Err(format!("{}: conflict {:?} is not visible", d.name, key.id));
            }
        }
        let mut p = dev.pending_ids().map_err(e)?;
        p.sort();
        if p != server_pending {
            return Err(format!(
                "{}: pending group members differ: {p:?} vs {server_pending:?}",
                d.name
            ));
        }
        for r in dev.outbox().map_err(e)? {
            if r.acked_at.is_none() || !r.in_confirmed {
                return Err(format!(
                    "{}: outbox row {:?} not confirmed after heal",
                    d.name, r.id
                ));
            }
        }
    }
    if !server.repairs.is_empty() {
        return Err(format!("digest repairs reported: {:?}", server.repairs));
    }
    Ok(())
}

/// A record of the server state, for tests.
pub fn server_record(
    server: &mut Server<MemServerStore>,
    account: &AccountId,
    key: &RecordKey,
) -> Option<Record> {
    use crate::state::StateRead;
    let mut tx = server.store.begin(account, false).ok()?;
    tx.record(key).ok()?
}

/// A direct transport to an in-memory server, without faults, for tests.
pub struct DirectTransport<'a> {
    pub server: &'a mut Server<MemServerStore>,
    pub account: AccountId,
    pub now: i64,
}

impl Transport for DirectTransport<'_> {
    fn sync(&mut self, req: &SyncRequest) -> Result<SyncResponse> {
        let req = roundtrip(req)?;
        let r = self
            .server
            .handle_sync(&self.account, &req, self.now)
            .map_err(|e| Error::Storage(format!("{e:?}")))?;
        roundtrip(&r)
    }

    fn snapshot_info(&mut self) -> Result<SnapshotInfo> {
        self.server
            .snapshot_info(&self.account, self.now)
            .map_err(|e| Error::Storage(format!("{e:?}")))
    }

    fn snapshot_range(&mut self, hash: &Hash, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.server
            .snapshot_range(&self.account, hash, offset, len)
            .map_err(|e| Error::Storage(format!("{e:?}")))
    }

    fn bucket_digests(&mut self) -> Result<BucketDigests> {
        self.server
            .bucket_digests(&self.account)
            .map_err(|e| Error::Storage(format!("{e:?}")))
    }

    fn bucket_items(&mut self, buckets: &[u8]) -> Result<BucketItems> {
        self.server
            .bucket_items(&self.account, buckets)
            .map_err(|e| Error::Storage(format!("{e:?}")))
    }

    fn report_repair(&mut self, report: &RepairReport) -> Result<()> {
        self.server.report_repair(&self.account, report.clone());
        Ok(())
    }
}

/// A fixed [`Env`] for tests: a shared clock and a seeded RNG.
pub struct TestEnv {
    pub clock: Arc<AtomicI64>,
    pub rng: Rng,
}

impl TestEnv {
    pub fn new(clock: Arc<AtomicI64>, seed: u64) -> Box<TestEnv> {
        Box::new(TestEnv {
            clock,
            rng: Rng::new(seed),
        })
    }
}

impl Env for TestEnv {
    fn now_ms(&mut self) -> i64 {
        self.clock.load(Ordering::Relaxed)
    }

    fn random_u64(&mut self) -> u64 {
        self.rng.next_u64()
    }
}
