//! `Schedule::validate`: the valid combinations, that every function that
//! returns a schedule returns a valid one, and how invalid schedules from
//! storage or sync are treated.

mod common;

use common::*;
use inza_sched::*;

fn learning(today: i32) -> Schedule {
    Schedule {
        phase: Phase::Learning,
        due: Due::At { ms: T0 },
        step_secs: 600,
        remaining_steps: 1,
        reps: 1,
        memory: memory(2.3, 5.0),
        last_review_day: Some(today),
        ..Schedule::new(0)
    }
}

fn relearning(today: i32) -> Schedule {
    Schedule {
        phase: Phase::Relearning,
        interval_days: 3,
        lapses: 1,
        ..learning(today)
    }
}

fn invalid(s: &Schedule) -> bool {
    matches!(s.validate(), Err(SchedError::InvalidSchedule { .. }))
}

#[test]
fn valid_combinations() {
    let today = DAY0;
    let valid = [
        Schedule::new(0),
        Schedule::new(7),
        learning(today),
        Schedule {
            due: Due::Day { day: today + 2 },
            remaining_steps: 0,
            ..learning(today)
        },
        relearning(today),
        Schedule {
            due: Due::Day { day: today + 1 },
            ..relearning(today)
        },
        review(today, 1, 1.0, 1),
        // Set due date on a new card: a review card without memory.
        Schedule {
            memory: None,
            last_review_day: None,
            ..review(today, 3, 3.0, 0)
        },
        // Forget without resetting counts keeps reps and lapses.
        Schedule {
            reps: 9,
            lapses: 2,
            ..Schedule::new(0)
        },
    ];
    for s in &valid {
        assert_eq!(s.validate(), Ok(()), "{s:?}");
    }
}

#[test]
fn each_rule_rejects_its_invalid_combination() {
    let today = DAY0;
    let new = Schedule::new(4);
    let rev = review(today, 5, 5.0, 5);
    let cases: Vec<(&str, Schedule)> = vec![
        (
            "new due at",
            Schedule {
                due: Due::At { ms: T0 },
                ..new.clone()
            },
        ),
        (
            "new due on day",
            Schedule {
                due: Due::Day { day: today },
                ..new.clone()
            },
        ),
        (
            "new position mismatch",
            Schedule {
                new_position: 5,
                ..new.clone()
            },
        ),
        (
            "new with interval",
            Schedule {
                interval_days: 1,
                ..new.clone()
            },
        ),
        (
            "new with step",
            Schedule {
                step_secs: 60,
                ..new.clone()
            },
        ),
        (
            "new with remaining",
            Schedule {
                remaining_steps: 1,
                ..new.clone()
            },
        ),
        (
            "new with memory",
            Schedule {
                memory: memory(1.0, 5.0),
                ..new.clone()
            },
        ),
        (
            "new with last review",
            Schedule {
                last_review_day: Some(today),
                ..new.clone()
            },
        ),
        (
            "review due as new",
            Schedule {
                due: Due::New { position: 0 },
                ..rev.clone()
            },
        ),
        (
            "review due at",
            Schedule {
                due: Due::At { ms: T0 },
                ..rev.clone()
            },
        ),
        (
            "review without interval",
            Schedule {
                interval_days: 0,
                ..rev.clone()
            },
        ),
        (
            "review with step",
            Schedule {
                step_secs: 600,
                ..rev.clone()
            },
        ),
        (
            "review with remaining",
            Schedule {
                remaining_steps: 1,
                ..rev.clone()
            },
        ),
        (
            "learning due as new",
            Schedule {
                due: Due::New { position: 0 },
                ..learning(today)
            },
        ),
        (
            "learning with interval",
            Schedule {
                interval_days: 1,
                ..learning(today)
            },
        ),
        (
            "learning without step",
            Schedule {
                step_secs: 0,
                ..learning(today)
            },
        ),
        (
            "learning without memory",
            Schedule {
                memory: None,
                ..learning(today)
            },
        ),
        (
            "learning without last review",
            Schedule {
                last_review_day: None,
                ..learning(today)
            },
        ),
        (
            "relearning due as new",
            Schedule {
                due: Due::New { position: 0 },
                ..relearning(today)
            },
        ),
        (
            "relearning without interval",
            Schedule {
                interval_days: 0,
                ..relearning(today)
            },
        ),
        (
            "relearning without step",
            Schedule {
                step_secs: 0,
                ..relearning(today)
            },
        ),
        (
            "relearning without memory",
            Schedule {
                memory: None,
                ..relearning(today)
            },
        ),
        (
            "stability 0",
            Schedule {
                memory: memory(0.0, 5.0),
                ..rev.clone()
            },
        ),
        (
            "stability NaN",
            Schedule {
                memory: memory(f32::NAN, 5.0),
                ..rev.clone()
            },
        ),
        (
            "stability inf",
            Schedule {
                memory: memory(f32::INFINITY, 5.0),
                ..rev.clone()
            },
        ),
        (
            "difficulty below 1",
            Schedule {
                memory: memory(5.0, 0.99),
                ..rev.clone()
            },
        ),
        (
            "difficulty above 10",
            Schedule {
                memory: memory(5.0, 10.01),
                ..rev.clone()
            },
        ),
        (
            "difficulty NaN",
            Schedule {
                memory: memory(5.0, f32::NAN),
                ..rev.clone()
            },
        ),
    ];
    for (label, s) in &cases {
        assert!(invalid(s), "{label} should be invalid: {s:?}");
    }
    // The edges of the memory ranges are valid.
    for m in [memory(0.001, 1.0), memory(36_500.0, 10.0)] {
        assert_eq!(
            Schedule {
                memory: m,
                ..rev.clone()
            }
            .validate(),
            Ok(())
        );
    }
}

fn presets() -> Vec<(&'static str, DeckPreset)> {
    let mut short_term_off = default_parameters();
    short_term_off[17] = 0.0;
    short_term_off[18] = 0.0;
    vec![
        ("default", DeckPreset::default()),
        (
            "many steps",
            DeckPreset {
                learning_steps_mins: vec![1.0, 10.0, 60.0, 1440.0],
                relearning_steps_mins: vec![5.0, 1440.0],
                ..DeckPreset::default()
            },
        ),
        (
            "day steps",
            DeckPreset {
                learning_steps_mins: vec![1440.0, 4320.0],
                relearning_steps_mins: vec![2880.0],
                ..DeckPreset::default()
            },
        ),
        (
            "no steps",
            DeckPreset {
                learning_steps_mins: vec![],
                relearning_steps_mins: vec![],
                ..DeckPreset::default()
            },
        ),
        (
            "no steps, no short-term",
            DeckPreset {
                learning_steps_mins: vec![],
                relearning_steps_mins: vec![],
                fsrs_parameters: short_term_off,
                ..DeckPreset::default()
            },
        ),
        (
            "max interval 1",
            DeckPreset {
                maximum_interval_days: 1,
                ..DeckPreset::default()
            },
        ),
    ]
}

/// Grades from a seed, mostly Good.
fn grade_for(card: usize, step: usize) -> Grade {
    let f = fuzz_factor(fuzz_seed(&format!("g{card}"), step as u32));
    match (f * 10.0) as u32 {
        0 | 1 => Grade::Again,
        2 => Grade::Hard,
        9 => Grade::Easy,
        _ => Grade::Good,
    }
}

#[test]
fn answers_and_actions_only_produce_valid_schedules() {
    let specs = [
        DueDateSpec {
            min_days: 0,
            max_days: 0,
            reset_interval: false,
        },
        DueDateSpec {
            min_days: 1,
            max_days: 7,
            reset_interval: false,
        },
        DueDateSpec {
            min_days: 5,
            max_days: 5,
            reset_interval: true,
        },
        DueDateSpec {
            min_days: MAX_INTERVAL_DAYS,
            max_days: MAX_INTERVAL_DAYS,
            reset_interval: false,
        },
    ];
    let mut checked = 0;
    for (name, p) in presets() {
        for card in 0..40 {
            let id = format!("{name}-{card}");
            let mut s = Schedule::new(card as u32);
            let mut now = T0 + card as i64 * 17 * MIN;
            for step in 0..25 {
                let d = ctx(now);
                let inp = input(&id, &s, Grade::Good, d, &p);
                // Every grade from every state reached.
                let all = preview_answers(&inp).unwrap();
                for (g, o) in [
                    (Grade::Again, &all.again),
                    (Grade::Hard, &all.hard),
                    (Grade::Good, &all.good),
                    (Grade::Easy, &all.easy),
                ] {
                    assert_eq!(
                        o.schedule.validate(),
                        Ok(()),
                        "{id} step {step} {:?} {g:?}: {:?}",
                        s.phase,
                        o.schedule
                    );
                    checked += 1;
                }
                // Every action from every state reached.
                for spec in specs {
                    let r = set_due_date(&id, &s, spec, &d);
                    assert_eq!(r.validate(), Ok(()), "set due {spec:?} on {s:?}");
                }
                for reset in [false, true] {
                    assert_eq!(forget(&s, 3, reset).validate(), Ok(()));
                }
                assert_eq!(with_position(&s, 11).validate(), Ok(()));

                let grade = grade_for(card, step);
                s = answer_card(&AnswerInput { grade, ..inp }).unwrap().schedule;
                // The next answer when the card is due (or a little later).
                now = match s.due {
                    Due::At { ms } => ms + 30_000,
                    Due::Day { day } => {
                        day_start_ms(&boundary("UTC", 4), day).unwrap() + (card as i64 % 20) * HOUR
                    }
                    Due::New { .. } => now,
                };
            }
        }
    }
    assert!(checked > 20_000);
}

#[test]
fn answers_repair_invalid_schedules_from_sync() {
    // Schedules that sync may hold before it validates them. Answering one
    // must still give a valid schedule.
    let today = DAY0;
    let starts = [
        Schedule {
            interval_days: 0,
            ..relearning(today)
        },
        Schedule {
            interval_days: 0,
            ..review(today, 5, 5.0, 5)
        },
        Schedule {
            step_secs: 0,
            memory: None,
            ..learning(today)
        },
        Schedule {
            remaining_steps: 99,
            ..learning(today)
        },
        Schedule {
            remaining_steps: 99,
            ..relearning(today)
        },
        Schedule {
            due: Due::New { position: 0 },
            ..review(today, 5, 5.0, 5)
        },
        Schedule {
            due: Due::Day { day: today },
            ..Schedule::new(0)
        },
        Schedule {
            memory: memory(5.0, 5.0),
            ..Schedule::new(0)
        },
    ];
    for (name, p) in presets() {
        for s in &starts {
            for grade in Grade::ALL {
                let o = answer_card(&input("c", s, grade, ctx(T0), &p)).unwrap();
                assert_eq!(
                    o.schedule.validate(),
                    Ok(()),
                    "{name} {grade:?} from {s:?}: {:?}",
                    o.schedule
                );
            }
            let r = set_due_date(
                "c",
                s,
                DueDateSpec {
                    min_days: 2,
                    max_days: 2,
                    reset_interval: false,
                },
                &ctx(T0),
            );
            assert_eq!(r.validate(), Ok(()), "set due from {s:?}");
        }
    }
    // A memory state that is not finite is an error, never a stored
    // schedule with NaN.
    let nan = Schedule {
        memory: memory(f32::NAN, 5.0),
        ..review(today, 5, 5.0, 5)
    };
    for grade in Grade::ALL {
        assert!(matches!(
            answer_card(&input("c", &nan, grade, ctx(T0), &DeckPreset::default())),
            Err(SchedError::Fsrs { .. })
        ));
    }
}

#[test]
fn queue_and_forecast_keep_invalid_schedules() {
    let d = ctx(T0);
    let today = d.today;
    let cards = vec![
        // A new card due on a day: a new card at its new position.
        qcard(
            "new-day",
            "a",
            "d",
            Schedule {
                due: Due::Day { day: today + 5 },
                new_position: 2,
                ..Schedule::new(2)
            },
        ),
        // A review card due as new: due today.
        qcard(
            "rev-new",
            "b",
            "d",
            Schedule {
                due: Due::New { position: 0 },
                ..review(today, 5, 5.0, 5)
            },
        ),
        // A relearning card due as new: interday learning due today.
        qcard(
            "relearn-new",
            "c",
            "d",
            Schedule {
                due: Due::New { position: 0 },
                ..relearning(today - 1)
            },
        ),
        // A review card due at a time today, and one at a time in two days.
        qcard(
            "rev-at",
            "e",
            "d",
            Schedule {
                due: Due::At { ms: T0 - HOUR },
                ..review(today, 5, 5.0, 5)
            },
        ),
        qcard(
            "rev-at-later",
            "f",
            "d",
            Schedule {
                due: Due::At {
                    ms: d.next_day_start_ms + DAY + HOUR,
                },
                ..review(today, 5, 5.0, 5)
            },
        ),
    ];
    for c in &cards {
        assert!(invalid(&c.schedule), "{}", c.card_id);
    }
    let q = build_queue(&request(
        cards.clone(),
        vec![deck("d", DeckPreset::default())],
        d,
    ));
    let kind = |id: &str| q.main.iter().find(|e| e.card_id == id).map(|e| e.kind);
    assert_eq!(kind("new-day"), Some(QueueEntryKind::New));
    assert_eq!(kind("rev-new"), Some(QueueEntryKind::Review));
    assert_eq!(kind("relearn-new"), Some(QueueEntryKind::InterdayLearning));
    assert_eq!(kind("rev-at"), Some(QueueEntryKind::Review));
    assert_eq!(kind("rev-at-later"), None);
    assert!(q.learning.is_empty());
    assert_eq!(
        q.counts,
        DueCounts {
            new: 1,
            learning: 1,
            review: 2
        }
    );

    let f = forecast(&cards, &d, 4);
    assert_eq!((f[0].review, f[0].learning), (2, 1));
    assert_eq!((f[1].review, f[2].review, f[3].review), (0, 1, 0));
}
