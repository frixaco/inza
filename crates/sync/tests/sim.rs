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
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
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
}

#[test]
#[ignore]
fn sim_one_seed() {
    let seed = env_u64("INZA_SIM_SEED", 0);
    let steps = env_u64("INZA_SIM_STEPS", 250) as usize;
    match run(&SimConfig::from_seed(seed, steps)) {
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
