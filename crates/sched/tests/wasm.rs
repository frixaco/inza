//! Smoke test that runs on wasm32-unknown-unknown: the bundled tz database,
//! answering, replay, and the optimizer must work in the browser, and give
//! the same results as native.
#![cfg(all(target_family = "wasm", target_os = "unknown"))]

use inza_sched::*;
use wasm_bindgen_test::wasm_bindgen_test;

const DAY: i64 = 86_400_000;
const T0: i64 = 1_767_268_800_000;

#[wasm_bindgen_test]
fn scheduling_works_in_wasm() {
    let b = DayBoundary {
        timezone: "Europe/Berlin".into(),
        day_start_hour: 4,
    };
    let day = day_context(&b, T0).unwrap();
    assert_eq!(day.next_day_start_ms - day.day_start_ms, DAY);

    let p = DeckPreset::default();
    let mut s = Schedule::new(0);
    let mut reviews = vec![];
    for (i, g) in [Grade::Good, Grade::Good, Grade::Again, Grade::Easy]
        .into_iter()
        .enumerate()
    {
        let t = T0 + i as i64 * 3 * DAY;
        let input = AnswerInput {
            card_id: "c".into(),
            schedule: s.clone(),
            grade: g,
            day: day_context(&b, t).unwrap(),
            preset: p.clone(),
            duration_ms: 0,
            load_balance: None,
        };
        s = answer_card(&input).unwrap().schedule;
        reviews.push(ReplayReview {
            time_ms: t,
            grade: g,
        });
    }
    assert_eq!(replay_memory(&reviews, &b, &[]).unwrap(), s.memory);

    let histories: Vec<CardHistory> = (0..100)
        .map(|c| CardHistory {
            card_id: format!("c{c}"),
            reviews: (0..6)
                .map(|r| ReplayReview {
                    time_ms: T0 + (3i64.pow(r) - 1) * DAY,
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
        boundary: b,
        current_parameters: vec![],
        num_relearning_steps: 1,
    })
    .unwrap();
    assert_eq!(r.review_count, 500);
}
