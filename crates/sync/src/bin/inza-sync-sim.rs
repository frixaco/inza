//! Long simulation runs (SYNC_DESIGN §14: sync is ready after 24 hours with
//! no failure).
//!
//! ```text
//! INZA_SIM_SECONDS=86400 cargo run -p inza-sync --release --bin inza-sync-sim
//! ```
//!
//! Environment: `INZA_SIM_SECONDS` (default 60), `INZA_SIM_THREADS`
//! (default: all cores), `INZA_SIM_FIRST_SEED` (default: from the clock).
//! Each thread runs seeds `first + thread, first + thread + threads, …`.
//! The first failure prints its seed and stops the run with exit code 1.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use inza_sync::sim::{SimConfig, SimStats, run};

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

fn main() {
    let secs = env_u64("INZA_SIM_SECONDS").unwrap_or(60);
    let threads = env_u64("INZA_SIM_THREADS").unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get() as u64)
            .unwrap_or(4)
    });
    let first = env_u64("INZA_SIM_FIRST_SEED").unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            << 20
    });
    println!("simulating for {secs} s on {threads} threads, seeds from {first}");
    let deadline = Instant::now() + Duration::from_secs(secs);
    let failed = Arc::new(AtomicBool::new(false));
    let seeds = Arc::new(AtomicU64::new(0));
    let events = Arc::new(AtomicU64::new(0));
    let totals = Arc::new(Mutex::new(SimStats::default()));
    let mut handles = Vec::new();
    for t in 0..threads {
        let (failed, seeds, events, totals) = (
            failed.clone(),
            seeds.clone(),
            events.clone(),
            totals.clone(),
        );
        handles.push(std::thread::spawn(move || {
            let mut seed = first + t;
            while Instant::now() < deadline && !failed.load(Ordering::Relaxed) {
                let steps = 100 + (seed % 7) as usize * 100;
                match run(&SimConfig::from_seed(seed, steps)) {
                    Ok(s) => {
                        seeds.fetch_add(1, Ordering::Relaxed);
                        events.fetch_add(s.events, Ordering::Relaxed);
                        totals.lock().unwrap().add(&s);
                    }
                    Err(f) => {
                        failed.store(true, Ordering::Relaxed);
                        eprintln!("{f}");
                    }
                }
                seed += threads;
            }
        }));
    }
    let start = Instant::now();
    let mut last = Instant::now();
    while handles.iter().any(|h| !h.is_finished()) {
        std::thread::sleep(Duration::from_millis(200));
        if last.elapsed() >= Duration::from_secs(60) {
            last = Instant::now();
            println!(
                "{:>6} s: {} seeds, {} server events",
                start.elapsed().as_secs(),
                seeds.load(Ordering::Relaxed),
                events.load(Ordering::Relaxed)
            );
        }
    }
    for h in handles {
        let _ = h.join();
    }
    println!(
        "done: {} seeds, {} server events, {}",
        seeds.load(Ordering::Relaxed),
        events.load(Ordering::Relaxed),
        if failed.load(Ordering::Relaxed) {
            "FAILED"
        } else {
            "no failure"
        }
    );
    println!("totals: {:?}", totals.lock().unwrap());
    if failed.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
}
