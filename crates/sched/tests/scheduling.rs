use inza_sched::*;

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

fn boundary() -> DayBoundary {
    DayBoundary {
        timezone: "UTC".into(),
        day_start_hour: 4,
    }
}

/// 2026-01-01 12:00 UTC.
const T0: i64 = 1_767_268_800_000;

fn ctx(now_ms: i64) -> DayContext {
    day_context(&boundary(), now_ms).unwrap()
}

fn input(card: &str, s: &Schedule, grade: Grade, now_ms: i64, preset: &DeckPreset) -> AnswerInput {
    AnswerInput {
        card_id: card.into(),
        schedule: s.clone(),
        grade,
        day: ctx(now_ms),
        preset: preset.clone(),
        duration_ms: 4_000,
        load_balance: None,
    }
}

fn answer(
    card: &str,
    s: &Schedule,
    grade: Grade,
    now_ms: i64,
    preset: &DeckPreset,
) -> AnswerOutcome {
    answer_card(&input(card, s, grade, now_ms, preset)).unwrap()
}

fn due_ms(s: &Schedule) -> i64 {
    match s.due {
        Due::At { ms } => ms,
        other => panic!("not intraday: {other:?}"),
    }
}

fn due_day(s: &Schedule) -> i32 {
    match s.due {
        Due::Day { day } => day,
        other => panic!("not a day: {other:?}"),
    }
}

#[test]
fn learning_step_progression_and_graduation() {
    let p = DeckPreset::default();
    let new = Schedule::new(7);
    let today = ctx(T0).today;

    // Again on a new card: first step (1 min, fuzzed up to +15 s).
    let a = answer("c", &new, Grade::Again, T0, &p).schedule;
    assert_eq!(a.phase, Phase::Learning);
    assert_eq!(a.step_secs, 60);
    assert_eq!(a.remaining_steps, 2);
    assert!((T0 + MIN..T0 + MIN + 15_000).contains(&due_ms(&a)));

    // Hard on the first step: between 1 and 10 minutes.
    let h = answer("c", &new, Grade::Hard, T0, &p).schedule;
    assert_eq!((h.step_secs, h.remaining_steps), (330, 2));

    // Good: the second step.
    let g = answer("c", &new, Grade::Good, T0, &p).schedule;
    assert_eq!(
        (g.phase, g.step_secs, g.remaining_steps),
        (Phase::Learning, 600, 1)
    );
    assert_eq!(g.reps, 1);
    assert_eq!(g.last_review_day, Some(today));
    assert!(g.memory.is_some());

    // Good again: graduates to review with the FSRS interval.
    let t1 = T0 + 10 * MIN;
    let r = answer("c", &g, Grade::Good, t1, &p).schedule;
    assert_eq!(r.phase, Phase::Review);
    assert!(r.interval_days >= 1);
    assert_eq!(due_day(&r), today + r.interval_days as i32);
    assert_eq!(r.reps, 2);

    // Hard on the last step repeats it.
    let h2 = answer("c", &g, Grade::Hard, t1, &p).schedule;
    assert_eq!(
        (h2.phase, h2.step_secs, h2.remaining_steps),
        (Phase::Learning, 600, 1)
    );

    // Again on the last step goes back to the first step.
    let a2 = answer("c", &g, Grade::Again, t1, &p).schedule;
    assert_eq!((a2.step_secs, a2.remaining_steps), (60, 2));

    // Easy on a new card graduates at once, later than Good would.
    let e = answer("c", &new, Grade::Easy, T0, &p).schedule;
    assert_eq!(e.phase, Phase::Review);
    assert!(
        e.interval_days > r.interval_days.min(2),
        "{} {}",
        e.interval_days,
        r.interval_days
    );
    let all = preview_answers(&input("c", &g, Grade::Good, t1, &p)).unwrap();
    assert!(all.easy.schedule.interval_days > all.good.schedule.interval_days);
}

#[test]
fn no_learning_steps_graduate_or_stay_short_term() {
    let p = DeckPreset {
        learning_steps_mins: vec![],
        ..DeckPreset::default()
    };
    let new = Schedule::new(0);
    let good = answer("c", &new, Grade::Good, T0, &p).schedule;
    assert_eq!(good.phase, Phase::Review);
    // Default FSRS parameters: Again stability 0.212 days (< 0.5), so the
    // card stays in same-day FSRS learning.
    let again = answer("c", &new, Grade::Again, T0, &p).schedule;
    assert_eq!(again.phase, Phase::Learning);
    assert!(matches!(again.due, Due::At { .. }));
}

#[test]
fn lapse_goes_to_relearning_then_back_to_review() {
    let p = DeckPreset::default();
    let mut s = answer("c", &Schedule::new(0), Grade::Easy, T0, &p).schedule;
    let today = ctx(T0).today;
    let t = day_start_ms(&boundary(), due_day(&s)).unwrap() + 6 * HOUR;

    let lapse = answer("c", &s, Grade::Again, t, &p);
    assert_eq!(lapse.event.kind, ReviewKind::Review);
    s = lapse.schedule;
    assert_eq!(s.phase, Phase::Relearning);
    assert_eq!(s.lapses, 1);
    assert_eq!((s.step_secs, s.remaining_steps), (600, 1));
    assert!(s.interval_days >= 1);
    assert!(!lapse.leeched);

    // Good on the only relearning step: back to review.
    let back = answer("c", &s, Grade::Good, t + 10 * MIN, &p);
    assert_eq!(back.event.kind, ReviewKind::Relearning);
    assert_eq!(back.schedule.phase, Phase::Review);
    assert_eq!(back.schedule.lapses, 1);
    assert!(due_day(&back.schedule) > today);

    // Without relearning steps, Again on a review stays a review card when
    // the FSRS interval is a day or more.
    let p2 = DeckPreset {
        relearning_steps_mins: vec![],
        ..DeckPreset::default()
    };
    let r = answer(
        "c",
        &answer("c", &Schedule::new(0), Grade::Easy, T0, &p2).schedule,
        Grade::Again,
        t,
        &p2,
    );
    assert_eq!(r.schedule.lapses, 1);
    assert!(matches!(
        r.schedule.phase,
        Phase::Review | Phase::Relearning
    ));
}

#[test]
fn passing_reviews_are_ordered_and_capped() {
    let p = DeckPreset {
        maximum_interval_days: 30,
        ..DeckPreset::default()
    };
    let mut s = answer("c", &Schedule::new(0), Grade::Easy, T0, &p).schedule;
    for _ in 0..8 {
        let t = day_start_ms(&boundary(), due_day(&s)).unwrap() + 6 * HOUR;
        let all = preview_answers(&input("c", &s, Grade::Good, t, &p)).unwrap();
        let (h, g, e) = (
            all.hard.schedule.interval_days,
            all.good.schedule.interval_days,
            all.easy.schedule.interval_days,
        );
        assert!(h <= 30 && g <= 30 && e <= 30);
        assert!(h < g || g == 30, "{h} {g} {e}");
        assert!(g < e || e == 30, "{h} {g} {e}");
        s = all.good.schedule;
    }
    assert_eq!(s.interval_days, 30);
}

#[test]
fn leech_tag_and_suspend() {
    assert!(!leech_threshold_met(7, 8));
    assert!(leech_threshold_met(8, 8));
    assert!(!leech_threshold_met(11, 8));
    assert!(leech_threshold_met(12, 8));
    assert!(leech_threshold_met(5, 3));
    assert!(!leech_threshold_met(5, 0));

    let mut p = DeckPreset {
        leech_threshold: 2,
        ..DeckPreset::default()
    };
    let mut s = Schedule {
        phase: Phase::Review,
        interval_days: 10,
        lapses: 1,
        ..Schedule::new(0)
    };
    s.due = Due::Day { day: ctx(T0).today };
    let o = answer("c", &s, Grade::Again, T0, &p);
    assert!(o.leeched && o.event.leeched && !o.suspend);
    p.leech_action = LeechAction::Suspend;
    let o = answer("c", &s, Grade::Again, T0, &p);
    assert!(o.leeched && o.suspend);
}

#[test]
fn fuzz_is_deterministic_and_seeded_by_card_and_reps() {
    let p = DeckPreset::default();
    let mut s = Schedule {
        phase: Phase::Review,
        interval_days: 40,
        reps: 5,
        ..Schedule::new(0)
    };
    s.memory = Some(MemoryState {
        stability: 40.0,
        difficulty: 5.0,
    });
    s.last_review_day = Some(ctx(T0).today - 40);
    s.due = Due::Day { day: ctx(T0).today };
    let a = answer("card-a", &s, Grade::Good, T0, &p);
    let b = answer("card-a", &s, Grade::Good, T0, &p);
    assert_eq!(a, b);
    // Different cards spread over the fuzz range.
    let days: std::collections::HashSet<u32> = (0..50)
        .map(|i| {
            answer(&format!("card-{i}"), &s, Grade::Good, T0, &p)
                .schedule
                .interval_days
        })
        .collect();
    assert!(days.len() > 3, "{days:?}");
    // The review count changes the seed.
    let other: std::collections::HashSet<u32> = (0..50)
        .map(|r| {
            answer(
                "card-a",
                &Schedule {
                    reps: r,
                    ..s.clone()
                },
                Grade::Good,
                T0,
                &p,
            )
            .schedule
            .interval_days
        })
        .collect();
    assert!(other.len() > 3);
}

#[test]
fn load_balancing_prefers_empty_days() {
    let p = DeckPreset::default();
    let mut s = Schedule {
        phase: Phase::Review,
        interval_days: 20,
        reps: 3,
        ..Schedule::new(0)
    };
    s.memory = Some(MemoryState {
        stability: 20.0,
        difficulty: 5.0,
    });
    s.last_review_day = Some(ctx(T0).today - 20);
    s.due = Due::Day { day: ctx(T0).today };
    let fuzzed = answer("x", &s, Grade::Good, T0, &p).schedule.interval_days;
    // Every day busy except one inside the fuzz range.
    let mut load = vec![200u32; 120];
    load[fuzzed as usize] = 200;
    let empty = fuzzed + 1;
    load[empty as usize] = 0;
    let mut hits = 0;
    for i in 0..40 {
        let mut inp = input(&format!("x{i}"), &s, Grade::Good, T0, &p);
        inp.load_balance = Some(LoadBalanceInfo {
            due_per_day: load.clone(),
            sibling_due_days: vec![],
        });
        if answer_card(&inp).unwrap().schedule.interval_days == empty {
            hits += 1;
        }
    }
    assert!(hits >= 38, "{hits}");
}

#[test]
fn replay_equals_incremental() {
    let p = DeckPreset::default();
    let grades = [
        (0, Grade::Good),
        (10 * MIN, Grade::Good),
        (3 * DAY, Grade::Good),
        (10 * DAY, Grade::Again),
        (10 * DAY + 10 * MIN, Grade::Good),
        (13 * DAY, Grade::Hard),
        (30 * DAY, Grade::Easy),
        (30 * DAY + HOUR, Grade::Again),
    ];
    let mut s = Schedule::new(0);
    let mut reviews = Vec::new();
    for (offset, g) in grades {
        let t = T0 + offset;
        s = answer("c", &s, g, t, &p).schedule;
        reviews.push(ReplayReview {
            time_ms: t,
            grade: g,
        });
        let replayed = replay_memory(&reviews, &boundary(), &[]).unwrap();
        assert_eq!(replayed, s.memory, "after {} reviews", reviews.len());
    }
    // Order of the input does not matter.
    reviews.reverse();
    assert_eq!(replay_memory(&reviews, &boundary(), &[]).unwrap(), s.memory);
}

fn ev(time: i64, dev: &str, seq: u64, kind: ScheduleEventKind) -> ScheduleEvent {
    ScheduleEvent {
        id: EventId {
            device_time_ms: time,
            device_id: dev.into(),
            device_seq: seq,
        },
        kind,
        undone: false,
    }
}

#[test]
fn derive_state_from_events_and_undo() {
    let p = DeckPreset::default();
    let b = boundary();
    let o1 = answer("c", &Schedule::new(3), Grade::Good, T0, &p);
    let o2 = answer("c", &o1.schedule, Grade::Good, T0 + 10 * MIN, &p);
    let mut events = vec![
        ev(
            T0,
            "a",
            1,
            ScheduleEventKind::Review {
                grade: Grade::Good,
                after: o1.schedule.clone(),
            },
        ),
        ev(
            T0 + 10 * MIN,
            "a",
            2,
            ScheduleEventKind::Review {
                grade: Grade::Good,
                after: o2.schedule.clone(),
            },
        ),
    ];
    let d = derive_card_state(&events, 3, &b, &[]).unwrap();
    assert_eq!(d.schedule, o2.schedule);

    // Undo the last review: back to the first state.
    events[1].undone = true;
    let d = derive_card_state(&events, 3, &b, &[]).unwrap();
    assert_eq!(d.schedule, o1.schedule);

    // Undo all: new again at its position.
    events[0].undone = true;
    let d = derive_card_state(&events, 3, &b, &[]).unwrap();
    assert_eq!(d.schedule, Schedule::new(3));
    assert_eq!(d.memory, None);
}

#[test]
fn concurrent_reviews_tiebreak_and_replay_all() {
    let p = DeckPreset::default();
    let b = boundary();
    let base = answer("c", &Schedule::new(0), Grade::Easy, T0, &p).schedule;
    let t = T0 + 5 * DAY;
    let on_a = answer("c", &base, Grade::Good, t, &p).schedule;
    let on_b = answer("c", &base, Grade::Hard, t, &p).schedule;
    let events = vec![
        ev(
            T0,
            "a",
            1,
            ScheduleEventKind::Review {
                grade: Grade::Easy,
                after: base.clone(),
            },
        ),
        // Same device_time: device_id breaks the tie ("b" > "a").
        ev(
            t,
            "b",
            1,
            ScheduleEventKind::Review {
                grade: Grade::Hard,
                after: on_b.clone(),
            },
        ),
        ev(
            t,
            "a",
            2,
            ScheduleEventKind::Review {
                grade: Grade::Good,
                after: on_a.clone(),
            },
        ),
    ];
    let d = derive_card_state(&events, 0, &b, &[]).unwrap();
    assert_eq!(d.schedule.due, on_b.due);
    // Memory replays all three reviews.
    let expected = replay_memory(
        &[
            ReplayReview {
                time_ms: T0,
                grade: Grade::Easy,
            },
            ReplayReview {
                time_ms: t,
                grade: Grade::Good,
            },
            ReplayReview {
                time_ms: t,
                grade: Grade::Hard,
            },
        ],
        &b,
        &[],
    )
    .unwrap();
    assert_eq!(d.memory, expected);
    assert_eq!(d.schedule.memory, expected);
}

#[test]
fn reset_restarts_memory_replay() {
    let p = DeckPreset::default();
    let b = boundary();
    let first = answer("c", &Schedule::new(0), Grade::Again, T0, &p).schedule;
    let reset = forget(&first, 0, false);
    let after = answer("c", &reset, Grade::Easy, T0 + DAY, &p).schedule;
    let events = vec![
        ev(
            T0,
            "a",
            1,
            ScheduleEventKind::Review {
                grade: Grade::Again,
                after: first.clone(),
            },
        ),
        ev(
            T0 + HOUR,
            "a",
            2,
            ScheduleEventKind::Set {
                after: reset.clone(),
                resets_memory: true,
            },
        ),
        ev(
            T0 + DAY,
            "a",
            3,
            ScheduleEventKind::Review {
                grade: Grade::Easy,
                after: after.clone(),
            },
        ),
    ];
    let reviews = replay_reviews_from_events(&events);
    assert_eq!(
        reviews,
        vec![ReplayReview {
            time_ms: T0 + DAY,
            grade: Grade::Easy
        }]
    );
    let d = derive_card_state(&events, 0, &b, &[]).unwrap();
    assert_eq!(d.memory, after.memory);
    assert_eq!(reset.phase, Phase::New);
    assert_eq!(reset.reps, 1);
    assert_eq!(forget(&first, 9, true), Schedule::new(9));
}

#[test]
fn set_due_date_and_reposition() {
    let d = ctx(T0);
    let mut s = Schedule {
        phase: Phase::Review,
        interval_days: 10,
        ..Schedule::new(0)
    };
    s.last_review_day = Some(d.today - 4);
    let spec = DueDateSpec {
        min_days: 3,
        max_days: 3,
        reset_interval: false,
    };
    let r = set_due_date("c", &s, spec, &d);
    assert_eq!(r.due, Due::Day { day: d.today + 3 });
    assert_eq!(r.interval_days, 7);
    let r = set_due_date(
        "c",
        &s,
        DueDateSpec {
            reset_interval: true,
            ..spec
        },
        &d,
    );
    assert_eq!(r.interval_days, 3);
    let r = set_due_date(
        "c",
        &Schedule::new(5),
        DueDateSpec {
            min_days: 0,
            max_days: 0,
            reset_interval: false,
        },
        &d,
    );
    assert_eq!(
        (r.phase, r.due, r.interval_days),
        (Phase::Review, Due::Day { day: d.today }, 1)
    );
    for _ in 0..3 {
        let r = set_due_date(
            "c",
            &s,
            DueDateSpec {
                min_days: 1,
                max_days: 5,
                reset_interval: false,
            },
            &d,
        );
        assert_eq!(
            r,
            set_due_date(
                "c",
                &s,
                DueDateSpec {
                    min_days: 1,
                    max_days: 5,
                    reset_interval: false
                },
                &d
            )
        );
    }

    let np = |id: &str, position| NewPosition {
        card_id: id.into(),
        position,
    };
    let changes = reposition(
        &[np("x", 9), np("y", 8)],
        &[np("a", 0), np("b", 1), np("c", 2)],
        RepositionSpec {
            start: 1,
            step: 1,
            randomize: false,
            seed: 0,
            shift_existing: true,
        },
    );
    assert_eq!(
        changes,
        vec![np("y", 1), np("x", 2), np("b", 3), np("c", 4)]
    );
    assert_eq!(
        with_position(&Schedule::new(0), 4).due,
        Due::New { position: 4 }
    );
}

#[test]
fn manual_bury_and_suspend_flags() {
    let d = ctx(T0);
    let f = bury_manually(CardFlags::default(), &d);
    assert!(is_buried(f, d.today));
    assert!(!is_buried(f, d.today + 1));
    assert!(!is_buried(unbury(f), d.today));
}

// ---------- queue ----------

fn qcard(id: &str, note: &str, s: Schedule) -> QueueCard {
    QueueCard {
        card_id: id.into(),
        note_id: note.into(),
        deck_id: "d".into(),
        tags: vec![],
        schedule: s,
        flags: CardFlags::default(),
    }
}

fn review_due(today: i32, interval: u32) -> Schedule {
    Schedule {
        phase: Phase::Review,
        due: Due::Day { day: today },
        interval_days: interval,
        reps: 3,
        last_review_day: Some(today - interval as i32),
        memory: Some(MemoryState {
            stability: interval as f32,
            difficulty: 5.0,
        }),
        ..Schedule::new(0)
    }
}

fn request(cards: Vec<QueueCard>, preset: DeckPreset) -> QueueRequest {
    QueueRequest {
        cards,
        decks: vec![DeckToday {
            deck_id: "d".into(),
            preset,
            new_done_today: 0,
            reviews_done_today: 0,
        }],
        tag_filter: vec![],
        user: UserSettings::default(),
        user_new_done_today: 0,
        user_reviews_done_today: 0,
        day: ctx(T0),
    }
}

fn ids(q: &StudyQueue) -> Vec<String> {
    q.main.iter().map(|e| e.card_id.clone()).collect()
}

#[test]
fn queue_limits_and_counts() {
    let today = ctx(T0).today;
    let mut cards = vec![];
    for i in 0..30 {
        cards.push(qcard(
            &format!("n{i:02}"),
            &format!("note-n{i}"),
            Schedule::new(i),
        ));
    }
    for i in 0..5 {
        cards.push(qcard(
            &format!("r{i}"),
            &format!("note-r{i}"),
            review_due(today, 10),
        ));
    }
    let q = build_queue(&request(cards.clone(), DeckPreset::default()));
    assert_eq!(
        q.counts,
        DueCounts {
            new: 20,
            learning: 0,
            review: 5
        }
    );
    // New cards follow the package order.
    let news: Vec<_> = q
        .main
        .iter()
        .filter(|e| e.kind == QueueEntryKind::New)
        .map(|e| e.card_id.clone())
        .collect();
    assert_eq!(news[0], "n00");
    assert_eq!(news[19], "n19");

    // Today's counts reduce the limits; new cards count against reviews.
    let mut req = request(
        cards.clone(),
        DeckPreset {
            reviews_per_day: 10,
            ..DeckPreset::default()
        },
    );
    req.decks[0].new_done_today = 7;
    let c = due_counts(&req);
    assert_eq!(
        c,
        DueCounts {
            new: 0,
            learning: 0,
            review: 3
        }
    );
    req.user.new_cards_ignore_review_limit = true;
    assert_eq!(
        due_counts(&req),
        DueCounts {
            new: 13,
            learning: 0,
            review: 5
        }
    );

    // The user limit applies over the deck limit.
    let mut req = request(cards, DeckPreset::default());
    req.user.new_per_day = Some(4);
    req.user.reviews_per_day = Some(2);
    req.user.new_cards_ignore_review_limit = true;
    assert_eq!(
        due_counts(&req),
        DueCounts {
            new: 4,
            learning: 0,
            review: 2
        }
    );
}

#[test]
fn limits_across_siblings_buried_do_not_use_limit() {
    // Two notes with three new cards each. With bury_new, only one card per
    // note is shown, and buried siblings leave room for other notes.
    let mut cards = vec![];
    for (n, note) in ["a", "b", "c"].iter().enumerate() {
        for v in 0..3 {
            let pos = (n * 3 + v) as u32;
            cards.push(qcard(&format!("{note}{v}"), note, Schedule::new(pos)));
        }
    }
    let preset = DeckPreset {
        new_per_day: 3,
        bury_new: true,
        ..DeckPreset::default()
    };
    let q = build_queue(&request(cards.clone(), preset));
    assert_eq!(ids(&q), vec!["a0", "b0", "c0"]);
    let q = build_queue(&request(
        cards,
        DeckPreset {
            new_per_day: 3,
            ..DeckPreset::default()
        },
    ));
    assert_eq!(ids(&q), vec!["a0", "a1", "a2"]);
}

#[test]
fn burying_settings_each_on_and_off() {
    let d = ctx(T0);
    let today = d.today;
    // Note "x": one card answered today (now in intraday learning), and
    // siblings that are new, review, and interday learning.
    let answered = Schedule {
        phase: Phase::Learning,
        due: Due::At { ms: T0 + 10 * MIN },
        step_secs: 600,
        remaining_steps: 1,
        reps: 1,
        last_review_day: Some(today),
        ..Schedule::new(0)
    };
    let interday = Schedule {
        phase: Phase::Learning,
        due: Due::Day { day: today },
        step_secs: 86_400,
        remaining_steps: 1,
        reps: 1,
        last_review_day: Some(today - 1),
        ..Schedule::new(0)
    };
    let intraday_sibling = Schedule {
        due: Due::At { ms: T0 + 20 * MIN },
        ..answered.clone()
    };
    let cards = vec![
        qcard("x-answered", "x", answered),
        qcard("x-new", "x", Schedule::new(1)),
        qcard("x-review", "x", review_due(today, 5)),
        qcard("x-interday", "x", interday),
        qcard(
            "x-intraday",
            "x",
            Schedule {
                last_review_day: Some(today - 1),
                ..intraday_sibling
            },
        ),
    ];
    let shown = |preset: DeckPreset| {
        let q = build_queue(&request(cards.clone(), preset));
        let mut v: Vec<String> = q
            .main
            .iter()
            .chain(&q.learning)
            .map(|e| e.card_id.clone())
            .collect();
        v.sort();
        v
    };
    let all = vec![
        "x-answered",
        "x-interday",
        "x-intraday",
        "x-new",
        "x-review",
    ];
    assert_eq!(shown(DeckPreset::default()), all);
    let without = |gone: &str| {
        all.iter()
            .filter(|c| **c != gone)
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shown(DeckPreset {
            bury_new: true,
            ..DeckPreset::default()
        }),
        without("x-new")
    );
    assert_eq!(
        shown(DeckPreset {
            bury_reviews: true,
            ..DeckPreset::default()
        }),
        without("x-review")
    );
    assert_eq!(
        shown(DeckPreset {
            bury_interday_learning: true,
            ..DeckPreset::default()
        }),
        without("x-interday")
    );
    // All on: intraday learning is never buried.
    let all_on = DeckPreset {
        bury_new: true,
        bury_reviews: true,
        bury_interday_learning: true,
        ..DeckPreset::default()
    };
    assert_eq!(shown(all_on), vec!["x-answered", "x-intraday"]);
}

#[test]
fn burying_between_due_siblings_without_answers() {
    let today = ctx(T0).today;
    let cards = vec![
        qcard("r1", "n", review_due(today, 5)),
        qcard("r2", "n", review_due(today, 6)),
        qcard("new", "n", Schedule::new(0)),
    ];
    let q = build_queue(&request(
        cards.clone(),
        DeckPreset {
            bury_reviews: true,
            ..DeckPreset::default()
        },
    ));
    assert_eq!(q.counts.review, 1);
    assert_eq!(q.counts.new, 1);
    let q = build_queue(&request(
        cards,
        DeckPreset {
            bury_new: true,
            ..DeckPreset::default()
        },
    ));
    assert_eq!((q.counts.review, q.counts.new), (2, 0));
}

#[test]
fn suspended_buried_tags_and_learning_first() {
    let d = ctx(T0);
    let today = d.today;
    let mut suspended = qcard("s", "s", review_due(today, 5));
    suspended.flags.suspended = true;
    let mut buried = qcard("b", "b", review_due(today, 5));
    buried.flags = bury_manually(CardFlags::default(), &ctx(T0 - DAY));
    let mut buried_today = qcard("bt", "bt", review_due(today, 5));
    buried_today.flags = bury_manually(CardFlags::default(), &d);
    let learning = Schedule {
        phase: Phase::Relearning,
        due: Due::At { ms: T0 - MIN },
        interval_days: 3,
        reps: 4,
        last_review_day: Some(today - 1),
        ..Schedule::new(0)
    };
    let later = Schedule {
        due: Due::At { ms: T0 + 15 * MIN },
        ..learning.clone()
    };
    let tomorrow = Schedule {
        due: Due::At {
            ms: d.next_day_start_ms + MIN,
        },
        ..learning.clone()
    };
    let mut tagged = qcard("t", "t", review_due(today, 5));
    tagged.tags = vec!["jlpt/n5".into()];
    let mut other_tag = qcard("o", "o", review_due(today, 5));
    other_tag.tags = vec!["jlptx".into()];
    let cards = vec![
        suspended,
        buried,
        buried_today,
        qcard("l", "l", learning),
        qcard("l2", "l2", later),
        qcard("l3", "l3", tomorrow),
        tagged,
        other_tag,
    ];
    let q = build_queue(&request(cards.clone(), DeckPreset::default()));
    assert_eq!(
        q.learning
            .iter()
            .map(|e| e.card_id.as_str())
            .collect::<Vec<_>>(),
        vec!["l", "l2"]
    );
    let mut main = ids(&q);
    main.sort();
    assert_eq!(main, vec!["b", "o", "t"]);
    assert_eq!(
        q.counts,
        DueCounts {
            new: 0,
            learning: 2,
            review: 3
        }
    );
    // Due learning first, then main, then learn-ahead.
    assert_eq!(next_card(&q, T0).unwrap().card_id, "l");
    let only_ahead = StudyQueue {
        main: vec![],
        learning: q.learning[1..].to_vec(),
        ..q.clone()
    };
    assert_eq!(next_card(&only_ahead, T0).unwrap().card_id, "l2");
    assert!(next_card(&only_ahead, T0 - 10 * MIN).is_none());

    let mut req = request(cards, DeckPreset::default());
    req.tag_filter = vec!["jlpt".into()];
    let q = build_queue(&req);
    assert_eq!(ids(&q), vec!["t"]);
    assert!(q.learning.is_empty());
    assert!(matches_tag_filter(&["jlpt".into()], &["jlpt".into()]));
    assert!(!matches_tag_filter(&["jlpt".into()], &["jlpt/n5".into()]));
}

#[test]
fn mixing_and_review_order() {
    let today = ctx(T0).today;
    let mut cards = vec![];
    for i in 0..4 {
        let mut s = review_due(today, 10 + i);
        s.due = Due::Day {
            day: today - i as i32,
        };
        s.last_review_day = Some(today - i as i32 - (10 + i as i32));
        cards.push(qcard(&format!("r{i}"), &format!("rn{i}"), s));
    }
    for i in 0..2 {
        cards.push(qcard(&format!("n{i}"), &format!("nn{i}"), Schedule::new(i)));
    }
    let q = build_queue(&request(cards.clone(), DeckPreset::default()));
    // Most overdue first; new cards spread evenly.
    assert_eq!(ids(&q), vec!["r3", "n0", "r2", "r1", "n1", "r0"]);

    let mut p = DeckPreset::default();
    p.order.new_review_mix = ReviewMix::BeforeReviews;
    p.order.review_order = ReviewOrder::IntervalsAscending;
    let q = build_queue(&request(cards.clone(), p));
    assert_eq!(ids(&q), vec!["n0", "n1", "r0", "r1", "r2", "r3"]);

    let mut p = DeckPreset::default();
    p.order.new_review_mix = ReviewMix::AfterReviews;
    p.order.review_order = ReviewOrder::RetrievabilityAscending;
    let q = build_queue(&request(cards, p));
    // r3 is the most overdue relative to its stability.
    assert_eq!(ids(&q)[0], "r3");
    assert_eq!(&ids(&q)[4..], ["n0", "n1"]);
}

// ---------- stats ----------

#[test]
fn forecast_and_true_retention() {
    let d = ctx(T0);
    let today = d.today;
    let mut future = review_due(today, 5);
    future.due = Due::Day { day: today + 2 };
    let mut overdue = review_due(today, 5);
    overdue.due = Due::Day { day: today - 3 };
    let learn = Schedule {
        phase: Phase::Learning,
        due: Due::At { ms: T0 + MIN },
        ..Schedule::new(0)
    };
    let mut suspended = qcard("s", "s", review_due(today, 5));
    suspended.flags.suspended = true;
    let cards = vec![
        qcard("a", "a", future),
        qcard("b", "b", overdue),
        qcard("c", "c", learn),
        qcard("n", "n", Schedule::new(0)),
        suspended,
    ];
    let f = forecast(&cards, &d, 3);
    assert_eq!(f.len(), 3);
    assert_eq!((f[0].day, f[0].review, f[0].learning), (today, 1, 1));
    assert_eq!((f[1].review, f[2].review), (0, 1));

    let rr = |t: i64, g: Grade, kind: ReviewKind, ivl: u32| RetentionReview {
        time_ms: t,
        grade: g,
        kind,
        last_interval_days: ivl,
    };
    let reviews = vec![
        rr(T0, Grade::Good, ReviewKind::Review, 5),
        rr(T0, Grade::Again, ReviewKind::Review, 5),
        rr(T0, Grade::Hard, ReviewKind::Review, 30),
        rr(T0, Grade::Again, ReviewKind::Learning, 0),
        rr(T0 + 10 * DAY, Grade::Again, ReviewKind::Review, 30),
    ];
    let t = true_retention(&reviews, T0, T0 + DAY);
    assert_eq!(
        (
            t.young_passed,
            t.young_failed,
            t.mature_passed,
            t.mature_failed
        ),
        (1, 1, 1, 0)
    );
    assert_eq!(t.retention, Some(2.0 / 3.0));
    assert_eq!(t.mature_retention, Some(1.0));
    assert_eq!(true_retention(&[], 0, 1).retention, None);
}

// ---------- optimizer ----------

/// Simulated learners: each card is reviewed on growing intervals and
/// forgets with a probability that grows with the interval.
fn histories(cards: usize) -> Vec<CardHistory> {
    let mut out = vec![];
    for c in 0..cards {
        let mut t = T0;
        let mut ivl = 1i64;
        let mut reviews = vec![ReplayReview {
            time_ms: t,
            grade: Grade::Good,
        }];
        for r in 0..8 {
            t += ivl * DAY;
            let h = fuzz_factor(fuzz_seed(&format!("sim{c}"), r));
            let forgot = h < 0.04 * ivl as f32 / 3.0;
            let grade = if forgot { Grade::Again } else { Grade::Good };
            reviews.push(ReplayReview { time_ms: t, grade });
            ivl = if forgot { 1 } else { ivl * 3 };
        }
        out.push(CardHistory {
            card_id: format!("sim{c}"),
            reviews,
        });
    }
    out
}

#[test]
fn optimizer_needs_enough_reviews() {
    let input = OptimizeInput {
        histories: histories(10),
        boundary: boundary(),
        current_parameters: vec![],
        num_relearning_steps: 1,
    };
    assert_eq!(
        training_review_count(&input.histories, &boundary()).unwrap(),
        80
    );
    assert_eq!(
        optimize_parameters(&input),
        Err(SchedError::NotEnoughReviews {
            have: 80,
            need: MIN_TRAINING_REVIEWS
        })
    );
}

#[test]
fn optimizer_keeps_parameters_only_if_log_loss_improves() {
    let input = OptimizeInput {
        histories: histories(150),
        boundary: boundary(),
        current_parameters: vec![],
        num_relearning_steps: 1,
    };
    let r = optimize_parameters(&input).unwrap();
    assert_eq!(r.review_count, 1200);
    // The simulated learners differ from the defaults, so training helps.
    assert!(r.improved);
    assert!(r.log_loss_after < r.log_loss_before);
    assert_eq!(r.parameters.len(), 21);
    // Deterministic.
    assert_eq!(optimize_parameters(&input).unwrap(), r);

    // Already optimal parameters are kept.
    let again = OptimizeInput {
        current_parameters: r.parameters.clone(),
        ..input
    };
    let r2 = optimize_parameters(&again).unwrap();
    if !r2.improved {
        assert_eq!(r2.parameters, r.parameters);
    }
}

#[test]
fn settings_defaults_and_serde() {
    let p = DeckPreset::default();
    assert_eq!((p.new_per_day, p.reviews_per_day), (20, 200));
    assert_eq!(p.learning_steps_mins, vec![1.0, 10.0]);
    assert_eq!(p.relearning_steps_mins, vec![10.0]);
    assert_eq!(
        (
            p.desired_retention,
            p.maximum_interval_days,
            p.leech_threshold
        ),
        (0.9, 36_500, 8)
    );
    assert!(!p.bury_new && !p.bury_reviews && !p.bury_interday_learning);
    let json = serde_json::to_string(&p).unwrap();
    assert_eq!(serde_json::from_str::<DeckPreset>(&json).unwrap(), p);
    // Missing fields take defaults.
    let partial: DeckPreset = serde_json::from_str(r#"{"new_per_day": 5}"#).unwrap();
    assert_eq!(partial.new_per_day, 5);
    assert_eq!(partial.reviews_per_day, 200);
    let u: UserSettings = serde_json::from_str(r#"{"timezone": "Asia/Tokyo"}"#).unwrap();
    assert_eq!((u.day_start_hour, u.learn_ahead_mins), (4, 20));
    let s = answer("c", &Schedule::new(0), Grade::Good, T0, &p);
    let back: AnswerOutcome = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back, s);
}

#[test]
fn learning_step_across_day_boundary_becomes_interday() {
    let p = DeckPreset {
        learning_steps_mins: vec![1.0, 1440.0 * 2.0],
        ..DeckPreset::default()
    };
    let d = ctx(T0);
    let s = answer("c", &Schedule::new(0), Grade::Good, T0, &p).schedule;
    assert_eq!(s.phase, Phase::Learning);
    // 2 days from 12:00 with the day starting at 04:00: due in 2 days.
    assert_eq!(s.due, Due::Day { day: d.today + 2 });
    // A 10-minute step 5 minutes before the day starts also becomes interday.
    let late = d.next_day_start_ms - 5 * MIN;
    let s = answer(
        "c",
        &answer(
            "c",
            &Schedule::new(0),
            Grade::Again,
            late,
            &DeckPreset::default(),
        )
        .schedule,
        Grade::Good,
        late,
        &DeckPreset::default(),
    )
    .schedule;
    assert_eq!(s.due, Due::Day { day: d.today + 1 });
}
