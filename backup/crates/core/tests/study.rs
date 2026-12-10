//! Study contracts through `Store`: answer and undo, card actions and their
//! effect on the queue, sibling burying (DECK §11), leeches, daily limits,
//! and the deck list counts.

mod common;

use common::*;
use inza_core::sched::{Due, DueDateSpec, Grade, LeechAction, Phase, RepositionSpec};
use inza_core::{SearchQuery, StateFilter, Store};

fn due_in(days: u32) -> DueDateSpec {
    DueDateSpec {
        min_days: days,
        max_days: days,
        reset_interval: false,
    }
}

/// A deck `id` with `basic` notes `n1..=count`; returns their card IDs.
fn deck_of(s: &mut Store, id: &str, count: usize) -> Vec<String> {
    s.create_deck(Some(id), id).unwrap();
    (1..=count)
        .map(|i| {
            let n = basic(&format!("n{i}"), &format!("q{i}"), &format!("a{i}"));
            s.create_note(id, n, &Default::default()).unwrap();
            format!("{id}:n{i}:")
        })
        .collect()
}

fn edit_preset(s: &mut Store, id: &str, f: impl FnOnce(&mut inza_core::sched::DeckPreset)) {
    let mut p = s.preset(id).unwrap();
    f(&mut p.preset);
    s.set_preset(&p).unwrap();
}

fn today(s: &mut Store) -> i32 {
    s.today().unwrap().today
}

#[test]
fn undo_of_an_answer_restores_the_previous_schedule_and_memory() {
    let (mut s, clock) = new_store();
    let c = deck_of(&mut s, "me/s", 1).remove(0);
    answer(&mut s, &c, Grade::Easy);
    let r = row(&mut s, &c);
    assert_eq!(r.phase, Phase::Review);
    let Due::Day { day } = r.due else {
        panic!("{:?}", r.due)
    };
    clock.days((day - today(&mut s)) as i64);

    let row_before = row(&mut s, &c);
    let preview_before = s.preview_answers(&c).unwrap();
    let memory_before = s.memory_state(&c, &[]).unwrap();
    let queue_before = s.queue(&all()).unwrap();
    assert_eq!(queue_before.counts.review, 1);

    let res = s.answer(&c, Grade::Again, 1_000, &all()).unwrap();
    assert_eq!(res.schedule.phase, Phase::Relearning);
    assert_eq!(res.schedule.lapses, 1);
    assert_ne!(s.memory_state(&c, &[]).unwrap(), memory_before);

    assert_eq!(s.undo().unwrap(), "Answer");
    assert_eq!(row(&mut s, &c), row_before);
    assert_eq!(s.preview_answers(&c).unwrap(), preview_before);
    assert_eq!(s.memory_state(&c, &[]).unwrap(), memory_before);
    assert_eq!(s.queue(&all()).unwrap(), queue_before);
    // The undone review stays in the history, not live.
    let h = history(&s, &c);
    assert_eq!(h.iter().map(|e| e.3).collect::<Vec<_>>(), [true, false]);
}

#[test]
fn suspend_and_bury_leave_the_queue_without_changing_the_schedule() {
    let (mut s, clock) = new_store();
    let c = deck_of(&mut s, "me/s", 3);
    let (c1, c2, c3) = (c[0].clone(), c[1].clone(), c[2].clone());

    s.suspend(std::slice::from_ref(&c1), true).unwrap();
    assert_eq!(queue_ids(&mut s, &all()), [c2.clone(), c3.clone()]);
    let suspended = s
        .search(&SearchQuery {
            state: Some(StateFilter::Suspended),
            ..Default::default()
        })
        .unwrap()
        .rows;
    assert_eq!(suspended.len(), 1);
    assert_eq!(suspended[0].card_id, c1);
    s.suspend(std::slice::from_ref(&c1), false).unwrap();
    assert_eq!(s.queue(&all()).unwrap().counts.new, 3);

    let before = row(&mut s, &c2);
    s.bury(std::slice::from_ref(&c2)).unwrap();
    assert_eq!(queue_ids(&mut s, &all()), [c1.clone(), c3.clone()]);
    let after = row(&mut s, &c2);
    assert!(after.buried);
    assert_eq!((after.phase, after.due), (before.phase, before.due));
    // Buried until the next day: back without an unbury.
    clock.days(1);
    assert_eq!(
        queue_ids(&mut s, &all()),
        [c1.clone(), c2.clone(), c3.clone()]
    );

    s.bury(std::slice::from_ref(&c3)).unwrap();
    assert!(!queue_ids(&mut s, &all()).contains(&c3));
    s.unbury(std::slice::from_ref(&c3)).unwrap();
    assert!(queue_ids(&mut s, &all()).contains(&c3));
}

#[test]
fn forget_set_due_and_reposition() {
    let (mut s, clock) = new_store();
    let c = deck_of(&mut s, "me/s", 3);
    let (c1, c2, c3) = (c[0].clone(), c[1].clone(), c[2].clone());
    let Due::New { position: p1 } = row(&mut s, &c1).due else {
        panic!()
    };

    // Forget: new again at its position; history and counts kept.
    answer(&mut s, &c1, Grade::Easy);
    assert_eq!(phase(&mut s, &c1), Phase::Review);
    s.forget(std::slice::from_ref(&c1), false).unwrap();
    let r = row(&mut s, &c1);
    assert_eq!(
        (r.phase, r.due, r.reps),
        (Phase::New, Due::New { position: p1 }, 1)
    );
    assert_eq!(history(&s, &c1).len(), 1);
    s.forget(std::slice::from_ref(&c1), true).unwrap();
    assert_eq!(row(&mut s, &c1).reps, 0);

    // Set due date: a review due in 3 days.
    let t = today(&mut s);
    s.set_due(std::slice::from_ref(&c2), due_in(3)).unwrap();
    let r = row(&mut s, &c2);
    assert_eq!(
        (r.phase, r.due, r.interval_days),
        (Phase::Review, Due::Day { day: t + 3 }, 3)
    );
    assert!(!queue_ids(&mut s, &all()).contains(&c2));

    // Reposition: c3 first, the others shift back.
    s.reposition(
        std::slice::from_ref(&c3),
        RepositionSpec {
            start: 0,
            step: 1,
            randomize: false,
            seed: 0,
            shift_existing: true,
        },
    )
    .unwrap();
    assert_eq!(queue_ids(&mut s, &all()), [c3.clone(), c1.clone()]);

    clock.days(3);
    let q = s.queue(&all()).unwrap();
    assert_eq!(q.counts.review, 1);
    assert!(queue_ids(&mut s, &all()).contains(&c2));
}

/// A deck with one note that has a forward and a reverse card.
fn siblings(s: &mut Store) -> (String, String) {
    s.create_deck(Some("me/sib"), "Siblings").unwrap();
    s.create_note(
        "me/sib",
        with_reverse("r", "front", "back"),
        &Default::default(),
    )
    .unwrap();
    ("me/sib:r:".into(), "me/sib:r:reverse".into())
}

#[test]
fn siblings_are_not_buried_by_default() {
    let (mut s, _clock) = new_store();
    let (fwd, rev) = siblings(&mut s);
    let p = s.preset("default").unwrap().preset;
    assert!(!p.bury_new && !p.bury_reviews && !p.bury_interday_learning);
    assert_eq!(s.queue(&all()).unwrap().counts.new, 2);
    answer(&mut s, &fwd, Grade::Good);
    assert!(queue_ids(&mut s, &all()).contains(&rev));
    assert_eq!(s.queue(&all()).unwrap().counts.new, 1);
}

#[test]
fn bury_new_siblings_waits_until_the_next_day_and_keeps_the_schedule() {
    let (mut s, clock) = new_store();
    let (fwd, rev) = siblings(&mut s);
    edit_preset(&mut s, "default", |p| p.bury_new = true);
    let rev_before = row(&mut s, &rev);
    // One new card of the note per day.
    assert_eq!(queue_ids(&mut s, &all()), [fwd.as_str()]);
    answer(&mut s, &fwd, Grade::Easy);
    assert!(!queue_ids(&mut s, &all()).contains(&rev));
    assert_eq!(s.queue(&all()).unwrap().counts.new, 0);
    clock.days(1);
    assert_eq!(queue_ids(&mut s, &all()), [rev.as_str()]);
    let r = row(&mut s, &rev);
    assert_eq!((r.phase, r.due), (rev_before.phase, rev_before.due));
}

#[test]
fn intraday_learning_siblings_are_never_buried() {
    let (mut s, _clock) = new_store();
    let (fwd, rev) = siblings(&mut s);
    answer(&mut s, &fwd, Grade::Again);
    answer(&mut s, &rev, Grade::Again);
    edit_preset(&mut s, "default", |p| {
        p.bury_new = true;
        p.bury_reviews = true;
        p.bury_interday_learning = true;
    });
    answer(&mut s, &fwd, Grade::Again);
    let q = s.queue(&all()).unwrap();
    let learning: Vec<&str> = q.learning.iter().map(|e| e.card_id.as_str()).collect();
    assert!(learning.contains(&rev.as_str()), "{q:#?}");
    assert!(learning.contains(&fwd.as_str()), "{q:#?}");
}

#[test]
fn bury_review_siblings() {
    for on in [false, true] {
        let (mut s, clock) = new_store();
        let (fwd, rev) = siblings(&mut s);
        // Burying new siblings does not bury reviews.
        edit_preset(&mut s, "default", |p| {
            p.bury_new = true;
            p.bury_reviews = on;
        });
        s.set_due(&[fwd.clone(), rev.clone()], due_in(0)).unwrap();
        let t = today(&mut s);
        let expect = if on { 1 } else { 2 };
        assert_eq!(
            s.queue(&all()).unwrap().counts.review,
            expect,
            "bury_reviews={on}"
        );
        let first = s.next_card(&all()).unwrap().unwrap().card_id;
        answer(&mut s, &first, Grade::Good);
        let other = if first == fwd { &rev } else { &fwd };
        assert_eq!(
            queue_ids(&mut s, &all()).contains(other),
            !on,
            "bury_reviews={on}"
        );
        // Burying never changes the schedule: still due today, so it is
        // overdue the next day.
        assert_eq!(row(&mut s, other).due, Due::Day { day: t });
        clock.days(1);
        assert!(queue_ids(&mut s, &all()).contains(other));
    }
}

#[test]
fn bury_interday_learning_siblings() {
    for on in [false, true] {
        let (mut s, clock) = new_store();
        let (fwd, rev) = siblings(&mut s);
        // One learning step of two days: interday learning.
        edit_preset(&mut s, "default", |p| {
            p.learning_steps_mins = vec![2.0 * 1440.0];
            p.bury_interday_learning = on;
        });
        answer(&mut s, &fwd, Grade::Again);
        answer(&mut s, &rev, Grade::Again);
        let r = row(&mut s, &rev);
        assert_eq!(r.phase, Phase::Learning);
        assert!(matches!(r.due, Due::Day { .. }), "{:?}", r.due);
        clock.days(2);
        let expect = if on { 1 } else { 2 };
        assert_eq!(
            s.queue(&all()).unwrap().counts.learning,
            expect,
            "bury_interday={on}"
        );
    }
}

#[test]
fn leeches_are_tagged_and_optionally_suspended() {
    let (mut s, _clock) = new_store();
    let c = deck_of(&mut s, "me/s", 2);
    edit_preset(&mut s, "default", |p| {
        p.leech_threshold = 1;
        p.leech_action = LeechAction::Suspend;
    });
    s.set_due(&c, due_in(0)).unwrap();

    let res = s.answer(&c[0], Grade::Again, 1_000, &all()).unwrap();
    assert!(res.leeched && res.suspended);
    assert!(s.card(&c[0]).unwrap().suspended);
    assert!(
        s.note("me/s:n1")
            .unwrap()
            .note
            .tags
            .contains(&"leech".to_string())
    );
    assert!(!queue_ids(&mut s, &all()).contains(&c[0]));
    // Undo takes back the tag and the suspension with the review.
    s.undo().unwrap();
    assert!(!s.card(&c[0]).unwrap().suspended);
    assert!(s.note("me/s:n1").unwrap().note.tags.is_empty());
    assert_eq!(phase(&mut s, &c[0]), Phase::Review);

    edit_preset(&mut s, "default", |p| p.leech_action = LeechAction::Tag);
    let res = s.answer(&c[1], Grade::Again, 1_000, &all()).unwrap();
    assert!(res.leeched && !res.suspended);
    assert!(!s.card(&c[1]).unwrap().suspended);
    assert_eq!(s.note("me/s:n2").unwrap().note.tags, ["leech".to_string()]);
}

#[test]
fn daily_new_limits_per_deck_and_per_user() {
    let (mut s, clock) = new_store();
    let a = deck_of(&mut s, "me/a", 4);
    deck_of(&mut s, "me/b", 4);
    edit_preset(&mut s, "default", |p| p.new_per_day = 2);
    assert_eq!(s.queue(&deck_filter("me/a")).unwrap().counts.new, 2);
    answer(&mut s, &a[0], Grade::Good);
    // Today's new cards count against the limit.
    assert_eq!(s.queue(&deck_filter("me/a")).unwrap().counts.new, 1);
    s.undo().unwrap();
    assert_eq!(s.queue(&deck_filter("me/a")).unwrap().counts.new, 2);
    answer(&mut s, &a[0], Grade::Good);

    // A user limit of 3 over all decks, 1 already studied.
    let mut u = s.user_settings().unwrap();
    u.settings.new_per_day = Some(3);
    s.set_user_settings(&u).unwrap();
    assert_eq!(s.queue(&all()).unwrap().counts.new, 2);
    assert_eq!(s.queue(&deck_filter("me/a")).unwrap().counts.new, 1);
    assert_eq!(s.queue(&deck_filter("me/b")).unwrap().counts.new, 2);

    clock.days(1);
    assert_eq!(s.queue(&deck_filter("me/a")).unwrap().counts.new, 2);
    assert_eq!(s.queue(&all()).unwrap().counts.new, 3);
}

#[test]
fn deck_counts_equal_the_queue_of_each_deck() {
    let (mut s, _clock) = new_store();
    // A: default options, one card answered today, one sibling pair.
    let a = deck_of(&mut s, "me/a", 3);
    s.create_note("me/a", with_reverse("r", "f", "b"), &Default::default())
        .unwrap();
    answer(&mut s, &a[0], Grade::Good);
    // B: its own preset with small limits and new-sibling burying.
    let b = deck_of(&mut s, "me/b", 4);
    s.create_note("me/b", with_reverse("r", "f", "b"), &Default::default())
        .unwrap();
    let mut small = s.preset("small").unwrap();
    small.preset.new_per_day = 1;
    small.preset.reviews_per_day = 1;
    small.preset.bury_new = true;
    s.set_preset(&small).unwrap();
    s.edit_deck(
        "me/b",
        &inza_core::DeckEdit {
            preset: Some("small".into()),
            ..Default::default()
        },
    )
    .unwrap();
    s.set_due(&b[..2], due_in(0)).unwrap();
    // C: suspended, buried, and a review.
    let c = deck_of(&mut s, "me/c", 4);
    s.suspend(&c[..1], true).unwrap();
    s.bury(&c[1..2]).unwrap();
    s.set_due(&c[2..3], due_in(0)).unwrap();
    // D: archived.
    deck_of(&mut s, "me/d", 2);
    s.archive_deck("me/d").unwrap();
    // A user limit that the decks share.
    let mut u = s.user_settings().unwrap();
    u.settings.new_per_day = Some(4);
    s.set_user_settings(&u).unwrap();

    let counts = s.deck_counts().unwrap();
    let ids: Vec<&str> = counts.iter().map(|d| d.deck_id.as_str()).collect();
    assert_eq!(ids, ["me/a", "me/b", "me/c"]);
    for d in &counts {
        assert_eq!(
            d.counts,
            s.queue(&deck_filter(&d.deck_id)).unwrap().counts,
            "{}",
            d.deck_id
        );
    }
    // B: one review fills the review limit, which caps new cards too
    // (`new_cards_ignore_review_limit` is off, as in Anki).
    let b_counts = counts[1].counts;
    assert_eq!((b_counts.new, b_counts.review), (0, 1));
    let c_counts = counts[2].counts;
    assert_eq!((c_counts.new, c_counts.review), (1, 1));
    // The JSON surface returns the same.
    let j = inza_core::api::call(&mut s, "deck_counts", &serde_json::json!({})).unwrap();
    assert_eq!(j, serde_json::to_value(&counts).unwrap());
}

/// A `schedule_set` must hold a valid schedule (`Schedule::validate`); the
/// server rejects one that does not, and the card keeps its schedule. A
/// review is never rejected (SYNC §7), even with an invalid schedule.
#[test]
fn invalid_schedule_set_is_rejected_but_a_review_is_not() {
    use inza_core::codec;
    use inza_core::sched::Schedule;
    use inza_core::sync::event::{Body, Kind, ScheduleOp};
    use inza_core::sync::types::RecordId;

    let (mut s, _clock) = new_store();
    s.create_deck(Some("me/v"), "V").unwrap();
    s.create_note("me/v", basic("a", "a", "x"), &Default::default())
        .unwrap();
    let mut srv = server();
    sync(&mut s, &mut srv, T0);
    let card = "me/v:a:";
    let before = row(&mut s, card).due;
    // A review card due as new: invalid.
    let mut bad = Schedule::new(0);
    bad.phase = Phase::Review;
    bad.interval_days = 3;
    let state = codec::encode_schedule(&bad);
    // The store refuses it locally; send it as another client could.
    s.device_mut().config_mut().check_commits = false;
    s.device_mut()
        .commit(
            vec![Body::ScheduleSet {
                card: RecordId::from(card),
                op: ScheduleOp::SetDueDate,
                state: state.clone(),
            }],
            false,
        )
        .unwrap();
    let mut t = inza_core::sync::sim::DirectTransport {
        server: &mut srv,
        account: inza_core::sync::types::AccountId("acct".into()),
        now: T0,
    };
    assert!(s.sync(&mut t).unwrap().done);
    let rejected = s.device().rejections().unwrap();
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert_eq!(rejected[0].kind, Kind::ScheduleSet as u16, "{rejected:?}");
    assert_eq!(row(&mut s, card).due, before);

    s.device_mut()
        .commit(
            vec![Body::Review {
                card: RecordId::from(card),
                grade: 3,
                duration_ms: 0,
                state_before: codec::encode_schedule(&Schedule::new(0)),
                state_after: state,
            }],
            false,
        )
        .unwrap();
    assert!(s.sync(&mut t).unwrap().done);
    assert_eq!(
        s.device().rejections().unwrap().len(),
        1,
        "the review stays"
    );
    assert!(
        queue_ids(&mut s, &all()).contains(&card.to_string()),
        "the card is still studied"
    );
}

/// An answer and the sync that confirms it write few pages, in a database
/// opened as the web opens it (exclusive lock, WAL): each page is a write
/// to OPFS. 8 and 10 pages when this test was written, 9 and 10 with the
/// queue table (`core_queue`: the answer writes the card's row there too);
/// a rollback journal, `AUTOINCREMENT` on the undo log, a change log in the
/// file, or a local view rebuild that copies unchanged rows each add pages.
#[test]
fn an_answer_and_its_sync_write_few_pages() {
    let dir = std::env::temp_dir().join(format!("inza-pages-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let conn = rusqlite::Connection::open(dir.join("inza.db")).unwrap();
    conn.pragma_update(None, "locking_mode", "EXCLUSIVE")
        .unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    // No checkpoint: the WAL grows by one frame per page written.
    conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(T0));
    let mut s = Store::open(conn, inza_core::sync::sim::TestEnv::new(clock.clone(), 7)).unwrap();
    let notes: String = (0..500)
        .map(|i| format!("  - {{id: n{i}, type: prompt_response, tags: [t{}], prompt: 'Question {i}', answer: 'Answer {i}'}}\n", i % 7))
        .collect();
    import(&mut s, &package("w/d", "D", &notes), &Default::default());
    let mut server = server();
    let wal = dir.join("inza.db-wal");
    let frames = || std::fs::metadata(&wal).unwrap().len() / (4096 + 24);
    let mut pages = Vec::new();
    for i in 0..11 {
        let now = T0 + i * 1_000;
        clock.store(now, std::sync::atomic::Ordering::Relaxed);
        sync(&mut s, &mut server, now);
        let card = s.next_card(&all()).unwrap().unwrap().card_id;
        let f0 = frames();
        answer(&mut s, &card, Grade::Good);
        let f1 = frames();
        sync(&mut s, &mut server, now);
        pages.push((f1 - f0, frames() - f1));
    }
    // The median: now and then a page splits.
    let median = |f: fn(&(u64, u64)) -> u64| {
        let mut v: Vec<u64> = pages.iter().map(f).collect();
        v.sort();
        v[v.len() / 2]
    };
    assert!(median(|p| p.0) <= 9 && median(|p| p.1) <= 10, "{pages:?}");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two programs on one database file (an app window and a CLI run).
/// `undo_own` takes back only the caller's own last change, and refuses
/// when the other program changed the store after it. `undo` keeps taking
/// back the newest change, whoever made it.
#[test]
fn undo_own_takes_back_only_the_callers_change() {
    let dir = std::env::temp_dir().join(format!("inza-undo-own-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("inza.db");
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(T0));
    let open = || {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        Store::open(conn, inza_core::sync::sim::TestEnv::new(clock.clone(), 1)).unwrap()
    };
    let mut app = open();
    let mut cli = open();
    let all = inza_core::StudyFilter::default();
    app.create_deck(Some("me/u"), "U").unwrap();
    for id in ["a", "b", "c"] {
        app.create_note("me/u", basic(id, id, "x"), &Default::default())
            .unwrap();
    }
    let new = |s: &mut Store| s.queue(&all).unwrap().counts.new;
    app.answer("me/u:a:", Grade::Good, 1_000, &all).unwrap();
    assert_eq!(app.own_undo_label().unwrap().as_deref(), Some("Answer"));
    // A fresh connection has nothing of its own to undo.
    assert!(matches!(
        cli.undo_own(),
        Err(inza_core::Error::NothingToUndo)
    ));
    assert_eq!(cli.own_undo_label().unwrap(), None);

    cli.suspend(&["me/u:b:".to_string()], true).unwrap();
    assert_eq!(new(&mut app), 1);
    // The app's answer is no longer the newest change: nothing is undone.
    assert!(matches!(app.undo_own(), Err(inza_core::Error::UndoBlocked)));
    assert_eq!(app.own_undo_label().unwrap(), None);
    assert_eq!(new(&mut app), 1);
    assert!(app.card("me/u:b:").unwrap().suspended);
    // The CLI's suspend is its own newest change.
    assert_eq!(cli.own_undo_label().unwrap().as_deref(), Some("Suspend"));
    assert_eq!(cli.undo_own().unwrap(), "Suspend");
    assert!(!app.card("me/u:b:").unwrap().suspended);
    // The CLI changed the store after the app's answer (the undo is a
    // change too), so the answer stays the app's to keep.
    assert!(matches!(app.undo_own(), Err(inza_core::Error::UndoBlocked)));

    // A new change of the app is its own again, and only that one.
    app.answer("me/u:c:", Grade::Good, 1_000, &all).unwrap();
    assert_eq!(new(&mut app), 1);
    assert_eq!(app.undo_own().unwrap(), "Answer");
    assert_eq!(new(&mut app), 2);
    assert!(matches!(
        app.undo_own(),
        Err(inza_core::Error::NothingToUndo)
    ));

    // The old API still undoes the newest undoable change of the database.
    cli.suspend(&["me/u:b:".to_string()], true).unwrap();
    assert_eq!(app.undo().unwrap(), "Suspend");
    assert!(!cli.card("me/u:b:").unwrap().suspended);
    drop((app, cli));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An import and a review history delete cannot be undone: undo stops at
/// them and never takes back an older change over them.
#[test]
fn undo_stops_at_an_import_and_a_history_delete() {
    let (mut s, _clock) = new_store();
    s.create_deck(Some("me/u"), "U").unwrap();
    s.create_note("me/u", basic("a", "a", "x"), &Default::default())
        .unwrap();
    import(
        &mut s,
        &package(
            "me/p",
            "P",
            "  - {id: n, type: prompt_response, prompt: P, answer: A}\n",
        ),
        &Default::default(),
    );
    assert_eq!(s.undo_label().unwrap(), None);
    assert_eq!(s.own_undo_label().unwrap(), None);
    let e = s.undo().unwrap_err().to_string();
    assert!(
        e.contains("Import") && e.contains("cannot be undone"),
        "{e}"
    );
    assert!(s.undo_own().is_err());
    // The note added before the import stays.
    assert!(s.note("me/u:a").is_ok());

    // A change after it undoes as usual, then undo stops again.
    s.create_note("me/u", basic("b", "b", "x"), &Default::default())
        .unwrap();
    assert!(s.undo().is_ok());
    assert!(s.undo().is_err());
    assert!(s.note("me/u:a").is_ok());

    answer(&mut s, "me/p:n:", Grade::Good);
    s.delete_review_history(&["me/p:n:".to_string()]).unwrap();
    let e = s.undo().unwrap_err().to_string();
    assert!(e.contains("Delete review history"), "{e}");
}

/// A database from before the queue table (`core_queue`) gets it, filled
/// from the local view, when it is opened; the queue is the same.
#[test]
fn a_database_from_before_the_queue_table_gets_it_on_open() {
    let dir = std::env::temp_dir().join(format!("inza-queue-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("inza.db");
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(T0));
    let open = || {
        let conn = rusqlite::Connection::open(&path).unwrap();
        Store::open(conn, inza_core::sync::sim::TestEnv::new(clock.clone(), 7)).unwrap()
    };
    let mut s = open();
    let cards = deck_of(&mut s, "q/d", 6);
    answer(&mut s, &cards[0], Grade::Good);
    s.suspend(&cards[1..2], true).unwrap();
    s.bury(&cards[2..3]).unwrap();
    s.reposition(
        &cards[3..4],
        RepositionSpec {
            start: 0,
            step: 1,
            randomize: false,
            seed: 0,
            shift_existing: true,
        },
    )
    .unwrap();
    let before = s.queue(&all()).unwrap();
    let rows = s.search(&SearchQuery::default()).unwrap().rows;
    drop(s);
    // The schema before: no table, no triggers.
    let conn = rusqlite::Connection::open(&path).unwrap();
    let triggers: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type='trigger' AND name LIKE 'core_queue%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!triggers.is_empty());
    for t in &triggers {
        conn.execute_batch(&format!("DROP TRIGGER {t}")).unwrap();
    }
    conn.execute_batch("DROP TABLE core_queue").unwrap();
    drop(conn);
    let mut s = open();
    assert_eq!(s.check_study_index().unwrap(), None);
    assert_eq!(s.queue(&all()).unwrap(), before);
    assert_eq!(s.search(&SearchQuery::default()).unwrap().rows, rows);
    // And the triggers keep it after the open.
    s.suspend(&cards[1..2], false).unwrap();
    answer(&mut s, &cards[4], Grade::Again);
    assert_eq!(s.check_study_index().unwrap(), None);
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}
