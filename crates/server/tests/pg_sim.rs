//! Simulation-style runs of inza-sync against the real Postgres store.
//!
//! N devices (SQLite) make random changes from the simulation workload
//! (creates, edits, conflicts, deletes, tags, reviews, undo, remaps,
//! groups, values the validator rejects) and sync with `Server<PgStore>`
//! through a faulty transport: lost requests and responses, duplicated
//! requests, crashes before and after the server commit. The server device
//! writes too. Then the faults stop, every device syncs until done, the log
//! is pruned and a new device joins through a snapshot.
//!
//! Checks (SYNC_DESIGN §14): every committed event is on the server with an
//! outcome; every device's confirmed state is equal, item by item, to the
//! server's Postgres state; every local view equals confirmed + outbox; the
//! stored digests match the items; no device needed a digest repair.
//!
//! `INZA_PG_SIM_SEEDS` (default 8), `INZA_PG_SIM_STEPS` (default 400), `INZA_PG_SIM_FIRST_SEED` (default 1).

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use common::*;
use inza_server::db::{PgStore, connect};
use inza_sync::device::{Device, Transport};
use inza_sync::error::{Error, Result};
use inza_sync::event::Body;
use inza_sync::fault::{Faults, Rng};
use inza_sync::protocol::{
    BucketDigests, BucketItems, Message, RepairReport, SnapshotInfo, SyncRequest, SyncResponse,
};
use inza_sync::server::{Server, ServerConfig, ServerError, ServerStore, ServerTx};
use inza_sync::sim::{CARD, sim_hooks, workload};
use inza_sync::state::{StateStore, dump, state_digest};
use inza_sync::types::{AccountId, EventId, Hash, RecordKey};
use inza_sync::wire;

struct Faulty<'a> {
    server: &'a mut Server<PgStore>,
    account: AccountId,
    now: i64,
    rng: &'a mut Rng,
    /// Probability of each network fault.
    p: f64,
    repairs: &'a mut usize,
}

fn roundtrip<M: Message>(m: &M) -> Result<M> {
    let b = wire::encode(m);
    wire::decode(b.content_type, &b.bytes)
}

fn srv(e: ServerError) -> Error {
    match e {
        ServerError::Internal(Error::Crash(p)) => Error::Network(format!("server crashed at {p}")),
        ServerError::Internal(e) => panic!("server internal error: {e}"),
        other => Error::Http {
            status: other.http_status(),
            retry_after_ms: None,
        },
    }
}

impl Transport for Faulty<'_> {
    fn sync(&mut self, req: &SyncRequest) -> Result<SyncResponse> {
        let req = roundtrip(req)?;
        if self.rng.chance(self.p) {
            return Err(Error::Network("request lost".into()));
        }
        let mut resp = self
            .server
            .handle_sync(&self.account, &req, self.now)
            .map_err(srv)?;
        if self.rng.chance(self.p) {
            resp = self
                .server
                .handle_sync(&self.account, &req, self.now)
                .map_err(srv)?;
        }
        if self.rng.chance(self.p) {
            return Err(Error::Network("response lost".into()));
        }
        roundtrip(&resp)
    }

    fn snapshot_info(&mut self) -> Result<SnapshotInfo> {
        roundtrip(
            &self
                .server
                .snapshot_info(&self.account, self.now)
                .map_err(srv)?,
        )
    }

    fn snapshot_range(&mut self, hash: &Hash, offset: u64, len: u64) -> Result<Vec<u8>> {
        if self.rng.chance(self.p) {
            return Err(Error::Network("range lost".into()));
        }
        self.server
            .snapshot_range(&self.account, hash, offset, len)
            .map_err(srv)
    }

    fn bucket_digests(&mut self) -> Result<BucketDigests> {
        roundtrip(&self.server.bucket_digests(&self.account).map_err(srv)?)
    }

    fn bucket_items(&mut self, buckets: &[u8]) -> Result<BucketItems> {
        roundtrip(
            &self
                .server
                .bucket_items(&self.account, buckets)
                .map_err(srv)?,
        )
    }

    fn report_repair(&mut self, _: &RepairReport) -> Result<()> {
        *self.repairs += 1;
        Ok(())
    }
}

struct SimDev {
    dev: Device,
    /// Every event this device committed.
    known: Vec<EventId>,
}

fn run_seed(rt: &tokio::runtime::Runtime, seed: u64, steps: usize) -> (usize, usize) {
    let (_, url) = new_database();
    let pool = rt.block_on(connect(&url, 4)).unwrap();
    let store = {
        let _g = rt.enter();
        PgStore::new(pool, CARD)
    };
    let hooks = sim_hooks();
    let cfg = ServerConfig {
        snapshot_min_events: 0,
        snapshot_reuse_events: 5,
        ..ServerConfig::default()
    };
    let mut server = Server::new(store, hooks.clone(), cfg);
    let mut rng = Rng::new(seed);
    server.faults = Faults::random(rng.next_u64(), 0.05);
    let account = AccountId(format!("acct-{seed}"));
    let clock = Arc::new(AtomicI64::new(now_ms()));
    let mut devs: Vec<SimDev> = (0..3)
        .map(|i| SimDev {
            dev: device_with_clock(hooks.clone(), seed * 10 + i, clock.clone()),
            known: Vec::new(),
        })
        .collect();
    let mut repairs = 0usize;
    let mut stats: BTreeMap<&str, usize> = BTreeMap::new();
    for _ in 0..steps {
        clock.fetch_add(rng.range(1, 5000), Ordering::Relaxed);
        let now = clock.load(Ordering::Relaxed);
        let i = rng.below(devs.len() as u64) as usize;
        match rng.below(10) {
            0..=4 => {
                let (bodies, group) = workload::generate(&mut rng, &devs[i].dev, now).unwrap();
                if !bodies.is_empty() {
                    let ids = devs[i].dev.commit(bodies, group).unwrap();
                    devs[i].known.extend(ids);
                    *stats.entry("commits").or_default() += 1;
                }
            }
            5..=8 => {
                let mut t = Faulty {
                    server: &mut server,
                    account: account.clone(),
                    now,
                    rng: &mut rng,
                    p: 0.1,
                    repairs: &mut repairs,
                };
                match devs[i].dev.sync(&mut t) {
                    Ok(r) => {
                        assert_eq!(r.repairs, 0, "seed {seed}: digest repair");
                        *stats.entry("syncs").or_default() += 1;
                    }
                    Err(_) => *stats.entry("sync_errors").or_default() += 1,
                }
            }
            _ => {
                // The server device (MCP, CLI, API) creates a record.
                let key = RecordKey::new(
                    inza_sync::sim::DECK,
                    format!("server-{}", rng.below(1_000_000)),
                );
                let b = Body::RecordCreate {
                    key,
                    fields: vec![(
                        0,
                        inza_sync::cbor::enc(ciborium::value::Value::Text("s".into())),
                    )],
                    tags: vec![],
                };
                match server.write(&account, vec![b], false, now) {
                    Ok(_) => *stats.entry("server_writes").or_default() += 1,
                    Err(ServerError::Internal(Error::Crash(_))) => {}
                    Err(e) => panic!("seed {seed}: server write: {e:?}"),
                }
            }
        }
    }
    // Heal: no faults, sync until nothing changes.
    server.faults = Faults::none();
    let heal = |server: &mut Server<PgStore>,
                devs: &mut Vec<SimDev>,
                rng: &mut Rng,
                repairs: &mut usize| {
        for _ in 0..4 {
            for d in devs.iter_mut() {
                let now = clock.load(Ordering::Relaxed);
                let mut t = Faulty {
                    server,
                    account: account.clone(),
                    now,
                    rng,
                    p: 0.0,
                    repairs,
                };
                let r = d
                    .dev
                    .sync(&mut t)
                    .unwrap_or_else(|e| panic!("seed {seed}: heal sync: {e}"));
                assert!(r.done, "seed {seed}: {r:?}");
                assert_eq!(r.repairs, 0, "seed {seed}: digest repair");
            }
        }
    };
    heal(&mut server, &mut devs, &mut rng, &mut repairs);
    check(&mut server, &account, &devs, seed, "after heal");

    // Log retention (§11), then a new device joins through a snapshot.
    let later = clock.load(Ordering::Relaxed) + 100 * 24 * 3600 * 1000;
    clock.store(later, Ordering::Relaxed);
    let horizon = server.prune_log(&account, later).unwrap();
    devs.push(SimDev {
        dev: device_with_clock(hooks.clone(), seed * 10 + 9, clock.clone()),
        known: Vec::new(),
    });
    heal(&mut server, &mut devs, &mut rng, &mut repairs);
    let (conflicts, rejections) = check(
        &mut server,
        &account,
        &devs,
        seed,
        "after prune and new device",
    );
    assert_eq!(repairs, 0);
    eprintln!(
        "seed {seed}: ok, horizon {horizon}, conflicts {conflicts}, rejections {rejections}, {stats:?}"
    );
    (conflicts, rejections)
}

fn check(
    server: &mut Server<PgStore>,
    account: &AccountId,
    devs: &[SimDev],
    seed: u64,
    when: &str,
) -> (usize, usize) {
    let mut tx = server.store.begin(account, false).unwrap();
    for (n, d) in devs.iter().enumerate() {
        let renamed: BTreeMap<EventId, EventId> = d.dev.reid_log().unwrap().into_iter().collect();
        for id in &d.known {
            let id = renamed.get(id).unwrap_or(id);
            let e = tx.event_by_id(id).unwrap().unwrap_or_else(|| {
                panic!("seed {seed} {when}: device {n} event {id:?} not on the server")
            });
            assert!(
                !e.outcome.is_pending() || e.group_id.is_some(),
                "seed {seed}: pending outside a group"
            );
        }
        assert_eq!(
            d.dev.unacked().unwrap(),
            0,
            "seed {seed} {when}: device {n} has unacked events"
        );
    }
    let server_dump = dump(&mut tx).unwrap();
    let server_digest = state_digest(&mut tx).unwrap();
    let ct = CARD;
    // The stored digests match the items.
    for (b, d) in server_dump.digests(ct).iter().enumerate() {
        assert_eq!(
            *d,
            tx.bucket_digest(b as u8).unwrap(),
            "seed {seed} {when}: server bucket {b} digest"
        );
    }
    for (n, d) in devs.iter().enumerate() {
        let c = d.dev.confirmed_dump().unwrap();
        if let Some(diff) = server_dump.diff(&c) {
            panic!(
                "seed {seed} {when}: device {n} confirmed state differs from Postgres (left: server): {diff}"
            );
        }
        assert_eq!(
            d.dev.confirmed_digest().unwrap(),
            server_digest,
            "seed {seed} {when}: device {n} digest"
        );
        assert_eq!(
            d.dev.check_local_view().unwrap(),
            None,
            "seed {seed} {when}: device {n}"
        );
        assert_eq!(
            d.dev.check_digest().unwrap(),
            None,
            "seed {seed} {when}: device {n}"
        );
    }
    let conflicts = server_dump
        .buckets
        .iter()
        .flat_map(|b| &b.records)
        .filter(|(k, _)| k.rtype == inza_sync::types::CONFLICT_TYPE)
        .count();
    let rejections = server_dump.buckets.iter().map(|b| b.rejections.len()).sum();
    (conflicts, rejections)
}

#[test]
fn pg_simulation() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let seeds: u64 = std::env::var("INZA_PG_SIM_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let steps: usize = std::env::var("INZA_PG_SIM_STEPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(400);
    let first: u64 = std::env::var("INZA_PG_SIM_FIRST_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let (mut conflicts, mut rejections) = (0, 0);
    for seed in first..first + seeds {
        let (c, r) = run_seed(&rt, seed, steps);
        conflicts += c;
        rejections += r;
    }
    // The workload must reach the interesting paths.
    assert!(
        conflicts > 0 && rejections > 0,
        "conflicts {conflicts}, rejections {rejections}"
    );
}
