//! Learner actions: forget, set due date (and its text syntax),
//! reposition, bury and unbury.

mod common;

use std::collections::BTreeSet;

use common::*;
use inza_sched::*;

fn spec(min_days: u32, max_days: u32, reset_interval: bool) -> DueDateSpec {
    DueDateSpec {
        min_days,
        max_days,
        reset_interval,
    }
}

// ---------- due date syntax ----------

#[test]
fn due_date_syntax_valid() {
    let cases = [
        ("0", spec(0, 0, false)),
        ("1", spec(1, 1, false)),
        ("1-7", spec(1, 7, false)),
        ("5!", spec(5, 5, true)),
        ("1-7!", spec(1, 7, true)),
        ("0!", spec(0, 0, true)),
        // A reversed range is the same range, as in Anki.
        ("7-1", spec(1, 7, false)),
        ("70-50!", spec(50, 70, true)),
        ("3-3", spec(3, 3, false)),
        // Leading zeros are digits.
        ("007", spec(7, 7, false)),
        // Surrounding whitespace is ignored.
        ("  1-7 ", spec(1, 7, false)),
        ("\t5!\n", spec(5, 5, true)),
        ("36500", spec(MAX_INTERVAL_DAYS, MAX_INTERVAL_DAYS, false)),
        ("0-36500", spec(0, MAX_INTERVAL_DAYS, false)),
    ];
    for (text, want) in cases {
        let got: DueDateSpec = text.parse().unwrap_or_else(|e| panic!("{text:?}: {e}"));
        assert_eq!(got, want, "{text:?}");
        assert_eq!(got.validate(), Ok(()));
    }
}

#[test]
fn due_date_syntax_invalid() {
    for text in [
        "", " ", "!", "-1", "+1", "1-", "-", "-7", "1--7", "1-2-3", "a", "1a", "1.5", "5!!", "!5",
        "1 - 7", "5 !", "1 7", "1,7", "١", "５", "1-7!!",
    ] {
        match text.parse::<DueDateSpec>() {
            Err(SchedError::InvalidOption { option, message }) => {
                assert_eq!(option, "due date");
                assert!(message.contains("such as 0 (today)"), "{text:?}: {message}");
            }
            other => panic!("{text:?} should be a syntax error, got {other:?}"),
        }
    }
    // Above the maximum interval, including values that overflow u32.
    for text in [
        "36501",
        "1-36501",
        "36501-1!",
        "4294967296",
        "99999999999999999999",
    ] {
        match text.parse::<DueDateSpec>() {
            Err(SchedError::InvalidOption { message, .. }) => {
                assert!(message.contains("more than 36500"), "{text:?}: {message}");
            }
            other => panic!("{text:?} should be too large, got {other:?}"),
        }
    }
}

#[test]
fn due_date_spec_validate_refuses_delays_above_the_maximum() {
    // A delay past the maximum interval is refused, not wrapped around.
    for far in [
        spec(3_000_000_000, 3_000_000_000, false),
        spec(0, MAX_INTERVAL_DAYS + 1, true),
        spec(MAX_INTERVAL_DAYS + 1, 0, false),
    ] {
        assert!(
            matches!(
                far.validate(),
                Err(SchedError::InvalidOption {
                    option: "due date",
                    ..
                })
            ),
            "{far:?}"
        );
    }
    assert_eq!(spec(0, MAX_INTERVAL_DAYS, true).validate(), Ok(()));
}

// ---------- set due date ----------

#[test]
fn set_due_date_range_is_inclusive_and_spread() {
    let d = ctx(T0);
    let rev = review(d.today, 10, 10.0, 4);
    let mut seen = BTreeSet::new();
    for i in 0..300 {
        let card = format!("c{i}");
        let s = set_due_date(&card, &rev, spec(1, 7, false), &d);
        let delay = due_day(&s) - d.today;
        assert!((1..=7).contains(&delay), "{delay}");
        // Interval: days since the last review plus the delay.
        assert_eq!(s.interval_days, 4 + delay as u32);
        // A reversed spec is the same range.
        assert_eq!(set_due_date(&card, &rev, spec(7, 1, false), &d), s);
        seen.insert(delay);
    }
    assert_eq!(seen, (1..=7).collect());
}

#[test]
fn set_due_date_keeps_memory_and_counts_and_clears_steps() {
    let d = ctx(T0);
    let learning = answer(
        "c",
        &Schedule::new(9),
        Grade::Good,
        T0 - HOUR,
        &DeckPreset::default(),
    );
    assert_eq!(learning.phase, Phase::Learning);
    let s = set_due_date("c", &learning, spec(3, 3, false), &d);
    assert_eq!(s.phase, Phase::Review);
    assert_eq!(s.due, Due::Day { day: d.today + 3 });
    assert_eq!((s.step_secs, s.remaining_steps), (0, 0));
    assert_eq!(
        (s.memory, s.reps, s.lapses),
        (learning.memory, learning.reps, learning.lapses)
    );
    assert_eq!(s.last_review_day, learning.last_review_day);
    // Answered today: 0 days elapsed, so the interval is the delay.
    assert_eq!(s.interval_days, 3);
    // A new card becomes a review card with no memory state.
    let s = set_due_date("c", &Schedule::new(42), spec(2, 2, false), &d);
    assert_eq!((s.phase, s.memory), (Phase::Review, None));
    // "0!" on a reviewed card: due today, interval at least a day.
    let s = set_due_date("c", &review(d.today, 30, 30.0, 12), spec(0, 0, true), &d);
    assert_eq!((due_day(&s), s.interval_days), (d.today, 1));
    // "0" without "!": the days since the last review.
    let s = set_due_date("c", &review(d.today, 30, 30.0, 12), spec(0, 0, false), &d);
    assert_eq!(s.interval_days, 12);
}

// ---------- forget ----------

#[test]
fn forget_resets_to_new_at_the_position() {
    let rev = Schedule {
        lapses: 3,
        reps: 12,
        ..review(DAY0, 30, 30.0, 30)
    };
    let kept = forget(&rev, 5, false);
    assert_eq!(kept.phase, Phase::New);
    assert_eq!(kept.due, Due::New { position: 5 });
    assert_eq!(
        (kept.interval_days, kept.step_secs, kept.remaining_steps),
        (0, 0, 0)
    );
    assert_eq!((kept.memory, kept.last_review_day), (None, None));
    assert_eq!((kept.reps, kept.lapses), (12, 3));
    let reset = forget(&rev, 8, true);
    assert_eq!((reset.reps, reset.lapses), (0, 0));
    assert_eq!(reset, Schedule::new(8));
}

// ---------- reposition ----------

fn np(id: &str, position: u32) -> NewPosition {
    NewPosition {
        card_id: id.into(),
        position,
    }
}

fn rspec(start: u32, step: u32, randomize: bool, seed: u64, shift: bool) -> RepositionSpec {
    RepositionSpec {
        start,
        step,
        randomize,
        seed,
        shift_existing: shift,
    }
}

#[test]
fn reposition_without_shift_moves_only_the_selection() {
    let selected = [np("c", 30), np("a", 10), np("b", 20)];
    let others = [np("x", 0), np("y", 12), np("z", 100)];
    // Current order a, b, c → 10, 15, 20. a keeps 10, so it is not listed.
    let out = reposition(&selected, &others, rspec(10, 5, false, 0, false));
    assert_eq!(out, vec![np("b", 15), np("c", 20)]);
    // Ties in position are ordered by card ID.
    let out = reposition(&[np("k", 1), np("j", 1)], &[], rspec(5, 1, false, 0, false));
    assert_eq!(out, vec![np("j", 5), np("k", 6)]);
    // Step 0 counts as 1.
    let out = reposition(&selected, &[], rspec(0, 0, false, 0, false));
    assert_eq!(out, vec![np("a", 0), np("b", 1), np("c", 2)]);
}

#[test]
fn reposition_with_shift_moves_later_cards_by_count_times_step() {
    let selected = [np("a", 50), np("b", 51)];
    // "a" is also listed among the others (the deck's new cards); it must
    // not be shifted as well.
    let others = [np("x", 2), np("y", 3), np("z", 9), np("a", 50)];
    let out = reposition(&selected, &others, rspec(3, 2, false, 0, true));
    // Selected: 3, 5. Others at or after 3 move by 2 × 2 = 4; x stays.
    assert_eq!(out, vec![np("a", 3), np("b", 5), np("y", 7), np("z", 13)]);
    // Nothing selected: nothing moves.
    assert!(reposition(&[], &others, rspec(0, 1, false, 0, true)).is_empty());
}

#[test]
fn reposition_randomized_is_a_seeded_permutation() {
    let selected: Vec<NewPosition> = (0..12).map(|i| np(&format!("c{i:02}"), i)).collect();
    let run = |seed| reposition(&selected, &[], rspec(100, 1, true, seed, false));
    let positions = |out: &[NewPosition]| {
        let mut all: Vec<(String, u32)> = selected
            .iter()
            .map(|c| {
                let p = out
                    .iter()
                    .find(|o| o.card_id == c.card_id)
                    .map_or(c.position, |o| o.position);
                (c.card_id.clone(), p)
            })
            .collect();
        all.sort_by_key(|(_, p)| *p);
        all
    };
    let a = positions(&run(1));
    assert_eq!(a, positions(&run(1)), "same seed, same order");
    let ps: Vec<u32> = a.iter().map(|(_, p)| *p).collect();
    assert_eq!(ps, (100..112).collect::<Vec<_>>());
    let order = |v: &[(String, u32)]| v.iter().map(|(c, _)| c.clone()).collect::<Vec<_>>();
    let sorted: Vec<String> = (0..12).map(|i| format!("c{i:02}")).collect();
    assert_ne!(order(&a), sorted, "shuffled");
    assert_ne!(
        order(&a),
        order(&positions(&run(2))),
        "another seed, another order"
    );
}

#[test]
fn with_position_changes_only_new_cards() {
    let s = with_position(&Schedule::new(1), 9);
    assert_eq!(s.due, Due::New { position: 9 });
    let rev = review(DAY0, 5, 5.0, 5);
    assert_eq!(with_position(&rev, 9), rev);
}

// ---------- bury ----------

#[test]
fn bury_keeps_other_flags_and_lasts_until_the_next_day() {
    let d = ctx(T0);
    let flags = CardFlags {
        suspended: true,
        buried_until_day: None,
    };
    let b = bury_manually(flags, &d);
    assert!(b.suspended);
    assert_eq!(b.buried_until_day, Some(d.today + 1));
    assert!(is_buried(b, d.today));
    assert!(!is_buried(b, d.today + 1));
    // Burying a card buried yesterday renews it for today.
    let old = bury_manually(CardFlags::default(), &ctx(T0 - DAY));
    assert!(!is_buried(old, d.today));
    assert!(is_buried(bury_manually(old, &d), d.today));
    let u = unbury(b);
    assert!(u.suspended && !is_buried(u, d.today));
    assert_eq!(u.buried_until_day, None);
}
