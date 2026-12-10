//! Golden values: answers, replay, and FSRS states computed on native
//! (aarch64-apple-darwin) and checked on every platform, including
//! wasm32-unknown-unknown (tests/wasm.rs).
//!
//! Integers (phase, due, interval, steps, lapses) must be equal: they are
//! what a device stores in a review event. FSRS floats must be equal within
//! a small tolerance: std `powf`/`exp`/`ln` differ in the last bits between
//! platforms (wasm32 uses a libm port), so bit equality is not promised.
//!
//! To regenerate after a deliberate change, print `compute()` in the
//! format of `GOLDEN` and review the diff.

use inza_sched::*;

use super::{DAY, HOUR, MIN, T0, ctx, input};

/// A golden row: integers that must be equal, floats that must be close.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub label: String,
    pub ints: Vec<i64>,
    pub floats: Vec<f32>,
}

fn sched_row(label: String, s: &Schedule) -> Row {
    let (kind, value) = match s.due {
        Due::New { position } => (0, i64::from(position)),
        Due::At { ms } => (1, ms - T0),
        Due::Day { day } => (2, i64::from(day)),
    };
    let phase = match s.phase {
        Phase::New => 0,
        Phase::Learning => 1,
        Phase::Review => 2,
        Phase::Relearning => 3,
    };
    let m = s.memory.expect("answered");
    Row {
        label,
        ints: vec![
            phase,
            kind,
            value,
            s.interval_days.into(),
            s.step_secs.into(),
            s.remaining_steps.into(),
            s.lapses.into(),
        ],
        floats: vec![m.stability, m.difficulty],
    }
}

fn presets() -> Vec<(&'static str, DeckPreset)> {
    let mut params = default_parameters();
    params[2] = 3.5;
    params[8] = 1.7;
    params[20] = 0.3;
    vec![
        ("default", DeckPreset::default()),
        (
            "no-steps",
            DeckPreset {
                learning_steps_mins: vec![],
                relearning_steps_mins: vec![],
                ..DeckPreset::default()
            },
        ),
        (
            "custom",
            DeckPreset {
                learning_steps_mins: vec![5.0, 1440.0],
                relearning_steps_mins: vec![30.0],
                desired_retention: 0.85,
                fsrs_parameters: params,
                ..DeckPreset::default()
            },
        ),
    ]
}

const SEQUENCE: [(i64, Grade); 10] = [
    (0, Grade::Good),
    (10 * MIN, Grade::Good),
    (3 * DAY, Grade::Good),
    (10 * DAY, Grade::Again),
    (10 * DAY + 30 * MIN, Grade::Good),
    (13 * DAY, Grade::Hard),
    (30 * DAY, Grade::Easy),
    (30 * DAY + HOUR, Grade::Again),
    (31 * DAY, Grade::Good),
    (95 * DAY, Grade::Good),
];

/// Computes every golden row on this platform.
pub fn compute() -> Vec<Row> {
    let mut rows = vec![];
    for (name, p) in presets() {
        let mut s = Schedule::new(0);
        let mut log = vec![];
        for (i, (offset, grade)) in SEQUENCE.into_iter().enumerate() {
            let out = answer_card(&input("golden", &s, grade, ctx(T0 + offset), &p)).unwrap();
            s = out.schedule;
            log.push(ReplayReview {
                day: s.last_review_day.unwrap(),
                grade,
            });
            rows.push(sched_row(format!("{name} answer {i}"), &s));
        }
        let m = replay_memory(&log, &p.fsrs_parameters).unwrap().unwrap();
        rows.push(Row {
            label: format!("{name} replay"),
            ints: vec![],
            floats: vec![m.stability, m.difficulty],
        });
    }
    // Load balancing (its weights use powf).
    let d = ctx(T0);
    let start = super::review(d.today, 5, 30.0, 30);
    for i in 0..6 {
        let mut inp = input(
            &format!("lb{i}"),
            &start,
            Grade::Good,
            d,
            &DeckPreset::default(),
        );
        inp.load_balance = Some(LoadBalanceInfo {
            due_per_day: (0..120).map(|day| (day * 7 + i * 3) % 23).collect(),
            sibling_due_days: vec![],
        });
        let s = answer_card(&inp).unwrap().schedule;
        rows.push(sched_row(format!("load balance {i}"), &s));
    }
    // FSRS states and retrievability.
    for (stability, difficulty, elapsed) in [(0.5, 8.0, 1), (10.0, 5.0, 7), (200.0, 2.0, 365)] {
        let m = MemoryState {
            stability,
            difficulty,
        };
        let n = next_memory_states(Some(m), elapsed, &[], 0.9).unwrap();
        let mut floats = vec![];
        for g in Grade::ALL {
            let x = n.for_grade(g);
            floats.extend([x.interval_days, x.memory.stability, x.memory.difficulty]);
        }
        floats.push(current_retrievability(m, elapsed, &[]).unwrap());
        rows.push(Row {
            label: format!("states {stability} {difficulty} {elapsed}"),
            ints: vec![],
            floats,
        });
    }
    rows
}

/// Floats agree within this relative error (or this absolute error near 0).
pub const REL_TOLERANCE: f32 = 1e-5;
pub const ABS_TOLERANCE: f32 = 1e-6;

/// Checks this platform's results against [`GOLDEN`].
pub fn check() {
    let rows = compute();
    assert_eq!(rows.len(), GOLDEN.len(), "row count");
    for (row, (label, ints, floats)) in rows.iter().zip(GOLDEN) {
        assert_eq!(row.label, *label);
        assert_eq!(row.ints, *ints, "{label}: integers differ");
        assert_eq!(row.floats.len(), floats.len(), "{label}");
        for (i, (got, want)) in row.floats.iter().zip(*floats).enumerate() {
            let diff = (got - want).abs();
            assert!(
                diff <= ABS_TOLERANCE || diff <= REL_TOLERANCE * want.abs(),
                "{label}: float {i} is {got}, golden {want}"
            );
        }
    }
}

#[rustfmt::skip]
pub const GOLDEN: &[(&str, &[i64], &[f32])] = &[
    ("default answer 0", &[1, 1, 613000, 0, 600, 1, 0], &[2.3065, 2.118104]),
    ("default answer 1", &[2, 2, 20456, 2, 0, 0, 0], &[2.3065, 2.1112142]),
    ("default answer 2", &[2, 2, 20472, 15, 0, 0, 0], &[13.835848, 2.1043313]),
    ("default answer 3", &[3, 1, 864617000, 2, 600, 1, 1], &[1.6153433, 7.3899755]),
    ("default answer 4", &[2, 2, 20466, 2, 0, 0, 1], &[1.6445541, 7.377814]),
    ("default answer 5", &[2, 2, 20471, 4, 0, 0, 1], &[4.2920094, 8.244499]),
    ("default answer 6", &[2, 2, 20513, 29, 0, 0, 1], &[25.588785, 7.643121]),
    ("default answer 7", &[3, 1, 2596305000, 7, 600, 1, 2], &[7.339689, 9.210538]),
    ("default answer 8", &[2, 2, 20492, 7, 0, 0, 2], &[8.2806635, 9.196556]),
    ("default answer 9", &[2, 2, 20572, 23, 0, 0, 2], &[25.469536, 9.182588]),
    ("default replay", &[], &[25.469536, 9.182588]),
    ("no-steps answer 0", &[2, 2, 20456, 2, 0, 0, 0], &[2.3065, 2.118104]),
    ("no-steps answer 1", &[2, 2, 20457, 3, 0, 0, 0], &[2.3065, 2.1112142]),
    ("no-steps answer 2", &[2, 2, 20472, 15, 0, 0, 0], &[13.835848, 2.1043313]),
    ("no-steps answer 3", &[2, 2, 20466, 2, 0, 0, 1], &[1.6153433, 7.3899755]),
    ("no-steps answer 4", &[2, 2, 20468, 4, 0, 0, 1], &[1.6445541, 7.377814]),
    ("no-steps answer 5", &[2, 2, 20472, 5, 0, 0, 1], &[4.2920094, 8.244499]),
    ("no-steps answer 6", &[2, 2, 20513, 29, 0, 0, 1], &[25.588785, 7.643121]),
    ("no-steps answer 7", &[2, 2, 20491, 7, 0, 0, 2], &[7.339689, 9.210538]),
    ("no-steps answer 8", &[2, 2, 20494, 9, 0, 0, 2], &[8.2806635, 9.196556]),
    ("no-steps answer 9", &[2, 2, 20572, 23, 0, 0, 2], &[25.469536, 9.182588]),
    ("no-steps replay", &[], &[25.469536, 9.182588]),
    ("custom answer 0", &[1, 2, 20455, 0, 86400, 1, 0], &[3.5, 2.118104]),
    ("custom answer 1", &[2, 2, 20459, 5, 0, 0, 0], &[3.5, 2.1112142]),
    ("custom answer 2", &[2, 2, 20481, 24, 0, 0, 0], &[13.55891, 2.1043313]),
    ("custom answer 3", &[3, 1, 865835000, 3, 1800, 1, 1], &[1.5918621, 7.3899755]),
    ("custom answer 4", &[2, 2, 20468, 4, 0, 0, 1], &[1.6222106, 7.377814]),
    ("custom answer 5", &[2, 2, 20474, 7, 0, 0, 1], &[4.023347, 8.244499]),
    ("custom answer 6", &[2, 2, 20531, 47, 0, 0, 1], &[25.10024, 7.643121]),
    ("custom answer 7", &[3, 1, 2597611000, 12, 1800, 1, 2], &[7.2086964, 9.210538]),
    ("custom answer 8", &[2, 2, 20497, 12, 0, 0, 2], &[7.89583, 9.196556]),
    ("custom answer 9", &[2, 2, 20591, 42, 0, 0, 2], &[26.18766, 9.182588]),
    ("custom replay", &[], &[26.18766, 9.182588]),
    ("load balance 0", &[2, 2, 20533, 79, 0, 0, 0], &[85.02794, 4.990228]),
    ("load balance 1", &[2, 2, 20539, 85, 0, 0, 0], &[85.02794, 4.990228]),
    ("load balance 2", &[2, 2, 20542, 88, 0, 0, 0], &[85.02794, 4.990228]),
    ("load balance 3", &[2, 2, 20535, 81, 0, 0, 0], &[85.02794, 4.990228]),
    ("load balance 4", &[2, 2, 20541, 87, 0, 0, 0], &[85.02794, 4.990228]),
    ("load balance 5", &[2, 2, 20534, 80, 0, 0, 0], &[85.02794, 4.990228]),
    ("states 0.5 8 1", &[], &[0.18934664, 0.18934664, 9.327842, 1.3593346, 1.3593346, 8.657535, 1.9288902, 1.9288902, 7.9872284, 3.1761684, 3.1761684, 7.3169217, 0.8458846]),
    ("states 10 5 7", &[], &[1.3411083, 1.3411083, 8.341763, 20.161499, 20.161499, 6.6659956, 26.89641, 26.89641, 4.990228, 41.645287, 41.645287, 3.3144615, 0.9225904]),
    ("states 200 2 365", &[], &[5.4858456, 5.4858456, 7.355683, 559.6171, 559.6171, 4.6744556, 797.96655, 797.96655, 1.9932283, 1319.9316, 1319.9316, 1.0, 0.8537066]),
];
