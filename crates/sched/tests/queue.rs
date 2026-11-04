//! The study queue: limits per deck and per user, gather and review
//! orders, mixing, interday learning, burying, tag filters, and counts.

mod common;

use common::*;
use inza_sched::*;

fn new_cards(deck_id: &str, n: u32) -> Vec<QueueCard> {
    (0..n)
        .map(|i| {
            let id = format!("{deck_id}{i}");
            qcard(&id, &format!("note-{id}"), deck_id, Schedule::new(i))
        })
        .collect()
}

fn preset(new: u32, reviews: u32) -> DeckPreset {
    DeckPreset {
        new_per_day: new,
        reviews_per_day: reviews,
        ..DeckPreset::default()
    }
}

fn interday(today: i32, due: i32) -> Schedule {
    Schedule {
        phase: Phase::Learning,
        due: Due::Day { day: due },
        step_secs: 86_400,
        remaining_steps: 1,
        reps: 1,
        memory: memory(2.0, 5.0),
        last_review_day: Some(today - 1),
        ..Schedule::new(0)
    }
}

fn kinds(q: &StudyQueue) -> Vec<(&str, QueueEntryKind)> {
    q.main
        .iter()
        .map(|e| (e.card_id.as_str(), e.kind))
        .collect()
}

#[test]
fn new_limits_per_deck_in_deck_order() {
    let d = ctx(T0);
    let mut cards = new_cards("a", 5);
    cards.extend(new_cards("b", 5));
    // Decks are gathered in the order of the request.
    let req = request(
        cards.clone(),
        vec![deck("b", preset(3, 200)), deck("a", preset(2, 200))],
        d,
    );
    assert_eq!(main_ids(&queue(&req)), ["b0", "b1", "b2", "a0", "a1"]);

    // A deck at its limit does not stop the next deck.
    let mut req = request(
        cards.clone(),
        vec![deck("a", preset(0, 200)), deck("b", preset(3, 200))],
        d,
    );
    assert_eq!(main_ids(&queue(&req)), ["b0", "b1", "b2"]);
    // Cards already studied today in a deck count against its limit.
    req.decks[1].new_done_today = 2;
    assert_eq!(main_ids(&queue(&req)), ["b0"]);

    // The user limit stops gathering over all decks.
    let mut req = request(
        cards.clone(),
        vec![deck("b", preset(3, 200)), deck("a", preset(2, 200))],
        d,
    );
    req.user.new_per_day = Some(4);
    assert_eq!(main_ids(&queue(&req)), ["b0", "b1", "b2", "a0"]);
    req.user_new_done_today = 3;
    assert_eq!(main_ids(&queue(&req)), ["b0"]);
}

#[test]
fn new_gather_by_position_across_decks() {
    let d = ctx(T0);
    let mut cards = new_cards("a", 5);
    cards.extend(new_cards("b", 5));
    // The first deck's ordering options apply.
    let mut first = preset(3, 200);
    first.order.new_gather = NewGatherOrder::PositionAscending;
    let req = request(
        cards.clone(),
        vec![deck("b", first.clone()), deck("a", preset(2, 200))],
        d,
    );
    assert_eq!(main_ids(&queue(&req)), ["b0", "a0", "b1", "a1", "b2"]);
    first.order.new_gather = NewGatherOrder::PositionDescending;
    let req = request(cards, vec![deck("b", first), deck("a", preset(2, 200))], d);
    assert_eq!(main_ids(&queue(&req)), ["b4", "a4", "b3", "a3", "b2"]);
}

#[test]
fn random_gathers_are_stable_for_the_day_and_keep_notes_together() {
    // Eight notes with two cards each, positions in note order.
    let mut cards = vec![];
    for n in 0..8 {
        for v in 0..2 {
            cards.push(qcard(
                &format!("n{n}v{v}"),
                &format!("n{n}"),
                "d",
                Schedule::new(n * 2 + v),
            ));
        }
    }
    let order = |gather, now| {
        let mut p = preset(100, 1000);
        p.order.new_gather = gather;
        let q = queue(&request(cards.clone(), vec![deck("d", p)], ctx(now)));
        main_ids(&q)
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let sorted: Vec<String> = cards.iter().map(|c| c.card_id.to_string()).collect();
    for gather in [NewGatherOrder::RandomNotes, NewGatherOrder::RandomCards] {
        let today = order(gather, T0);
        assert_eq!(
            today,
            order(gather, T0 + 5 * HOUR),
            "{gather:?}: stable within the day"
        );
        let mut set = today.clone();
        set.sort();
        assert_eq!(set, sorted);
        assert_ne!(today, sorted, "{gather:?}: shuffled");
        assert!(
            (1..5).any(|d| order(gather, T0 + d * DAY) != today),
            "{gather:?}: changes on other days"
        );
        if gather == NewGatherOrder::RandomNotes {
            // Siblings stay together, in position order.
            for pair in today.chunks(2) {
                assert_eq!(pair[0][..2], pair[1][..2], "{today:?}");
                assert!(pair[0].ends_with("v0"));
            }
        }
    }
}

#[test]
fn review_limit_counts_interday_learning_first() {
    let d = ctx(T0);
    let today = d.today;
    // The reviews are more overdue than the interday learning cards, so the
    // order below comes from the kind, not from the due day.
    let overdue = |ivl: u32| Schedule {
        due: Due::Day { day: today - 5 },
        ..review(today, ivl, ivl as f32, ivl as i32 + 5)
    };
    let cards = vec![
        qcard("r1", "n1", "d", overdue(5)),
        qcard("r2", "n2", "d", overdue(6)),
        qcard("r3", "n3", "d", overdue(7)),
        qcard("i1", "n4", "d", interday(today, today)),
        qcard(
            "i2",
            "n5",
            "d",
            Schedule {
                phase: Phase::Relearning,
                interval_days: 3,
                ..interday(today, today - 2)
            },
        ),
        // Interday learning due tomorrow is not due.
        qcard("i3", "n6", "d", interday(today, today + 1)),
        qcard("new", "n7", "d", Schedule::new(0)),
    ];
    let req = request(cards.clone(), vec![deck("d", preset(20, 3))], d);
    let q = queue(&req);
    let k = kinds(&q);
    assert!(k.contains(&("i1", QueueEntryKind::InterdayLearning)));
    assert!(k.contains(&("i2", QueueEntryKind::InterdayLearning)));
    // 3 reviews allowed: both interday cards, then one review. New cards
    // count against the review limit, which is used up.
    assert_eq!(
        q.counts,
        DueCounts {
            new: 0,
            learning: 2,
            review: 1
        }
    );
    assert_eq!(counts(&req), q.counts);

    // Reviews done today in the deck reduce the limit.
    let mut req = request(cards.clone(), vec![deck("d", preset(20, 3))], d);
    req.decks[0].reviews_done_today = 2;
    assert_eq!(
        counts(&req),
        DueCounts {
            new: 0,
            learning: 1,
            review: 0
        }
    );

    // The user review limit also caps new cards (they count as reviews).
    let mut req = request(cards, vec![deck("d", preset(20, 200))], d);
    req.user.reviews_per_day = Some(200);
    req.user_reviews_done_today = 194;
    assert_eq!(
        counts(&req),
        DueCounts {
            new: 1,
            learning: 2,
            review: 3
        }
    );
    req.user.new_cards_ignore_review_limit = true;
    req.user_reviews_done_today = 199;
    assert_eq!(
        counts(&req),
        DueCounts {
            new: 1,
            learning: 1,
            review: 0
        }
    );
}

#[test]
fn user_review_limit_spans_decks() {
    let d = ctx(T0);
    let mut cards = vec![];
    for deck_id in ["a", "b"] {
        for i in 0..5 {
            let id = format!("{deck_id}{i}");
            let mut s = review(d.today, 5 + i, 5.0, 15);
            // Deck a's cards are more overdue, so they are gathered first.
            if deck_id == "a" {
                s.due = Due::Day { day: d.today - 10 };
            }
            cards.push(qcard(&id, &id, deck_id, s));
        }
    }
    let mut req = request(
        cards,
        vec![deck("a", preset(20, 4)), deck("b", preset(20, 200))],
        d,
    );
    req.user.reviews_per_day = Some(7);
    let q = queue(&req);
    let from = |p: &str| q.main.iter().filter(|e| e.card_id.starts_with(p)).count();
    assert_eq!(q.counts.review, 7);
    // Deck a stops at its own limit (4, not 5), and the user limit (7)
    // spans both decks, so b gets the remaining 3 (not 5).
    assert_eq!((from("a"), from("b")), (4, 3));
}

#[test]
fn interday_learning_mix() {
    let d = ctx(T0);
    let today = d.today;
    let mut cards = vec![];
    for i in 0..4 {
        let mut s = review(today, 10, 10.0, 10);
        s.due = Due::Day { day: today - i };
        cards.push(qcard(&format!("r{i}"), &format!("rn{i}"), "d", s));
    }
    for i in 0..2 {
        cards.push(qcard(
            &format!("i{i}"),
            &format!("in{i}"),
            "d",
            interday(today, today - i),
        ));
    }
    let run = |mix| {
        let mut p = DeckPreset::default();
        p.order.interday_learning_mix = mix;
        let q = queue(&request(cards.clone(), vec![deck("d", p)], d));
        main_ids(&q)
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        run(ReviewMix::AfterReviews),
        ["r3", "r2", "r1", "r0", "i1", "i0"]
    );
    assert_eq!(
        run(ReviewMix::BeforeReviews),
        ["i1", "i0", "r3", "r2", "r1", "r0"]
    );
    assert_eq!(
        run(ReviewMix::MixWithReviews),
        ["r3", "i1", "r2", "r1", "i0", "r0"]
    );
}

#[test]
fn review_orders() {
    let d = ctx(T0);
    let today = d.today;
    let cards: Vec<QueueCard> = [("a", 3), ("b", 10), ("c", 7), ("d", 30), ("e", 1)]
        .into_iter()
        .map(|(id, ivl)| qcard(id, id, "d", review(today, ivl, ivl as f32, ivl as i32)))
        .collect();
    let run = |order, now| {
        let mut p = DeckPreset::default();
        p.order.review_order = order;
        let q = queue(&request(cards.clone(), vec![deck("d", p)], ctx(now)));
        main_ids(&q)
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        run(ReviewOrder::IntervalsDescending, T0),
        ["d", "b", "c", "a", "e"]
    );
    assert_eq!(
        run(ReviewOrder::IntervalsAscending, T0),
        ["e", "a", "c", "b", "d"]
    );
    let random = run(ReviewOrder::Random, T0);
    assert_eq!(random, run(ReviewOrder::Random, T0 + 3 * HOUR));
    let mut set = random.clone();
    set.sort();
    assert_eq!(set, ["a", "b", "c", "d", "e"]);
    assert_ne!(random, ["a", "b", "c", "d", "e"], "not card ID order");
    assert_ne!(random, ["e", "a", "c", "b", "d"], "not interval order");
    assert_ne!(random, ["d", "b", "c", "a", "e"], "not interval order");
    assert!(
        (1..5).any(|k| run(ReviewOrder::Random, T0 + k * DAY) != random),
        "changes on other days"
    );
}

#[test]
fn answered_siblings_bury_even_when_hidden_from_the_queue() {
    let d = ctx(T0);
    let today = d.today;
    let answered = Schedule {
        last_review_day: Some(today),
        due: Due::Day { day: today + 3 },
        ..review(today, 3, 3.0, 0)
    };
    let sibling = qcard("new", "n", "d", Schedule::new(0));
    let bury = DeckPreset {
        bury_new: true,
        ..DeckPreset::default()
    };
    let shown = |answered_card: QueueCard, tag_filter: Vec<String>| {
        let mut req = request(
            vec![answered_card, sibling.clone()],
            vec![deck("d", bury.clone())],
            d,
        );
        req.tag_filter = tag_filter;
        queue(&req).counts.new
    };
    // Answered today, not due again today: still buries its sibling.
    assert_eq!(shown(qcard("ans", "n", "d", answered.clone()), vec![]), 0);
    // Also when the answered card is now suspended or manually buried.
    let mut c = qcard("ans", "n", "d", answered.clone());
    c.flags.suspended = true;
    assert_eq!(shown(c, vec![]), 0);
    let mut c = qcard("ans", "n", "d", answered.clone());
    c.flags = bury_manually(CardFlags::default(), &d);
    assert_eq!(shown(c, vec![]), 0);
    // Answered yesterday: no burying.
    let mut c = qcard("ans", "n", "d", answered);
    c.schedule.last_review_day = Some(today - 1);
    assert_eq!(shown(c, vec![]), 1);
}

#[test]
fn intraday_learning_buries_due_siblings_but_is_never_buried() {
    let d = ctx(T0);
    let today = d.today;
    // A sibling in an intraday step (answered yesterday, due in 5 minutes)
    // is shown and buries review and new siblings when those settings are
    // on.
    let step = Schedule {
        phase: Phase::Relearning,
        due: Due::At { ms: T0 + 5 * MIN },
        interval_days: 2,
        step_secs: 600,
        remaining_steps: 1,
        reps: 5,
        memory: memory(2.0, 5.0),
        last_review_day: Some(today - 1),
        ..Schedule::new(0)
    };
    let cards = vec![
        qcard("step", "n", "d", step),
        qcard("rev", "n", "d", review(today, 4, 4.0, 4)),
        qcard("new", "n", "d", Schedule::new(0)),
    ];
    let all = DeckPreset {
        bury_new: true,
        bury_reviews: true,
        bury_interday_learning: true,
        ..DeckPreset::default()
    };
    let q = queue(&request(cards.clone(), vec![deck("d", all)], d));
    assert_eq!(q.learning.len(), 1);
    assert!(q.main.is_empty());
    let q = queue(&request(cards, vec![deck("d", DeckPreset::default())], d));
    assert_eq!((q.learning.len(), q.main.len()), (1, 2));
}

#[test]
fn hierarchical_tag_filter() {
    let tags = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let f = tags(&["jlpt", "kanji/n5"]);
    assert!(matches_tag_filter(&tags(&["jlpt"]), &f));
    assert!(matches_tag_filter(&tags(&["jlpt/n5"]), &f));
    assert!(matches_tag_filter(&tags(&["jlpt/n5/verbs"]), &f));
    assert!(matches_tag_filter(&tags(&["other", "kanji/n5/x"]), &f));
    assert!(!matches_tag_filter(&tags(&["jlptx"]), &f));
    assert!(!matches_tag_filter(&tags(&["jl"]), &f));
    assert!(!matches_tag_filter(&tags(&["a/jlpt"]), &f));
    assert!(
        !matches_tag_filter(&tags(&["kanji"]), &f),
        "a parent is not a child"
    );
    assert!(!matches_tag_filter(&tags(&["kanji/n50"]), &f));
    assert!(
        !matches_tag_filter(&tags(&["JLPT"]), &f),
        "tags compare exactly"
    );
    assert!(!matches_tag_filter(&[], &f));
    assert!(matches_tag_filter(&[], &[]), "no filter: every note");

    // In the queue, filtered-out cards do not use up limits.
    let d = ctx(T0);
    let mut cards = new_cards("d", 4);
    cards[0].tags = tags(&["other"]).into();
    cards[1].tags = tags(&["jlpt/n5"]).into();
    cards[2].tags = tags(&["jlpt"]).into();
    cards[3].tags = tags(&["jlpt/n4"]).into();
    let mut req = request(cards, vec![deck("d", preset(2, 200))], d);
    req.tag_filter = tags(&["jlpt"]);
    assert_eq!(main_ids(&queue(&req)), ["d1", "d2"]);
}

#[test]
fn learn_ahead_counts_and_next_card() {
    let d = ctx(T0);
    let step = |ms| Schedule {
        phase: Phase::Learning,
        due: Due::At { ms },
        step_secs: 600,
        remaining_steps: 1,
        reps: 1,
        memory: memory(1.0, 5.0),
        last_review_day: Some(d.today),
        ..Schedule::new(0)
    };
    let cards = vec![
        qcard("at-limit", "a", "d", step(T0 + 20 * MIN)),
        qcard("past-limit", "b", "d", step(T0 + 20 * MIN + 1)),
        qcard("rev", "c", "d", review(d.today, 3, 3.0, 3)),
    ];
    let req = request(cards, vec![deck("d", DeckPreset::default())], d);
    let q = queue(&req);
    // Both are today's learning cards; only the one within the
    // learn-ahead limit (20 minutes) counts.
    assert_eq!(q.learning.len(), 2);
    assert_eq!(
        q.counts,
        DueCounts {
            new: 0,
            learning: 1,
            review: 1
        }
    );
    assert_eq!(counts(&req), q.counts);
    // A learning card not yet due waits behind the main queue.
    assert_eq!(next_card(&q, T0).unwrap().card_id, "rev");
    // Once due, it comes first.
    assert_eq!(next_card(&q, T0 + 20 * MIN).unwrap().card_id, "at-limit");
    // With the main queue done, learn ahead up to the limit only.
    let done = StudyQueue {
        main: vec![],
        ..q.clone()
    };
    assert_eq!(next_card(&done, T0).unwrap().card_id, "at-limit");
    let later = StudyQueue {
        learning: q.learning[1..].to_vec(),
        ..done
    };
    assert!(next_card(&later, T0).is_none());
    assert_eq!(next_card(&later, T0 + 1).unwrap().card_id, "past-limit");
}

/// One deck "d" with preset `p`, at `T0`.
fn one_deck(cards: Vec<QueueCard>, p: DeckPreset) -> Req {
    request(cards, vec![deck("d", p)], ctx(T0))
}

#[test]
fn queue_limits_and_counts() {
    let today = ctx(T0).today;
    let mut cards = vec![];
    for i in 0..30 {
        cards.push(qcard(
            &format!("n{i:02}"),
            &format!("note-n{i}"),
            "d",
            Schedule::new(i),
        ));
    }
    for i in 0..5 {
        cards.push(qcard(
            &format!("r{i}"),
            &format!("note-r{i}"),
            "d",
            review(today, 10, 10.0, 10),
        ));
    }
    let q = queue(&one_deck(cards.clone(), DeckPreset::default()));
    assert_eq!(
        q.counts,
        DueCounts {
            new: 20,
            learning: 0,
            review: 5
        }
    );
    // New cards follow the package order.
    let news: Vec<&str> = q
        .main
        .iter()
        .filter(|e| e.kind == QueueEntryKind::New)
        .map(|e| e.card_id.as_str())
        .collect();
    assert_eq!(news[0], "n00");
    assert_eq!(news[19], "n19");

    // Today's counts reduce the limits; new cards count against reviews.
    let mut req = one_deck(cards.clone(), preset(20, 10));
    req.decks[0].new_done_today = 7;
    assert_eq!(
        counts(&req),
        DueCounts {
            new: 0,
            learning: 0,
            review: 3
        }
    );
    req.user.new_cards_ignore_review_limit = true;
    assert_eq!(
        counts(&req),
        DueCounts {
            new: 13,
            learning: 0,
            review: 5
        }
    );

    // The user limit applies over the deck limit.
    let mut req = one_deck(cards, DeckPreset::default());
    req.user.new_per_day = Some(4);
    req.user.reviews_per_day = Some(2);
    req.user.new_cards_ignore_review_limit = true;
    assert_eq!(
        counts(&req),
        DueCounts {
            new: 4,
            learning: 0,
            review: 2
        }
    );
}

#[test]
fn user_new_cards_done_today_reduce_the_user_review_limit() {
    let d = ctx(T0);
    let mut cards: Vec<QueueCard> = (0..5)
        .map(|i| {
            let id = format!("r{i}");
            qcard(&id, &id, "d", review(d.today, 5, 5.0, 5))
        })
        .collect();
    cards.extend(new_cards("d", 3));
    let mut req = request(cards, vec![deck("d", DeckPreset::default())], d);
    req.user.reviews_per_day = Some(5);
    req.user_new_done_today = 3;
    // 5 - 3 = 2 reviews left, and new cards count against that limit too,
    // so none are left for them.
    assert_eq!(
        counts(&req),
        DueCounts {
            new: 0,
            learning: 0,
            review: 2
        }
    );
    // When new cards ignore the review limit, they do not reduce it.
    req.user.new_cards_ignore_review_limit = true;
    assert_eq!(
        counts(&req),
        DueCounts {
            new: 3,
            learning: 0,
            review: 5
        }
    );
}

#[test]
fn the_day_boundary_decides_what_is_due() {
    let d = ctx(T0);
    let today = d.today;
    let start = d.next_day_start_ms;
    let step = |ms: i64| Schedule {
        phase: Phase::Learning,
        due: Due::At { ms },
        step_secs: 600,
        remaining_steps: 1,
        reps: 1,
        memory: memory(1.0, 5.0),
        last_review_day: Some(today),
        ..Schedule::new(0)
    };
    let tomorrow = Schedule {
        due: Due::Day { day: today + 1 },
        ..review(today, 5, 5.0, 4)
    };
    let cards = vec![
        qcard("rev", "r", "d", tomorrow),
        qcard("before", "b", "d", step(start - 1)),
        qcard("at-start", "a", "d", step(start)),
    ];
    let learning_ids = |q: &StudyQueue| {
        q.learning
            .iter()
            .map(|e| e.card_id.clone())
            .collect::<Vec<_>>()
    };
    // The last millisecond of today: the review due tomorrow is not due,
    // and a step due when the next day starts is not today's learning.
    let last = ctx(start - 1);
    assert_eq!(last.today, today);
    let q = queue(&request(
        cards.clone(),
        vec![deck("d", DeckPreset::default())],
        last,
    ));
    assert!(q.main.is_empty(), "{:?}", main_ids(&q));
    assert_eq!(learning_ids(&q), ["before"]);
    // The first millisecond of the next day: both are due.
    let next = ctx(start);
    assert_eq!(next.today, today + 1);
    let q = queue(&request(
        cards,
        vec![deck("d", DeckPreset::default())],
        next,
    ));
    assert_eq!(main_ids(&q), ["rev"]);
    assert_eq!(learning_ids(&q), ["before", "at-start"]);
}

#[test]
fn limits_across_siblings_buried_do_not_use_limit() {
    // Three notes with three new cards each. With bury_new, only one card
    // per note is shown, and buried siblings leave room for other notes.
    let mut cards = vec![];
    for (n, note) in ["a", "b", "c"].iter().enumerate() {
        for v in 0..3 {
            let pos = (n * 3 + v) as u32;
            cards.push(qcard(&format!("{note}{v}"), note, "d", Schedule::new(pos)));
        }
    }
    let p = DeckPreset {
        bury_new: true,
        ..preset(3, 200)
    };
    let q = queue(&one_deck(cards.clone(), p));
    assert_eq!(main_ids(&q), ["a0", "b0", "c0"]);
    let q = queue(&one_deck(cards, preset(3, 200)));
    assert_eq!(main_ids(&q), ["a0", "a1", "a2"]);
}

#[test]
fn buried_review_siblings_do_not_use_up_the_review_limit() {
    let d = ctx(T0);
    let today = d.today;
    let due = |day: i32| Schedule {
        due: Due::Day { day },
        ..review(today, 5, 5.0, 8)
    };
    // r1 and r2 (note n) are more overdue than r3 (note m), so they are
    // gathered first; r2 is buried and leaves its place to r3.
    let cards = vec![
        qcard("r1", "n", "d", due(today - 3)),
        qcard("r2", "n", "d", due(today - 2)),
        qcard("r3", "m", "d", due(today)),
    ];
    let p = DeckPreset {
        bury_reviews: true,
        ..preset(20, 2)
    };
    let q = queue(&one_deck(cards, p));
    assert_eq!(main_ids(&q), ["r1", "r3"]);
    assert_eq!(q.counts.review, 2);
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
    let intraday_sibling = Schedule {
        due: Due::At { ms: T0 + 20 * MIN },
        last_review_day: Some(today - 1),
        ..answered.clone()
    };
    let cards = vec![
        qcard("x-answered", "x", "d", answered),
        qcard("x-new", "x", "d", Schedule::new(1)),
        qcard("x-review", "x", "d", review(today, 5, 5.0, 5)),
        qcard("x-interday", "x", "d", interday(today, today)),
        qcard("x-intraday", "x", "d", intraday_sibling.clone()),
        // A 10-minute step answered just before the day boundary: due on a
        // day, but a step shorter than one day.
        qcard(
            "x-crossing",
            "x",
            "d",
            Schedule {
                due: Due::Day { day: today },
                ..intraday_sibling
            },
        ),
    ];
    let shown = |p: DeckPreset| {
        let q = queue(&one_deck(cards.clone(), p));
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
        "x-crossing",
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
    // All on: steps shorter than one day are never buried.
    let all_on = DeckPreset {
        bury_new: true,
        bury_reviews: true,
        bury_interday_learning: true,
        ..DeckPreset::default()
    };
    assert_eq!(shown(all_on), ["x-answered", "x-crossing", "x-intraday"]);
}

#[test]
fn burying_between_due_siblings_without_answers() {
    let today = ctx(T0).today;
    let cards = vec![
        qcard("r1", "n", "d", review(today, 5, 5.0, 5)),
        qcard("r2", "n", "d", review(today, 6, 6.0, 6)),
        qcard("new", "n", "d", Schedule::new(0)),
    ];
    let q = queue(&one_deck(
        cards.clone(),
        DeckPreset {
            bury_reviews: true,
            ..DeckPreset::default()
        },
    ));
    assert_eq!(q.counts.review, 1);
    assert_eq!(q.counts.new, 1);
    let q = queue(&one_deck(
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
    let rev = || review(today, 5, 5.0, 5);
    let mut suspended = qcard("s", "s", "d", rev());
    suspended.flags.suspended = true;
    let mut buried = qcard("b", "b", "d", rev());
    buried.flags = bury_manually(CardFlags::default(), &ctx(T0 - DAY));
    let mut buried_today = qcard("bt", "bt", "d", rev());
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
    let mut tagged = qcard("t", "t", "d", rev());
    tagged.tags = vec!["jlpt/n5".to_string()].into();
    let mut other_tag = qcard("o", "o", "d", rev());
    other_tag.tags = vec!["jlptx".to_string()].into();
    let cards = vec![
        suspended,
        buried,
        buried_today,
        qcard("l", "l", "d", learning),
        qcard("l2", "l2", "d", later),
        qcard("l3", "l3", "d", tomorrow),
        tagged,
        other_tag,
    ];
    let q = queue(&one_deck(cards.clone(), DeckPreset::default()));
    assert_eq!(
        q.learning
            .iter()
            .map(|e| e.card_id.as_str())
            .collect::<Vec<_>>(),
        ["l", "l2"]
    );
    let mut main = main_ids(&q);
    main.sort();
    assert_eq!(main, ["b", "o", "t"]);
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

    let mut req = one_deck(cards, DeckPreset::default());
    req.tag_filter = vec!["jlpt".into()];
    let q = queue(&req);
    assert_eq!(main_ids(&q), ["t"]);
    assert!(q.learning.is_empty());
    assert!(matches_tag_filter(&["jlpt".into()], &["jlpt".into()]));
    assert!(!matches_tag_filter(&["jlpt".into()], &["jlpt/n5".into()]));
}

#[test]
fn mixing_and_review_order() {
    let today = ctx(T0).today;
    let mut cards = vec![];
    for i in 0..4u32 {
        let ivl = 10 + i;
        let s = Schedule {
            due: Due::Day {
                day: today - i as i32,
            },
            ..review(today, ivl, ivl as f32, (i + ivl) as i32)
        };
        cards.push(qcard(&format!("r{i}"), &format!("rn{i}"), "d", s));
    }
    for i in 0..2 {
        cards.push(qcard(
            &format!("n{i}"),
            &format!("nn{i}"),
            "d",
            Schedule::new(i),
        ));
    }
    let q = queue(&one_deck(cards.clone(), DeckPreset::default()));
    // Most overdue first; new cards spread evenly.
    assert_eq!(main_ids(&q), ["r3", "n0", "r2", "r1", "n1", "r0"]);

    let mut p = DeckPreset::default();
    p.order.new_review_mix = ReviewMix::BeforeReviews;
    p.order.review_order = ReviewOrder::IntervalsAscending;
    let q = queue(&one_deck(cards.clone(), p));
    assert_eq!(main_ids(&q), ["n0", "n1", "r0", "r1", "r2", "r3"]);

    let mut p = DeckPreset::default();
    p.order.new_review_mix = ReviewMix::AfterReviews;
    p.order.review_order = ReviewOrder::RetrievabilityAscending;
    let q = queue(&one_deck(cards, p));
    // r3 is the most overdue relative to its stability.
    assert_eq!(main_ids(&q)[0], "r3");
    assert_eq!(main_ids(&q)[4..], ["n0", "n1"]);
}

#[test]
fn new_cards_spread_evenly_through_reviews() {
    let d = ctx(T0);
    // The kinds of the main queue for `reviews` due reviews and `new` new
    // cards, with the default mix (spread evenly).
    let pattern = |reviews: i32, new: u32| {
        let mut cards = vec![];
        for i in 0..reviews {
            let s = Schedule {
                due: Due::Day { day: d.today - i },
                ..review(d.today, 10, 10.0, 10 + i)
            };
            cards.push(qcard(&format!("r{i}"), &format!("rn{i}"), "d", s));
        }
        cards.extend(new_cards("d", new));
        let q = queue(&one_deck(cards, DeckPreset::default()));
        q.main
            .iter()
            .map(|e| match e.kind {
                QueueEntryKind::Review => 'r',
                QueueEntryKind::New => 'n',
                other => panic!("unexpected {other:?}"),
            })
            .collect::<String>()
    };
    assert_eq!(pattern(3, 3), "rnrnrn");
    assert_eq!(pattern(3, 6), "nrnnrnnrn");
    assert_eq!(pattern(4, 2), "rnrrnr");
}
