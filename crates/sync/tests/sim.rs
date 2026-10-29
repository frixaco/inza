//! The deterministic simulation of SYNC_DESIGN §14.
//!
//! - `sim_many_seeds` runs in CI: `INZA_SIM_SEEDS` seeds (default 48),
//!   starting at `INZA_SIM_FIRST_SEED` (default 0).
//! - `sim_one_seed` reproduces one failure: `INZA_SIM_SEED=… cargo test -p
//!   inza-sync --release sim_one_seed -- --ignored --nocapture`.
//! - `sim_for_duration` runs random seeds for `INZA_SIM_SECONDS` (default
//!   60). The `inza-sync-sim` binary does the same on all cores.

use inza_sync::sim::{SimConfig, SimStats, run};

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
fn sim_many_seeds() {
    let n = env_u64("INZA_SIM_SEEDS", 48);
    let first = env_u64("INZA_SIM_FIRST_SEED", 0);
    let steps = env_u64("INZA_SIM_STEPS", 250) as usize;
    let mut total = SimStats::default();
    for seed in first..first + n {
        match run(&SimConfig::from_seed(seed, steps)) {
            Ok(s) => total.add(&s),
            Err(f) => panic!("{f}"),
        }
    }
    // The workload must exercise the interesting paths.
    assert!(total.rejections > 0, "{total:?}");
    assert!(total.conflicts > 0, "{total:?}");
    assert!(total.device_crashes > 0, "{total:?}");
    assert!(total.lost_responses > 0, "{total:?}");
    assert!(total.media_blobs > 0, "{total:?}");
    assert!(total.failovers > 0, "{total:?}");
}

/// Seeds that found bugs in long runs, with the step count the binary used
/// (`100 + seed % 7 * 100`).
#[test]
fn sim_regressions() {
    const SEEDS: &[u64] = &[
        // A live socket stood below the log horizon after a prune.
        1_880_341_713_256_541,
        // A partial local view rebuild missed the card that a review sat on
        // in the confirmed state after a remap.
        1_880_344_775_098_460,
        // Two copies of one install re-identified the same unsent private
        // events; the sim took the duplicate create for a bug (c137f49).
        1_880_366_741_717_988,
        // A log prune dropped the cached snapshot but not its media
        // references, so a blob stayed referenced for ever (7db8154).
        1_880_374_838_821_170,
    ];
    for &seed in SEEDS {
        let steps = 100 + (seed % 7) as usize * 100;
        if let Err(f) = run(&SimConfig::from_seed(seed, steps)) {
            panic!("{f}");
        }
    }
}

#[test]
#[ignore]
fn sim_one_seed() {
    let seed = env_u64("INZA_SIM_SEED", 0);
    let steps = env_u64("INZA_SIM_STEPS", 250) as usize;
    let mut cfg = SimConfig::from_seed(seed, steps);
    if let Ok(v) = std::env::var("INZA_SIM_CHECK_EVERY") {
        cfg.check_every = v.parse().unwrap();
    }
    match run(&cfg) {
        Ok(s) => println!("seed {seed} ok: {s:?}"),
        Err(f) => panic!("{f}"),
    }
}

#[test]
#[ignore]
fn sim_for_duration() {
    let secs = env_u64("INZA_SIM_SECONDS", 60);
    let start = std::time::Instant::now();
    let mut seed = env_u64("INZA_SIM_FIRST_SEED", 1_000_000);
    let mut n = 0;
    while start.elapsed().as_secs() < secs {
        let steps = 100 + (seed % 7) as usize * 100;
        if let Err(f) = run(&SimConfig::from_seed(seed, steps)) {
            panic!("{f}");
        }
        seed += 1;
        n += 1;
    }
    println!("{n} seeds without failure");
}
