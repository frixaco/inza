//! Answering: every phase × grade, steps of a day or more, the day
//! boundary, fuzz ranges, load balancing, and leeches. Expected values come
//! from Anki's v3 scheduler rules with FSRS and from the FSRS intervals.

mod common;

use std::collections::BTreeSet;

use common::*;
use inza_sched::*;

fn fsrs(s: &Schedule, today: i32, p: &DeckPreset) -> MemoryNextStates {
    let memory = if s.phase == Phase::New {
        None
    } else {
        s.memory
    };
    next_memory_states(
        memory,
        s.elapsed_days(today),
        &p.fsrs_parameters,
        p.desired_retention,
    )
    .unwrap()
}

/// The learning-step fuzz bounds: up to 25% more, at most 5 minutes.
fn step_window(now: i64, secs: u32) -> std::ops::RangeInclusive<i64> {
    let extra = (secs / 4).min(300);
    now + i64::from(secs) * 1000..=now + i64::from(secs + extra) * 1000
}

/// One expected result: phase, step seconds, remaining steps.
type Step = (Phase, u32, u32);

#[test]
fn every_phase_and_grade_with_default_steps() {
    let p = DeckPreset::default(); // learn 1m 10m, relearn 10m
    let now = T0;
    let d = ctx(now);
    let today = d.today;
    let new = Schedule::new(3);
    let learning = answer("c", &new, Grade::Good, now - 10 * MIN, &p);
    assert_eq!(
        (learning.phase, learning.remaining_steps),
        (Phase::Learning, 1)
    );
    let rev = review(today, 10, 10.0, 10);
    let relearning = answer("c", &rev, Grade::Again, now - 10 * MIN, &p);
    assert_eq!(
        (relearning.phase, relearning.remaining_steps),
        (Phase::Relearning, 1)
    );

    let cases: [(&Schedule, [Option<Step>; 4]); 4] = [
        (
            &new,
            [
                Some((Phase::Learning, 60, 2)),
                // Between the first and second step.
                Some((Phase::Learning, 330, 2)),
                Some((Phase::Learning, 600, 1)),
                None,
            ],
        ),
        (
            &learning,
            [
                Some((Phase::Learning, 60, 2)),
                // Hard repeats the current (last) step.
                Some((Phase::Learning, 600, 1)),
                None,
                None,
            ],
        ),
        (&rev, [Some((Phase::Relearning, 600, 1)), None, None, None]),
        (
            &relearning,
            [
                Some((Phase::Relearning, 600, 1)),
                // One step: Hard is 1.5 × the step.
                Some((Phase::Relearning, 900, 1)),
                None,
                None,
            ],
        ),
    ];
    for (start, expected) in cases {
        let states = fsrs(start, today, &p);
        let inp = input("c", start, Grade::Good, d, &p);
        let all = preview_answers(&inp).unwrap();
        let mut review_days = vec![];
        for (grade, want) in Grade::ALL.into_iter().zip(expected) {
            let out = answer_card(&AnswerInput {
                grade,
                ..inp.clone()
            })
            .unwrap();
            let label = format!("{:?} {grade:?}", start.phase);
            // The preview shows exactly what the answer does.
            let preview = match grade {
                Grade::Again => &all.again,
                Grade::Hard => &all.hard,
                Grade::Good => &all.good,
                Grade::Easy => &all.easy,
            };
            assert_eq!(preview, &out, "{label}");
            let s = &out.schedule;
            assert_eq!(s.validate(), Ok(()), "{label}");
            assert_eq!(s.reps, start.reps + 1, "{label}");
            assert_eq!(s.last_review_day, Some(today), "{label}");
            assert_eq!(s.memory, Some(states.for_grade(grade).memory), "{label}");
            let lapse = start.phase == Phase::Review && grade == Grade::Again;
            assert_eq!(s.lapses, start.lapses + u32::from(lapse), "{label}");
            match want {
                Some((phase, secs, remaining)) => {
                    assert_eq!(
                        (s.phase, s.step_secs, s.remaining_steps),
                        (phase, secs, remaining),
                        "{label}"
                    );
                    assert!(
                        step_window(now, secs).contains(&due_ms(s)),
                        "{label}: {:?}",
                        s.due
                    );
                    assert_eq!(s.interval(), Interval::Seconds { secs }, "{label}");
                }
                None => {
                    assert_eq!(s.phase, Phase::Review, "{label}");
                    assert_eq!(due_day(s), today + s.interval_days as i32, "{label}");
                    assert_eq!(
                        s.interval(),
                        Interval::Days {
                            days: s.interval_days
                        }
                    );
                    review_days.push(s.interval_days);
                }
            }
            if s.phase == Phase::Relearning {
                // The interval the card gets back: after Again, the FSRS
                // Again interval, rounded, at least a day (no fuzz while
                // relearning); after Hard, unchanged.
                let expected = if grade == Grade::Again {
                    states.again.interval_days.round().max(1.0) as u32
                } else {
                    start.interval_days
                };
                assert_eq!(s.interval_days, expected, "{label}");
            }
        }
        // Passing grades that leave the steps are strictly ordered.
        assert!(
            review_days.windows(2).all(|w| w[0] < w[1]),
            "{:?}: {review_days:?}",
            start.phase
        );
    }
}

#[test]
fn steps_of_a_day_or_more_are_due_on_days() {
    // At 12:00 with the day starting at 04:00, the next day starts in 16 h.
    // A step reaching it is due on day today + (secs - 16 h) / 24 h + 1, as
    // in Anki.
    let p = DeckPreset {
        learning_steps_mins: vec![1440.0, 4320.0],
        relearning_steps_mins: vec![1440.0],
        ..DeckPreset::default()
    };
    let d = ctx(T0);
    let today = d.today;
    let new = Schedule::new(0);
    let check = |s: &Schedule, grade, phase, secs, days: i32| {
        let out = answer_card(&input("c", s, grade, d, &p)).unwrap();
        let after = &out.schedule;
        let label = format!("{:?} {grade:?}", s.phase);
        assert_eq!((after.phase, after.step_secs), (phase, secs), "{label}");
        assert_eq!(after.due, Due::Day { day: today + days }, "{label}");
        assert_eq!(
            after.interval(),
            Interval::Days { days: days as u32 },
            "{label}"
        );
        assert_eq!(after.validate(), Ok(()));
        out.schedule
    };
    check(&new, Grade::Again, Phase::Learning, 86_400, 1);
    // Hard on the first step: halfway to the second step (2 days).
    check(&new, Grade::Hard, Phase::Learning, 172_800, 2);
    let second = check(&new, Grade::Good, Phase::Learning, 259_200, 3);
    // Hard on the last step repeats it.
    check(&second, Grade::Hard, Phase::Learning, 259_200, 3);
    let rev = review(today, 20, 20.0, 20);
    let relearn = check(&rev, Grade::Again, Phase::Relearning, 86_400, 1);
    // One relearning step of a day: Hard is 1.5 days, rounded to 2 days.
    check(&relearn, Grade::Hard, Phase::Relearning, 172_800, 2);

    // One learning step of 3 days: Hard is 1.5 × the step, but at most a
    // day more, so 4 days (not 4.5 rounded to 5).
    let long = DeckPreset {
        learning_steps_mins: vec![4320.0],
        ..DeckPreset::default()
    };
    let hard = answer_card(&input("c", &new, Grade::Hard, d, &long))
        .unwrap()
        .schedule;
    assert_eq!(
        (hard.phase, hard.step_secs, hard.remaining_steps),
        (Phase::Learning, 345_600, 1)
    );
    assert_eq!(hard.due, Due::Day { day: today + 4 });

    // Answered at 03:00, one hour before the day starts: a 1-day step is
    // due on the next day, which starts in an hour.
    let late = ctx(d.next_day_start_ms - HOUR);
    let out = answer_card(&input("c", &new, Grade::Again, late, &p)).unwrap();
    assert_eq!(
        out.schedule.due,
        Due::Day {
            day: late.today + 1
        }
    );
}

#[test]
fn a_step_that_reaches_the_day_start_becomes_interday() {
    let p = DeckPreset::default();
    let d = ctx(T0);
    // Good on a new card: a 10-minute step.
    let at = |now: i64| {
        answer_card(&input("c", &Schedule::new(0), Grade::Good, ctx(now), &p))
            .unwrap()
            .schedule
            .due
    };
    assert_eq!(
        at(d.next_day_start_ms - 600_000),
        Due::Day { day: d.today + 1 }
    );
    assert!(matches!(at(d.next_day_start_ms - 601_000), Due::At { .. }));
}

#[test]
fn the_day_boundary_uses_real_time_across_dst() {
    // Europe/Berlin, Saturday 2026-03-28 12:00 CET (11:00 UTC). The next
    // day starts on Sunday at 04:00 CEST (02:00 UTC), 15 hours later, not
    // 16 as the wall clock suggests.
    let b = boundary("Europe/Berlin", 4);
    let now = 1_774_695_600_000; // 2026-03-28T11:00:00Z
    let d = day_context(&b, now).unwrap();
    assert_eq!(d.secs_until_next_day(), 15 * 3600);
    let due = |mins: f32| {
        let p = DeckPreset {
            learning_steps_mins: vec![mins],
            ..DeckPreset::default()
        };
        answer_card(&input("c", &Schedule::new(0), Grade::Again, d, &p))
            .unwrap()
            .schedule
            .due
    };
    assert_eq!(due(900.0), Due::Day { day: d.today + 1 });
    assert!(matches!(due(899.0), Due::At { .. }));

    // America/New_York, Saturday 2026-10-31 12:00 EDT (16:00 UTC). The
    // next day starts at 04:00 EST (09:00 UTC), 17 hours later.
    let b = boundary("America/New_York", 4);
    let d = day_context(&b, 1_793_462_400_000).unwrap(); // 2026-10-31T16:00:00Z
    assert_eq!(d.secs_until_next_day(), 17 * 3600);
    let due = |mins: f32| {
        let p = DeckPreset {
            learning_steps_mins: vec![mins],
            ..DeckPreset::default()
        };
        answer_card(&input("c", &Schedule::new(0), Grade::Again, d, &p))
            .unwrap()
            .schedule
            .due
    };
    assert!(matches!(due(1019.0), Due::At { .. }));
    assert_eq!(due(1020.0), Due::Day { day: d.today + 1 });
}

#[test]
fn without_steps_short_term_depends_on_the_parameters() {
    let no_steps = DeckPreset {
        learning_steps_mins: vec![],
        relearning_steps_mins: vec![],
        ..DeckPreset::default()
    };
    let d = ctx(T0);
    // Default parameters allow same-day learning: Again's FSRS interval is
    // under half a day, so the card stays in learning for that long.
    let states = next_memory_states(None, 0, &[], 0.9).unwrap();
    assert!(states.again.interval_days < 0.5);
    let s = answer_card(&input("c", &Schedule::new(0), Grade::Again, d, &no_steps))
        .unwrap()
        .schedule;
    let secs = (states.again.interval_days * 86_400.0) as u32;
    assert_eq!(
        (s.phase, s.step_secs, s.remaining_steps),
        (Phase::Learning, secs, 0)
    );
    assert_eq!(s.validate(), Ok(()));
    // Good's FSRS interval is longer than half a day: the card graduates.
    let good = answer_card(&input("c", &Schedule::new(0), Grade::Good, d, &no_steps))
        .unwrap()
        .schedule;
    assert_eq!(good.phase, Phase::Review);
    assert_eq!(due_day(&good), d.today + good.interval_days as i32);
    // A review lapse without relearning steps also stays same-day when
    // the FSRS Again interval is under half a day.
    let weak = Schedule {
        memory: memory(0.3, 9.0),
        ..review(d.today, 1, 0.3, 1)
    };
    let s = answer_card(&input("c", &weak, Grade::Again, d, &no_steps))
        .unwrap()
        .schedule;
    assert_eq!(s.phase, Phase::Relearning);
    assert_eq!(s.validate(), Ok(()));

    // With w17 = w18 = 0 (short-term off), Again graduates at once.
    let mut params = default_parameters();
    params[17] = 0.0;
    params[18] = 0.0;
    let p = DeckPreset {
        fsrs_parameters: params,
        ..no_steps.clone()
    };
    let s = answer_card(&input("c", &Schedule::new(0), Grade::Again, d, &p))
        .unwrap()
        .schedule;
    assert_eq!(s.phase, Phase::Review);
    assert!(s.interval_days >= 1);
    let s = answer_card(&input("c", &weak, Grade::Again, d, &p))
        .unwrap()
        .schedule;
    assert_eq!(s.phase, Phase::Review);

    // w17 = 0 alone also turns short-term learning off.
    let mut params = default_parameters();
    params[17] = 0.0;
    let p = DeckPreset {
        fsrs_parameters: params,
        ..no_steps
    };
    let s = answer_card(&input("c", &Schedule::new(0), Grade::Again, d, &p))
        .unwrap()
        .schedule;
    assert_eq!(s.phase, Phase::Review);
    assert!(s.interval_days >= 1);
}

#[test]
fn maximum_interval_caps_every_grade() {
    let p = DeckPreset {
        maximum_interval_days: 1,
        ..DeckPreset::default()
    };
    let d = ctx(T0);
    // The phase after Again, Hard, Good, and Easy. A review interval and the
    // interval a relearning card gets back are both capped at 1 day.
    let cases = [
        // A new card with the default steps (1m 10m): only Easy leaves them.
        (
            Schedule::new(0),
            [
                Phase::Learning,
                Phase::Learning,
                Phase::Learning,
                Phase::Review,
            ],
        ),
        (
            review(d.today, 1, 50.0, 40),
            [
                Phase::Relearning,
                Phase::Review,
                Phase::Review,
                Phase::Review,
            ],
        ),
    ];
    for (start, phases) in cases {
        let all = preview_answers(&input("c", &start, Grade::Good, d, &p)).unwrap();
        for (o, phase) in [&all.again, &all.hard, &all.good, &all.easy]
            .into_iter()
            .zip(phases)
        {
            let label = format!("{:?} -> {phase:?}", start.phase);
            assert_eq!(o.schedule.phase, phase, "{label}");
            assert_eq!(o.schedule.validate(), Ok(()), "{label}");
            match phase {
                Phase::Review | Phase::Relearning => {
                    assert_eq!(o.schedule.interval_days, 1, "{label}")
                }
                _ => assert_eq!(o.schedule.interval_days, 0, "{label}"),
            }
        }
    }

    // A previous interval (100) above the maximum (30): every passing grade
    // gives the maximum.
    let p = DeckPreset {
        maximum_interval_days: 30,
        ..DeckPreset::default()
    };
    let start = review(d.today, 100, 200.0, 100);
    assert!(fsrs(&start, d.today, &p).hard.interval_days > 100.0);
    let all = preview_answers(&input("c", &start, Grade::Good, d, &p)).unwrap();
    for o in [&all.hard, &all.good, &all.easy] {
        assert_eq!(
            (o.schedule.phase, o.schedule.interval_days),
            (Phase::Review, 30)
        );
        assert_eq!(due_day(&o.schedule), d.today + 30);
    }
}

// ---------- fuzz ----------

#[test]
fn graduating_fuzz_stays_in_ankis_range_and_covers_it() {
    let p = DeckPreset {
        learning_steps_mins: vec![],
        ..DeckPreset::default()
    };
    let d = ctx(T0);
    let states = next_memory_states(None, 0, &[], 0.9).unwrap();
    let mut seen = BTreeSet::new();
    let mut range = None;
    for i in 0..100 {
        let card = format!("card-{i}");
        let all = preview_answers(&input(&card, &Schedule::new(0), Grade::Good, d, &p)).unwrap();
        // Easy: at least a day more than Good.
        let good = all.good.schedule.interval_days;
        let (lo, hi) = anki_fuzz_range(
            states.easy.interval_days.round().max(1.0),
            good + 1,
            p.maximum_interval_days,
        );
        let easy = all.easy.schedule.interval_days;
        assert!(
            (lo..=hi).contains(&easy),
            "{card}: {easy} not in {lo}..={hi}"
        );
        assert!(easy > good);
        seen.insert(easy);
        range = Some((lo, hi));
    }
    let (lo, hi) = range.unwrap();
    assert!(hi > lo + 1, "the test needs a wide range: {lo}..={hi}");
    assert_eq!(seen, (lo..=hi).collect(), "every day of the range is used");
}

#[test]
fn easy_from_steps_is_at_least_a_day_more_than_good() {
    // Parameters where a new card's Easy stability equals Good's (2.3
    // days): FSRS gives the same interval, but Easy must still be at
    // least one day longer, as in Anki.
    let mut params = default_parameters();
    params[3] = params[2];
    let d = ctx(T0);
    for steps in [vec![], vec![1.0, 10.0]] {
        let p = DeckPreset {
            learning_steps_mins: steps.clone(),
            fsrs_parameters: params.clone(),
            ..DeckPreset::default()
        };
        let states = next_memory_states(None, 0, &params, 0.9).unwrap();
        assert_eq!(states.good.interval_days, states.easy.interval_days);
        let good_days = anki_fuzz_range(states.good.interval_days, 1, 36_500).1;
        for i in 0..20 {
            let card = format!("c{i}");
            let easy = answer_card(&input(&card, &Schedule::new(0), Grade::Easy, d, &p))
                .unwrap()
                .schedule
                .interval_days;
            assert!(
                easy > good_days,
                "steps {steps:?}: easy {easy}, good {good_days}"
            );
        }
    }
}

#[test]
fn review_fuzz_stays_in_ankis_range_and_covers_it() {
    let p = DeckPreset::default();
    let d = ctx(T0);
    // Interval 5, memory stability 30, 30 days since the last review.
    let start = review(d.today, 5, 30.0, 30);
    let states = fsrs(&start, d.today, &p);
    let mut seen = BTreeSet::new();
    let (lo, hi) = anki_fuzz_range(states.good.interval_days, 1, 36_500);
    for i in 0..150 {
        let card = format!("card-{i}");
        let all = preview_answers(&input(&card, &start, Grade::Good, d, &p)).unwrap();
        let (h, g, e) = (
            all.hard.schedule.interval_days,
            all.good.schedule.interval_days,
            all.easy.schedule.interval_days,
        );
        // Passing reviews grow past the previous interval and stay ordered.
        assert!(h > 5 && h < g && g < e, "{h} {g} {e}");
        let (glo, ghi) = anki_fuzz_range(states.good.interval_days, h + 1, 36_500);
        assert!((glo..=ghi).contains(&g), "{g} not in {glo}..={ghi}");
        seen.insert(g);
    }
    // The hard range ends well below the good range here, so every day of
    // the good range is reachable.
    assert!(hi - lo >= 4, "{lo}..={hi}");
    assert_eq!(seen, (lo..=hi).collect());
}

#[test]
fn learning_step_fuzz_is_deterministic_and_bounded() {
    let p = DeckPreset {
        learning_steps_mins: vec![60.0],
        ..DeckPreset::default()
    };
    let d = ctx(T0);
    let mut seen = BTreeSet::new();
    for i in 0..200 {
        let card = format!("c{i}");
        let a = answer_card(&input(&card, &Schedule::new(0), Grade::Again, d, &p)).unwrap();
        let b = answer_card(&input(&card, &Schedule::new(0), Grade::Again, d, &p)).unwrap();
        assert_eq!(a, b);
        // 60 minutes: up to 5 minutes (the cap, not 25%) later.
        let ms = due_ms(&a.schedule);
        assert!((T0 + HOUR..=T0 + HOUR + 5 * MIN).contains(&ms), "{ms}");
        seen.insert((ms - T0 - HOUR) / 1000);
    }
    assert!(seen.len() > 100, "fuzz spreads over the 5 minutes");
    assert!(*seen.last().unwrap() > 250);
}

// ---------- load balancing ----------

fn balanced(
    card: &str,
    s: &Schedule,
    d: DayContext,
    p: &DeckPreset,
    load: &LoadBalanceInfo,
) -> u32 {
    let mut inp = input(card, s, Grade::Good, d, p);
    inp.load_balance = Some(load.clone());
    answer_card(&inp).unwrap().schedule.interval_days
}

#[test]
fn load_balancing_avoids_review_siblings_only_when_burying_reviews() {
    let d = ctx(T0);
    let start = review(d.today, 5, 30.0, 30);
    let states = fsrs(&start, d.today, &DeckPreset::default());
    let (lo, hi) = anki_fuzz_range(states.good.interval_days, 1, 36_500);
    let sibling_day = lo + 1;
    assert!(sibling_day < hi);
    let load = LoadBalanceInfo {
        due_per_day: vec![10; 100],
        sibling_due_days: vec![sibling_day],
    };
    let count = |bury: bool| {
        let p = DeckPreset {
            bury_reviews: bury,
            ..DeckPreset::default()
        };
        (0..200)
            .filter(|i| balanced(&format!("c{i}"), &start, d, &p, &load) == sibling_day)
            .count()
    };
    assert_eq!(count(true), 0);
    assert!(count(false) > 5);
}

#[test]
fn load_balancing_prefers_less_busy_days_and_stays_in_range() {
    let d = ctx(T0);
    let p = DeckPreset::default();
    let start = review(d.today, 5, 30.0, 30);
    let states = fsrs(&start, d.today, &p);
    let (lo, hi) = anki_fuzz_range(states.good.interval_days, 1, 36_500);
    // The two ends of the range are quiet, the rest busy.
    let mut due = vec![50u32; 100];
    due[lo as usize] = 1;
    due[hi as usize] = 1;
    let load = LoadBalanceInfo {
        due_per_day: due,
        sibling_due_days: vec![],
    };
    let mut quiet = 0;
    for i in 0..200 {
        let g = balanced(&format!("c{i}"), &start, d, &p, &load);
        assert!((lo..=hi).contains(&g));
        if g == lo || g == hi {
            quiet += 1;
        }
    }
    // Weight (1/count)^2.15: a day with 1 card outweighs one with 50 by
    // about 4500 times.
    assert!(quiet >= 198, "{quiet}");
}

#[test]
fn load_balancing_is_off_above_90_days() {
    let d = ctx(T0);
    let p = DeckPreset::default();
    // Hard: its minimum is the previous interval + 1 (6 days), so only the
    // new interval (above 90) turns load balancing off. Good's minimum is
    // Hard + 1, which is above 90 by itself.
    let start = review(d.today, 5, 150.0, 150);
    let states = fsrs(&start, d.today, &p);
    assert!(states.hard.interval_days > 91.0);
    // One empty day at the low end of the fuzz range, all others busy: a
    // balancer would pick it almost always.
    let (lo, hi) = anki_fuzz_range(states.hard.interval_days, 6, 36_500);
    let mut due = vec![1000u32; 5000];
    due[lo as usize] = 0;
    let load = LoadBalanceInfo {
        due_per_day: due,
        sibling_due_days: vec![],
    };
    let mut plain_lo = 0;
    for i in 0..50 {
        let card = format!("c{i}");
        let mut inp = input(&card, &start, Grade::Hard, d, &p);
        let plain = answer_card(&inp).unwrap().schedule.interval_days;
        assert!((lo..=hi).contains(&plain));
        inp.load_balance = Some(load.clone());
        assert_eq!(answer_card(&inp).unwrap().schedule.interval_days, plain);
        plain_lo += u32::from(plain == lo);
    }
    assert!(plain_lo < 15, "fuzz spreads over {lo}..={hi}");
}

// ---------- leeches ----------

#[test]
fn leech_threshold_every_half_threshold() {
    // Threshold 5: leech at 5, then every ceil(5/2) = 3 lapses.
    let met: Vec<u32> = (0..15).filter(|l| leech_threshold_met(*l, 5)).collect();
    assert_eq!(met, vec![5, 8, 11, 14]);
    // Threshold 1: every lapse.
    let met: Vec<u32> = (0..4).filter(|l| leech_threshold_met(*l, 1)).collect();
    assert_eq!(met, vec![1, 2, 3]);
    // Threshold 2: every lapse from 2.
    let met: Vec<u32> = (0..5).filter(|l| leech_threshold_met(*l, 2)).collect();
    assert_eq!(met, vec![2, 3, 4]);
}

#[test]
fn only_review_lapses_count_toward_leeches() {
    let d = ctx(T0);
    let p = DeckPreset {
        leech_threshold: 3,
        leech_action: LeechAction::Suspend,
        ..DeckPreset::default()
    };
    // A relearning card with 2 lapses answered Again: not a new lapse.
    let rev = Schedule {
        lapses: 1,
        ..review(d.today, 10, 10.0, 10)
    };
    let relearning = answer("c", &rev, Grade::Again, T0 - HOUR, &p);
    assert_eq!(relearning.lapses, 2);
    let o = answer_card(&input("c", &relearning, Grade::Again, d, &p)).unwrap();
    assert_eq!(o.schedule.lapses, 2);
    assert!(!o.leeched && !o.suspend);
    // A learning card answered Again: no lapse.
    let learning = answer("c", &Schedule::new(0), Grade::Again, T0 - HOUR, &p);
    let o = answer_card(&input("c", &learning, Grade::Again, d, &p)).unwrap();
    assert_eq!(o.schedule.lapses, 0);
    // The third review lapse makes it a leech and suspends it; passing does
    // not.
    let rev = Schedule {
        lapses: 2,
        ..review(d.today, 10, 10.0, 10)
    };
    let o = answer_card(&input("c", &rev, Grade::Again, d, &p)).unwrap();
    assert!(o.leeched && o.suspend);
    // With the Tag action, the card is a leech but is not suspended.
    let tag = DeckPreset {
        leech_action: LeechAction::Tag,
        ..p.clone()
    };
    let o = answer_card(&input("c", &rev, Grade::Again, d, &tag)).unwrap();
    assert!(o.leeched && !o.suspend);
    let o = answer_card(&input("c", &rev, Grade::Good, d, &p)).unwrap();
    assert!(!o.leeched && !o.suspend);
    // Threshold 0: never.
    let off = DeckPreset {
        leech_threshold: 0,
        ..p
    };
    let o = answer_card(&input("c", &rev, Grade::Again, d, &off)).unwrap();
    assert!(!o.leeched && !o.suspend);
}
