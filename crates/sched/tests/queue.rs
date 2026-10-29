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
    assert_eq!(main_ids(&build_queue(&req)), ["b0", "b1", "b2", "a0", "a1"]);

    // A deck at its limit does not stop the next deck.
    let mut req = request(
        cards.clone(),
        vec![deck("a", preset(0, 200)), deck("b", preset(3, 200))],
        d,
    );
    assert_eq!(main_ids(&build_queue(&req)), ["b0", "b1", "b2"]);
    // Cards already studied today in a deck count against its limit.
    req.decks[1].new_done_today = 2;
    assert_eq!(main_ids(&build_queue(&req)), ["b0"]);

    // The user limit stops gathering over all decks.
    let mut req = request(
        cards.clone(),
        vec![deck("b", preset(3, 200)), deck("a", preset(2, 200))],
        d,
    );
    req.user.new_per_day = Some(4);
    assert_eq!(main_ids(&build_queue(&req)), ["b0", "b1", "b2", "a0"]);
    req.user_new_done_today = 3;
    assert_eq!(main_ids(&build_queue(&req)), ["b0"]);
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
    assert_eq!(main_ids(&build_queue(&req)), ["b0", "a0", "b1", "a1", "b2"]);
    first.order.new_gather = NewGatherOrder::PositionDescending;
    let req = request(cards, vec![deck("b", first), deck("a", preset(2, 200))], d);
    assert_eq!(main_ids(&build_queue(&req)), ["b4", "a4", "b3", "a3", "b2"]);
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
        let q = build_queue(&request(cards.clone(), vec![deck("d", p)], ctx(now)));
        main_ids(&q)
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let sorted: Vec<String> = cards.iter().map(|c| c.card_id.clone()).collect();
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
    let cards = vec![
        qcard("r1", "n1", "d", review(today, 5, 5.0, 5)),
        qcard("r2", "n2", "d", review(today, 6, 6.0, 6)),
        qcard("r3", "n3", "d", review(today, 7, 7.0, 7)),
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
    let q = build_queue(&req);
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
    assert_eq!(due_counts(&req), q.counts);

    // Reviews done today in the deck reduce the limit.
    let mut req = request(cards.clone(), vec![deck("d", preset(20, 3))], d);
    req.decks[0].reviews_done_today = 2;
    assert_eq!(
        due_counts(&req),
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
        due_counts(&req),
        DueCounts {
            new: 1,
            learning: 2,
            review: 3
        }
    );
    req.user.new_cards_ignore_review_limit = true;
    req.user_reviews_done_today = 199;
    assert_eq!(
        due_counts(&req),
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
            cards.push(qcard(&id, &id, deck_id, review(d.today, 5 + i, 5.0, 5)));
        }
    }
    let mut req = request(
        cards,
        vec![deck("a", preset(20, 4)), deck("b", preset(20, 200))],
        d,
    );
    req.user.reviews_per_day = Some(7);
    let q = build_queue(&req);
    let from = |p: &str| q.main.iter().filter(|e| e.card_id.starts_with(p)).count();
    assert_eq!(q.counts.review, 7);
    assert!(from("a") <= 4);
    assert_eq!(from("a") + from("b"), 7);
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
        let q = build_queue(&request(cards.clone(), vec![deck("d", p)], d));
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
        let q = build_queue(&request(cards.clone(), vec![deck("d", p)], ctx(now)));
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
        build_queue(&req).counts.new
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
    let q = build_queue(&request(cards.clone(), vec![deck("d", all)], d));
    assert_eq!(q.learning.len(), 1);
    assert!(q.main.is_empty());
    let q = build_queue(&request(cards, vec![deck("d", DeckPreset::default())], d));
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
    cards[0].tags = tags(&["other"]);
    cards[1].tags = tags(&["jlpt/n5"]);
    cards[2].tags = tags(&["jlpt"]);
    cards[3].tags = tags(&["jlpt/n4"]);
    let mut req = request(cards, vec![deck("d", preset(2, 200))], d);
    req.tag_filter = tags(&["jlpt"]);
    assert_eq!(main_ids(&build_queue(&req)), ["d1", "d2"]);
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
    let q = build_queue(&req);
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
    assert_eq!(due_counts(&req), q.counts);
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
