//! Runs on wasm32-unknown-unknown in Node: the bundled tz database,
//! answering, replay, and the optimizer must work in the browser, and give
//! the native golden results (tests/common/golden.rs): equal integers,
//! floats within tolerance.
//!
//! `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner
//! cargo test -p inza-sched --target wasm32-unknown-unknown --test wasm`
#![cfg(all(target_family = "wasm", target_os = "unknown"))]

mod common;

use common::{DAY, T0};
use inza_sched::*;
use wasm_bindgen_test::wasm_bindgen_test;

#[wasm_bindgen_test]
fn golden_values_match_native() {
    common::golden::check();
}

#[wasm_bindgen_test]
fn time_zones_and_optimizer_work_in_wasm() {
    let b = DayBoundary {
        timezone: "Europe/Berlin".into(),
        day_start_hour: 4,
    };
    let day = day_context(&b, T0).unwrap();
    assert_eq!(day.next_day_start_ms - day.day_start_ms, DAY);
    // 2026-03-29: the clocks go forward, a 23-hour day.
    let spring = day_context(&b, 1_774_695_600_000).unwrap();
    assert_eq!(
        spring.next_day_start_ms - spring.day_start_ms,
        23 * 3_600_000
    );

    let histories: Vec<CardHistory> = (0..100)
        .map(|c| CardHistory {
            card_id: format!("c{c}"),
            reviews: (0..6)
                .map(|r| ReplayReview {
                    day: 3i32.pow(r) - 1,
                    grade: if fuzz_factor(fuzz_seed(&format!("c{c}"), r)) < 0.1 {
                        Grade::Again
                    } else {
                        Grade::Good
                    },
                })
                .collect(),
        })
        .collect();
    let r = optimize_parameters(&OptimizeInput {
        histories,
        current_parameters: vec![],
        num_relearning_steps: 1,
    })
    .unwrap();
    assert_eq!(r.review_count, 500);
    assert_eq!(r.parameters.len(), 21);
}
