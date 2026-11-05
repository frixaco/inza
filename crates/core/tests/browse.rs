//! Search, stats, and card history through `Store`.

mod common;

use common::*;
use inza_core::sched::{DueDateSpec, Grade, Phase};
use inza_core::{SearchCounts, SearchQuery, StateFilter, Store};

fn due(days: u32) -> DueDateSpec {
    DueDateSpec {
        min_days: days,
        max_days: days,
        reset_interval: false,
    }
}

/// One card in each state: new, learning, review due, review later,
/// suspended, buried, and archived (a reviewed cloze edited away).
fn states() -> (Store, Clock) {
    let (mut s, clock) = new_store();
    s.create_deck(Some("me/b"), "Browse").unwrap();
    s.create_deck(Some("me/other"), "Other").unwrap();
    let mut ox = basic("new", "Symbol for <b>Ox</b>ygen?", "O");
    ox.tags = vec!["chem/elements".into()];
    s.create_note("me/b", ox, &Default::default()).unwrap();
    for id in ["learn", "due", "later", "susp", "bur"] {
        s.create_note(
            "me/b",
            basic(id, id, "<p>first</p><p>second</p>"),
            &Default::default(),
        )
        .unwrap();
    }
    s.create_note(
        "me/b",
        cloze(
            "gone",
            r#"<span data-cloze="c1">a</span> <span data-cloze="c2">b</span>"#,
        ),
        &Default::default(),
    )
    .unwrap();
    s.create_note(
        "me/other",
        basic("x", "elsewhere", "a"),
        &Default::default(),
    )
    .unwrap();
    answer(&mut s, "me/b:learn:", Grade::Again);
    s.set_due(&["me/b:due:".into()], due(0)).unwrap();
    s.set_due(&["me/b:later:".into()], due(5)).unwrap();
    s.suspend(&["me/b:susp:".into()], true).unwrap();
    s.bury(&["me/b:bur:".into()]).unwrap();
    answer(&mut s, "me/b:gone:c1", Grade::Good);
    s.edit_note(
        "me/b:gone",
        cloze("gone", r#"<span data-cloze="c2">b</span>"#),
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    (s, clock)
}

fn ids(s: &mut Store, q: SearchQuery) -> Vec<String> {
    let mut v: Vec<String> = s
        .search(&q)
        .unwrap()
        .rows
        .into_iter()
        .map(|r| r.card_id)
        .collect();
    v.sort();
    v
}

fn by_state(s: &mut Store, st: StateFilter) -> Vec<String> {
    ids(
        s,
        SearchQuery {
            deck: Some("me/b".into()),
            state: Some(st),
            ..Default::default()
        },
    )
}

#[test]
fn search_filters() {
    let (mut s, _clock) = states();
    assert_eq!(
        by_state(&mut s, StateFilter::New),
        ["me/b:bur:", "me/b:gone:c2", "me/b:new:", "me/b:susp:"]
    );
    assert_eq!(by_state(&mut s, StateFilter::Learning), ["me/b:learn:"]);
    assert_eq!(
        by_state(&mut s, StateFilter::Review),
        ["me/b:due:", "me/b:later:"]
    );
    // Due today: learning and review cards, not new or later ones.
    assert_eq!(
        by_state(&mut s, StateFilter::Due),
        ["me/b:due:", "me/b:learn:"]
    );
    assert_eq!(by_state(&mut s, StateFilter::Suspended), ["me/b:susp:"]);
    assert_eq!(by_state(&mut s, StateFilter::Buried), ["me/b:bur:"]);
    assert_eq!(by_state(&mut s, StateFilter::Archived), ["me/b:gone:c1"]);
    // Archived cards only on request.
    let all_b = |inc: bool| SearchQuery {
        deck: Some("me/b".into()),
        include_archived: inc,
        ..Default::default()
    };
    assert_eq!(ids(&mut s, all_b(false)).len(), 7);
    assert_eq!(ids(&mut s, all_b(true)).len(), 8);

    // Text: case-insensitive, with HTML removed.
    let text = |t: &str| SearchQuery {
        text: Some(t.into()),
        ..Default::default()
    };
    assert_eq!(ids(&mut s, text("OXYGEN")), ["me/b:new:"]);
    assert!(ids(&mut s, text("<b>")).is_empty());
    // Inline elements do not split words; blocks do.
    assert_eq!(ids(&mut s, text("for oxygen?")), ["me/b:new:"]);
    assert_eq!(ids(&mut s, text("first second")).len(), 5);
    assert!(ids(&mut s, text("firstsecond")).is_empty());
    assert_eq!(ids(&mut s, text("elsewhere")), ["me/other:x:"]);
    // Tags are hierarchical; note type.
    let tag = |t: &str| SearchQuery {
        tags: vec![t.into()],
        ..Default::default()
    };
    assert_eq!(ids(&mut s, tag("chem")), ["me/b:new:"]);
    assert!(ids(&mut s, tag("che")).is_empty());
    let clozes = SearchQuery {
        note_type: Some("cloze".into()),
        include_archived: true,
        ..Default::default()
    };
    assert_eq!(ids(&mut s, clozes), ["me/b:gone:c1", "me/b:gone:c2"]);
}

/// A page: rows after `offset`, at most `limit`, in card ID order; the
/// total and the count of each state are of every match.
#[test]
fn search_pages_and_counts_states() {
    let (mut s, _clock) = states();
    let page = s
        .search(&SearchQuery {
            deck: Some("me/b".into()),
            offset: 2,
            limit: 3,
            ..Default::default()
        })
        .unwrap();
    let rows: Vec<&str> = page.rows.iter().map(|r| r.card_id.as_str()).collect();
    assert_eq!(rows, ["me/b:gone:c2", "me/b:later:", "me/b:learn:"]);
    assert_eq!(page.total, 7);
    assert_eq!(
        page.counts,
        SearchCounts {
            all: 7,
            new: 4,
            learning: 1,
            review: 2,
            due: 2,
            suspended: 1,
            buried: 1,
            archived: 1,
        }
    );
    // The counts follow the other criteria, not the state filter; the
    // total follows the state filter.
    let page = s
        .search(&SearchQuery {
            text: Some("first second".into()),
            state: Some(StateFilter::New),
            limit: 1,
            ..Default::default()
        })
        .unwrap();
    assert_eq!((page.total, page.rows.len()), (2, 1));
    assert_eq!(
        (page.counts.all, page.counts.new, page.counts.archived),
        (5, 2, 0)
    );
    // A page past the end is empty.
    let past = SearchQuery {
        offset: 100,
        ..Default::default()
    };
    let page = s.search(&past).unwrap();
    assert!(page.rows.is_empty());
    assert_eq!(page.total, 8);
}

#[test]
fn stats_count_cards_and_todays_reviews() {
    let (mut s, clock) = states();
    let st = s.stats(&deck_filter("me/b"), 7).unwrap();
    assert_eq!(st.total_cards, 7, "{st:#?}");
    assert_eq!(
        (st.new_cards, st.learning_cards, st.review_cards),
        (4, 1, 2)
    );
    assert_eq!((st.suspended_cards, st.archived_cards), (1, 1));
    // Two answers of 1 s each (helper duration) today in this deck.
    assert_eq!((st.reviews_today, st.time_today_ms), (2, 2_000));
    assert_eq!(st.due, s.queue(&deck_filter("me/b")).unwrap().counts);
    // An undone answer does not count; other decks do not count.
    answer(&mut s, "me/other:x:", Grade::Good);
    answer(&mut s, "me/b:new:", Grade::Good);
    s.undo().unwrap();
    let st = s.stats(&deck_filter("me/b"), 7).unwrap();
    assert_eq!(st.reviews_today, 2);
    assert_eq!(s.stats(&all(), 7).unwrap().reviews_today, 3);
    // The next day, yesterday's answers are not today's.
    clock.days(1);
    assert_eq!(s.stats(&deck_filter("me/b"), 7).unwrap().reviews_today, 0);
}

/// A binding passes a negative duration as a wrapped `u32` (-5 becomes
/// about 4.29e9 ms); it counts as 0. A duration past one day counts as one
/// day.
#[test]
fn answer_durations_are_clamped() {
    let (mut s, _clock) = new_store();
    s.create_deck(Some("me/d"), "D").unwrap();
    for id in ["a", "b", "c"] {
        s.create_note("me/d", basic(id, id, "x"), &Default::default())
            .unwrap();
    }
    let f = Default::default();
    s.answer("me/d:a:", Grade::Good, -5i32 as u32, &f).unwrap();
    s.answer("me/d:b:", Grade::Good, 2_500, &f).unwrap();
    s.answer("me/d:c:", Grade::Good, 30 * 3600 * 1000, &f)
        .unwrap();
    let st = s.stats(&deck_filter("me/d"), 7).unwrap();
    assert_eq!(st.time_today_ms, 2_500 + 24 * 3600 * 1000);
}

#[test]
fn card_history_is_oldest_first_with_the_schedule_after_each_answer() {
    let (mut s, clock) = new_store();
    s.create_deck(Some("me/h"), "History").unwrap();
    s.create_note("me/h", basic("n", "q", "a"), &Default::default())
        .unwrap();
    let c = "me/h:n:";
    let mut after = Vec::new();
    for (i, g) in [Grade::Again, Grade::Good, Grade::Good]
        .into_iter()
        .enumerate()
    {
        clock.set(T0 + i as i64 * 60_000 * 15);
        after.push(s.answer(c, g, 1_000, &all()).unwrap().schedule);
    }
    let h = history(&s, c);
    let times: Vec<i64> = h.iter().map(|e| e.0).collect();
    assert_eq!(times, [T0, T0 + 900_000, T0 + 1_800_000]);
    let grades: Vec<u8> = h.iter().map(|e| e.1).collect();
    assert_eq!(grades, [1, 3, 3]);
    let schedules: Vec<_> = h.iter().map(|e| e.2.clone()).collect();
    assert_eq!(schedules, after);
    assert!(h.iter().all(|e| e.3));
    s.undo().unwrap();
    let live: Vec<bool> = history(&s, c).iter().map(|e| e.3).collect();
    assert_eq!(live, [true, true, false]);
    assert_eq!(row(&mut s, c).phase, after[1].phase);
    assert_ne!(after[1].phase, Phase::New);
}

/// Reviews per day and the streak (the ReviewHeatmap, design system B.9),
/// at the user's day boundary (04:00 UTC by default).
#[test]
fn stats_count_reviews_per_day_and_the_streak() {
    let (mut s, clock) = new_store();
    s.create_deck(Some("me/h"), "H").unwrap();
    s.create_deck(Some("me/o"), "O").unwrap();
    for i in 0..6 {
        s.create_note(
            "me/h",
            basic(&format!("n{i}"), "q", "a"),
            &Default::default(),
        )
        .unwrap();
    }
    s.create_note("me/o", basic("x", "q", "a"), &Default::default())
        .unwrap();
    let today0 = s.today().unwrap().today;
    // Day 0 (12:00): two reviews, another deck's, and an undone one.
    answer(&mut s, "me/h:n0:", Grade::Good);
    answer(&mut s, "me/h:n1:", Grade::Good);
    answer(&mut s, "me/o:x:", Grade::Good);
    answer(&mut s, "me/h:n2:", Grade::Good);
    s.undo().unwrap();
    // Day 1: none. Day 2 (12:00), and 03:00 of the next calendar day,
    // before the 04:00 boundary: both day 2.
    clock.days(2);
    answer(&mut s, "me/h:n3:", Grade::Good);
    clock.set(T0 + 3 * DAY - 9 * 3_600_000);
    answer(&mut s, "me/h:n4:", Grade::Good);
    // Day 3, 12:00: nothing yet today, so the streak ends yesterday.
    clock.days(3);
    let st = s.stats(&deck_filter("me/h"), 7).unwrap();
    let days = &st.reviews_per_day;
    assert_eq!(days.len(), 365);
    assert_eq!(days.last().unwrap().day, today0 + 3);
    assert!(days.windows(2).all(|w| w[1].day == w[0].day + 1));
    let last4: Vec<(i32, u32)> = days[361..].iter().map(|d| (d.day, d.reviews)).collect();
    assert_eq!(
        last4,
        [
            (today0, 2),
            (today0 + 1, 0),
            (today0 + 2, 2),
            (today0 + 3, 0)
        ]
    );
    assert_eq!((st.streak_days, st.total_reviews), (1, 4));
    assert_eq!(s.stats(&all(), 7).unwrap().total_reviews, 5);
    // A review today extends it.
    answer(&mut s, "me/h:n5:", Grade::Good);
    let st = s.stats(&deck_filter("me/h"), 7).unwrap();
    assert_eq!(st.streak_days, 2);
    assert_eq!(st.reviews_per_day.last().unwrap().reviews, 1);
    // Two days without a review end it.
    clock.days(5);
    assert_eq!(s.stats(&deck_filter("me/h"), 7).unwrap().streak_days, 0);
}
