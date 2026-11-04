//! Two devices and the in-memory sync server with the core hooks: both edit
//! and review offline, sync, and converge (SYNC_DESIGN §6, §7, §14).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use inza_core::browse::FieldChoice;
use inza_core::deck;
use inza_core::import;
use inza_core::sched::Grade;
use inza_core::sync::server::{MemServerStore, Server, ServerConfig};
use inza_core::sync::sim::{DirectTransport, TestEnv};
use inza_core::sync::types::{AccountId, Epoch};
use inza_core::{ImportChoices, Store, StudyFilter, core_hooks, schema};

const T0: i64 = 1_767_268_800_000;

fn sync(s: &mut Store, server: &mut Server<MemServerStore>, now: i64) {
    let mut t = DirectTransport {
        server,
        account: AccountId("acct".into()),
        now,
    };
    let rep = s.sync(&mut t).unwrap();
    assert!(rep.done, "{rep:?}");
}

fn prompt_response(n: &deck::Note) -> &deck::PromptResponse {
    match &n.body {
        deck::NoteBody::PromptResponse(p) => p,
        _ => panic!("not prompt_response"),
    }
}

/// Phase and due of a card, from the browser (archived cards included).
fn card_schedule(s: &mut Store, card: &str) -> (inza_core::sched::Phase, inza_core::sched::Due) {
    let r = s
        .search(&inza_core::SearchQuery {
            include_archived: true,
            ..Default::default()
        })
        .unwrap()
        .rows
        .into_iter()
        .find(|r| r.card_id == card)
        .unwrap_or_else(|| panic!("no card {card}"));
    (r.phase, r.due)
}

fn kaishi() -> deck::Files {
    deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
        .unwrap()
}

fn new_server() -> Server<MemServerStore> {
    Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    )
}

fn set_answer(s: &mut Store, key: &str, html: &str) {
    let mut n = s.note(key).unwrap().note;
    if let deck::NoteBody::PromptResponse(p) = &mut n.body {
        p.answer = vec![deck::Part::html(html)];
    }
    s.edit_note(key, n, &Default::default(), &Default::default())
        .unwrap();
}

#[test]
fn two_devices_edit_review_and_converge() {
    let clock = Arc::new(AtomicI64::new(T0));
    let mut server = Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    );
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();

    // A imports the deck (one group) and syncs; B gets it.
    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    let p = import::prepare(&files).unwrap();
    a.apply_import(&p, &ImportChoices::default()).unwrap();
    sync(&mut a, &mut server, T0);
    sync(&mut b, &mut server, T0);
    assert!(
        a.device().rejections().unwrap().is_empty(),
        "{:?}",
        a.device().rejections()
    );
    assert_eq!(b.deck_notes("example/kaishi", false).unwrap().len(), 6);
    // B has the records but not the blobs yet (downloaded on demand).
    let blobs: std::collections::BTreeSet<&String> = p.assets.values().map(|a| &a.sha256).collect();
    assert_eq!(b.missing_media().unwrap().len(), blobs.len());
    assert!(a.missing_media().unwrap().is_empty());

    // Offline: both review the same card; A edits the prompt, B the answer
    // of another note (different fields merge); both edit the oxygen answer
    // (a conflict); tags change on both sides (sets never conflict).
    let all = StudyFilter::default();
    clock.store(T0 + 60_000, Ordering::Relaxed);
    a.answer("example/kaishi:oxygen:", Grade::Good, 2_000, &all)
        .unwrap();
    clock.store(T0 + 120_000, Ordering::Relaxed);
    let b_review = b
        .answer("example/kaishi:oxygen:", Grade::Again, 2_000, &all)
        .unwrap()
        .schedule;
    let mut de = a.note("example/kaishi:de-tisch").unwrap().note;
    if let deck::NoteBody::PromptResponse(p) = &mut de.body {
        p.prompt = vec![deck::Part::html("the table")];
    }
    a.edit_note(
        "example/kaishi:de-tisch",
        de,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    set_answer(&mut b, "example/kaishi:de-tisch", "der Tisch (m.)");
    set_answer(&mut a, "example/kaishi:oxygen", "O from A");
    set_answer(&mut b, "example/kaishi:oxygen", "O from B");
    a.change_tags(&["example/kaishi:oxygen".into()], &["chem".into()], &[])
        .unwrap();
    b.change_tags(&["example/kaishi:oxygen".into()], &["element".into()], &[])
        .unwrap();

    let now = T0 + 180_000;
    sync(&mut a, &mut server, now);
    sync(&mut b, &mut server, now);
    sync(&mut a, &mut server, now);

    // Converged: equal confirmed digests, local views equal confirmed state.
    assert_eq!(
        a.device().confirmed_digest().unwrap(),
        b.device().confirmed_digest().unwrap()
    );
    assert_eq!(a.device().check_local_view().unwrap(), None);
    assert_eq!(b.device().check_local_view().unwrap(), None);
    for s in [&a, &b] {
        let de = s.note("example/kaishi:de-tisch").unwrap().note;
        let p = prompt_response(&de);
        assert_eq!(p.prompt[0].html.as_deref(), Some("the table"));
        assert_eq!(p.answer[0].html.as_deref(), Some("der Tisch (m.)"));
        let ox = s.note("example/kaishi:oxygen").unwrap().note;
        // First push wins on the server: A synced first.
        assert_eq!(
            prompt_response(&ox).answer[0].html.as_deref(),
            Some("O from A")
        );
        assert_eq!(ox.tags, vec!["chem".to_string(), "element".to_string()]);
        // Both reviews are kept; the schedule is from the later one (B's Again).
        let h = s.card_history("example/kaishi:oxygen:").unwrap();
        assert_eq!(h.len(), 2);
        assert!(h.iter().all(|r| r.3));
    }
    for s in [&mut a, &mut b] {
        assert_eq!(
            card_schedule(s, "example/kaishi:oxygen:"),
            (b_review.phase, b_review.due)
        );
    }
    let ca = a.conflicts(true).unwrap();
    let cb = b.conflicts(true).unwrap();
    assert_eq!(ca, cb);
    assert_eq!(ca.len(), 1, "{ca:#?}");
    assert_eq!(ca[0].record_id, "example/kaishi:oxygen");
    let answer_field = ca[0]
        .fields
        .iter()
        .find(|f| f.name == "answer")
        .expect("answer conflict");
    assert!(answer_field.proposed.to_string().contains("O from B"));
    // FSRS memory: replayed from both devices' reviews, the same on both;
    // a replay with explicit parameters goes through the same days.
    let card = "example/kaishi:oxygen:";
    let ma = a.memory_state(card, &[]).unwrap().expect("memory state");
    assert_eq!(Some(ma), b.memory_state(card, &[]).unwrap());
    let explicit = a
        .memory_state(card, &inza_core::sched::default_parameters())
        .unwrap()
        .unwrap();
    assert!((explicit.stability - ma.stability).abs() < 1e-4);
    let qa = a.queue(&all).unwrap();
    let qb = b.queue(&all).unwrap();
    assert_eq!(qa, qb);

    // B resolves the conflict with its own version; both converge on it.
    let choices = [(answer_field.field_id, FieldChoice::Proposed)].into();
    b.resolve_conflict(&ca[0].id, &choices, false).unwrap();
    sync(&mut b, &mut server, now + 1);
    sync(&mut a, &mut server, now + 1);
    for s in [&a, &b] {
        assert!(s.conflicts(true).unwrap().is_empty());
        let ox = s.note("example/kaishi:oxygen").unwrap().note;
        assert_eq!(
            prompt_response(&ox).answer[0].html.as_deref(),
            Some("O from B")
        );
    }
    assert_eq!(
        a.device().confirmed_digest().unwrap(),
        b.device().confirmed_digest().unwrap()
    );

    // An invalid note edit: the device refuses to commit it. A device that
    // sends it anyway (an old or broken build) gets it rejected by the
    // server's core validator, and every device sees it in its issues list.
    let k = inza_core::sync::types::RecordKey::new(schema::NOTE, "example/kaishi:oxygen");
    let bad = vec![deck::Part::html(r#"<img src="x">"#)];
    let body = a
        .device()
        .edit_body(
            &k,
            vec![(schema::note::ANSWER, inza_core::codec::enc(&bad))],
        )
        .unwrap();
    let refused = a.device_mut().commit(vec![body.clone()], false);
    assert!(matches!(refused, Err(inza_core::sync::Error::Rejected(_))));
    a.device_mut().config_mut().check_commits = false;
    a.device_mut().commit(vec![body], false).unwrap();
    a.device_mut().config_mut().check_commits = true;
    sync(&mut a, &mut server, now + 2);
    sync(&mut b, &mut server, now + 2);
    assert_eq!(a.device().rejections().unwrap().len(), 1);
    assert_eq!(b.device().rejections().unwrap().len(), 1);
    // The issues list gives the reason and the lost value (§9.5).
    let issues = inza_core::api::call(&mut a, "issues", &serde_json::json!({})).unwrap();
    let r = &issues["rejected"][0];
    assert!(!r["reason"].as_str().unwrap().is_empty());
    assert_eq!(r["lost"]["record_type"], "note");
    assert_eq!(r["lost"]["record_id"], "example/kaishi:oxygen");
    assert_eq!(r["lost"]["fields"][0]["name"], "answer");
    assert_eq!(
        r["lost"]["fields"][0]["value"],
        serde_json::json!([{"html": r#"<img src="x">"#}])
    );
    let ox = a.note("example/kaishi:oxygen").unwrap().note;
    assert_eq!(
        prompt_response(&ox).answer[0].html.as_deref(),
        Some("O from B")
    );
    assert_eq!(
        a.device().confirmed_digest().unwrap(),
        b.device().confirmed_digest().unwrap()
    );
}

/// A re-import that removes an unanswered card deletes it with the card's
/// real base version, and an undone edit followed by an undone create
/// deletes cleanly: neither may become a "deleted after an edit" conflict.
#[test]
fn removal_and_undo_make_no_false_conflicts() {
    let clock = Arc::new(AtomicI64::new(T0));
    let mut server = Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    );
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi");
    let files = deck::load_dir(&dir).unwrap();

    // Import and remove a note before the first sync, then once more after it.
    for synced_first in [false, true] {
        let mut a2 =
            Store::open_in_memory(TestEnv::new(clock.clone(), 10 + synced_first as u64)).unwrap();
        let s = if synced_first { &mut a } else { &mut a2 };
        s.apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
            .unwrap();
        if synced_first {
            sync(s, &mut server, T0);
        }
        let mut pkg = deck::read_package(&files).unwrap();
        for f in &mut pkg.note_files {
            f.notes.retain(|n| n.id != "rust-borrow-scope");
        }
        let smaller = deck::write_package(&pkg, &Default::default());
        let choices = ImportChoices {
            missing: [(
                "rust-borrow-scope".to_string(),
                import::MissingChoice::Remove,
            )]
            .into(),
            ..Default::default()
        };
        s.apply_import(&import::prepare(&smaller).unwrap(), &choices)
            .unwrap();
        // Each store is its own account here so the two runs do not interact.
        let mut own = Server::new(
            MemServerStore::new(schema::CARD, Epoch([2; 16])),
            core_hooks(),
            ServerConfig::default(),
        );
        let srv = if synced_first { &mut server } else { &mut own };
        sync(s, srv, T0 + 1_000);
        assert!(
            s.conflicts(true).unwrap().is_empty(),
            "synced_first={synced_first}: {:?}",
            s.conflicts(true).unwrap()
        );
        assert!(s.device().rejections().unwrap().is_empty());
    }

    // Create a note, edit it, then undo both: the second undo deletes it.
    let mut n = a.note("example/kaishi:oxygen").unwrap().note;
    n.id = String::new();
    let key = a
        .create_note("example/kaishi", n, &Default::default())
        .unwrap();
    sync(&mut a, &mut server, T0 + 2_000);
    set_answer(&mut a, &key, "edited");
    a.undo().unwrap();
    a.undo().unwrap();
    sync(&mut a, &mut server, T0 + 3_000);
    assert!(
        a.conflicts(true).unwrap().is_empty(),
        "{:?}",
        a.conflicts(true).unwrap()
    );
    assert!(a.device().rejections().unwrap().is_empty());
}

/// SYNC §6.3: a note deleted on one device and edited on the other. Restore
/// brings the note back with its cards (the answered one from the archive,
/// the unanswered one from its tombstone), so it can be studied again. A
/// delete with a stale base is a conflict too: "keep deleted" deletes the
/// note and its cards, "restore" leaves the note with all its cards.
#[test]
fn resolved_delete_conflicts_leave_the_note_and_its_cards_consistent() {
    let key = "example/kaishi:kaishi-0002-私";
    let forward = "example/kaishi:kaishi-0002-私:";
    let reverse = "example/kaishi:kaishi-0002-私:reverse";
    let all = StudyFilter::default();
    let cards = |s: &mut Store| {
        let mut ids: Vec<String> = s
            .search(&inza_core::SearchQuery::default())
            .unwrap()
            .rows
            .into_iter()
            .filter(|r| r.note_key == key)
            .map(|r| r.card_id)
            .collect();
        ids.sort();
        ids
    };
    // (the delete is stale, restore)
    for (stale, restore) in [(false, true), (false, false), (true, false), (true, true)] {
        let clock = Arc::new(AtomicI64::new(T0));
        let mut server = Server::new(
            MemServerStore::new(schema::CARD, Epoch([1; 16])),
            core_hooks(),
            ServerConfig::default(),
        );
        let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
        let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();
        let files = deck::load_dir(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"),
        )
        .unwrap();
        a.apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
            .unwrap();
        a.answer(forward, Grade::Good, 1_000, &all).unwrap();
        sync(&mut a, &mut server, T0);
        sync(&mut b, &mut server, T0);
        if stale {
            set_answer(&mut b, key, "edited on B");
            sync(&mut b, &mut server, T0 + 1);
            a.delete_note(key).unwrap();
        } else {
            a.delete_note(key).unwrap();
            sync(&mut a, &mut server, T0 + 1);
            set_answer(&mut b, key, "edited on B");
            sync(&mut b, &mut server, T0 + 1);
        }
        sync(&mut a, &mut server, T0 + 2);
        sync(&mut b, &mut server, T0 + 2);
        let c = b.conflicts(true).unwrap();
        assert_eq!(c.len(), 1, "{c:?}");
        let kind = if stale {
            "stale_delete"
        } else {
            "edit_on_deleted"
        };
        assert_eq!(c[0].kind, kind);
        let choices = c[0]
            .fields
            .iter()
            .map(|f| (f.field_id, FieldChoice::Proposed))
            .collect();
        b.resolve_conflict(&c[0].id, &choices, restore).unwrap();
        sync(&mut b, &mut server, T0 + 3);
        sync(&mut a, &mut server, T0 + 3);
        let case = format!("stale={stale} restore={restore}");
        for s in [&mut a, &mut b] {
            assert!(s.conflicts(true).unwrap().is_empty(), "{case}");
            assert!(s.device().rejections().unwrap().is_empty(), "{case}");
            let note = s.note(key).unwrap();
            if restore {
                assert_eq!(note.status, inza_core::RecordStatus::Live, "{case}");
                let a = &prompt_response(&note.note).answer[0];
                assert_eq!(a.html.as_deref(), Some("edited on B"), "{case}");
                assert_eq!(cards(s), [forward, reverse], "{case}");
                let q = s.queue(&all).unwrap();
                assert!(q.main.iter().any(|e| e.card_id == reverse), "{case}");
                // The answered card kept its history.
                assert_eq!(s.card_history(forward).unwrap().len(), 1, "{case}");
            } else {
                assert_eq!(note.status, inza_core::RecordStatus::Deleted, "{case}");
                assert!(cards(s).is_empty(), "{case} {:?}", cards(s));
            }
        }
        assert_eq!(
            a.device().confirmed_digest().unwrap(),
            b.device().confirmed_digest().unwrap()
        );
    }
}

/// DECK §11: deleting a deck deletes its notes, but a re-import or a
/// restore of the deck brings back every note that the deck delete
/// removed, with its cards and their history. A note that the learner
/// deleted before stays deleted unless restored. The deck delete syncs as
/// one group without conflicts with itself.
#[test]
fn a_deleted_deck_comes_back_with_its_notes_on_reimport_or_restore() {
    let deck_id = "example/kaishi";
    let answered = "example/kaishi:oxygen:";
    let gone = "example/kaishi:de-tisch";
    let all = StudyFilter::default();
    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    // How the deck comes back: an import with the default target, an
    // import that names the deleted deck, or restore_deck.
    for how in ["auto", "update", "restore"] {
        let clock = Arc::new(AtomicI64::new(T0));
        let mut server = Server::new(
            MemServerStore::new(schema::CARD, Epoch([1; 16])),
            core_hooks(),
            ServerConfig::default(),
        );
        let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
        let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();
        a.apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
            .unwrap();
        a.answer(answered, Grade::Good, 1_000, &all).unwrap();
        a.delete_note(gone).unwrap();
        sync(&mut a, &mut server, T0);
        sync(&mut b, &mut server, T0);
        let cards_before = b.search(&Default::default()).unwrap().rows.len();

        a.delete_deck(deck_id).unwrap();
        sync(&mut a, &mut server, T0 + 1);
        sync(&mut b, &mut server, T0 + 1);
        for s in [&a, &b] {
            assert!(s.decks().unwrap().is_empty(), "{how}");
            assert!(s.conflicts(true).unwrap().is_empty(), "{how}");
        }

        match how {
            "restore" => b.restore_deck(deck_id).unwrap(),
            _ => {
                let target = if how == "auto" {
                    import::DeckTarget::Auto
                } else {
                    import::DeckTarget::Update {
                        deck_id: Some(deck_id.into()),
                    }
                };
                let choices = ImportChoices {
                    target,
                    ..Default::default()
                };
                let p = import::prepare(&files).unwrap();
                let pv = b.preview_import(&p, &choices).unwrap();
                assert_eq!(pv.deleted, ["de-tisch"], "{how}");
                b.apply_import(&p, &choices).unwrap();
            }
        }
        sync(&mut b, &mut server, T0 + 2);
        sync(&mut a, &mut server, T0 + 2);
        for s in [&mut a, &mut b] {
            assert!(s.conflicts(true).unwrap().is_empty(), "{how}");
            assert_eq!(s.decks().unwrap().len(), 1, "{how}");
            let rows = s.search(&Default::default()).unwrap().rows;
            assert_eq!(rows.len(), cards_before, "{how}");
            assert!(rows.iter().all(|r| r.note_key != gone), "{how}");
            assert_eq!(s.card_history(answered).unwrap().len(), 1, "{how}");
            let q = s.queue(&all).unwrap();
            assert_eq!(q.main.len() + q.learning.len(), cards_before, "{how}");
            assert_eq!(
                s.note(gone).unwrap().status,
                inza_core::RecordStatus::Deleted,
                "{how}"
            );
        }
        assert_eq!(
            a.device().confirmed_digest().unwrap(),
            b.device().confirmed_digest().unwrap()
        );

        // The restored notes lost their deck-delete mark: one deleted on
        // its own now stays deleted on the next re-import.
        b.delete_note("example/kaishi:oxygen").unwrap();
        let pv = b
            .preview_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
            .unwrap();
        assert_eq!(pv.deleted, ["oxygen", "de-tisch"], "{how}");
    }
}

/// The study index of each device stays equal to its records through
/// local changes, undo, and pulled events, and the queue it gives is the
/// queue of a fresh read.
#[test]
fn study_index_follows_local_and_pulled_changes() {
    let clock = Arc::new(AtomicI64::new(T0));
    let mut server = Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    );
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();
    let check = |s: &Store| {
        if let Some(d) = s.check_study_index().unwrap() {
            panic!("{d}");
        }
    };
    let all = StudyFilter::default();
    // B reads its (empty) queue first, so its index exists before the pull.
    assert!(b.next_card(&all).unwrap().is_none());
    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    let p = import::prepare(&files).unwrap();
    a.apply_import(&p, &ImportChoices::default()).unwrap();
    check(&a);
    sync(&mut a, &mut server, T0);
    sync(&mut b, &mut server, T0);
    check(&b);
    let first = b.next_card(&all).unwrap().unwrap().card_id;
    assert_eq!(a.next_card(&all).unwrap().unwrap().card_id, first);

    // A answers, suspends, tags, archives, and deletes; then undoes one.
    clock.store(T0 + 60_000, Ordering::Relaxed);
    a.answer(&first, Grade::Again, 1_000, &all).unwrap();
    check(&a);
    a.suspend(&["example/kaishi:de-tisch:".into()], true)
        .unwrap();
    a.change_tags(
        &["example/kaishi:wa-topic".into()],
        &["new/tag".into()],
        &[],
    )
    .unwrap();
    a.archive_note("example/kaishi:rust-move").unwrap();
    let borrow = "example/kaishi:rust-borrow-scope";
    let borrow_cards = |s: &mut Store| -> Vec<(String, _)> {
        let ids: Vec<String> = s
            .note_cards(borrow)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        ids.into_iter()
            .map(|c| {
                let st = (s.card(&c).unwrap().status, card_schedule(s, &c));
                (c, st)
            })
            .collect()
    };
    let borrow_before = (a.note(borrow).unwrap(), borrow_cards(&mut a));
    a.delete_note(borrow).unwrap();
    check(&a);
    assert_eq!(a.undo().unwrap(), "Delete note");
    check(&a);
    assert_eq!(
        a.note(borrow).unwrap().status,
        inza_core::RecordStatus::Live
    );
    assert_eq!(
        (a.note(borrow).unwrap(), borrow_cards(&mut a)),
        borrow_before
    );
    assert!(!borrow_before.1.is_empty());
    sync(&mut a, &mut server, T0 + 60_000);
    sync(&mut b, &mut server, T0 + 60_000);
    check(&b);
    assert_eq!(b.queue(&all).unwrap(), a.queue(&all).unwrap());
    assert_eq!(b.tags().unwrap(), a.tags().unwrap());
    assert!(b.tags().unwrap().iter().any(|(t, _)| t == "new/tag"));
}

/// Two connections to one database file, as an app with a sync worker has
/// them: the study index of one sees the commits of the other.
#[test]
fn study_index_sees_other_connections() {
    let dir = std::env::temp_dir().join(format!("inza-two-conn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("inza.db");
    let clock = Arc::new(AtomicI64::new(T0));
    let open = || {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        Store::open(conn, TestEnv::new(clock.clone(), 1)).unwrap()
    };
    let mut ui = open();
    let mut worker = open();
    let all = StudyFilter::default();
    // The UI reads first, so its index exists before the worker writes.
    assert!(ui.next_card(&all).unwrap().is_none());
    assert!(ui.deck_counts().unwrap().is_empty());

    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    worker
        .apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
        .unwrap();
    assert_eq!(ui.queue(&all).unwrap(), worker.queue(&all).unwrap());
    assert_eq!(ui.deck_counts().unwrap(), worker.deck_counts().unwrap());

    // An answer on the worker leaves the UI's queue; a suspend on the UI
    // leaves the worker's. Neither reads the whole index again: each
    // reads only the cards the other changed.
    clock.store(T0 + 60_000, Ordering::Relaxed);
    let first = ui.next_card(&all).unwrap().unwrap().card_id;
    let loads = (ui.study_index_loads(), worker.study_index_loads());
    worker.answer(&first, Grade::Good, 1_000, &all).unwrap();
    assert_ne!(ui.next_card(&all).unwrap().unwrap().card_id, first);
    let second = ui.next_card(&all).unwrap().unwrap().card_id;
    ui.suspend(std::slice::from_ref(&second), true).unwrap();
    assert_eq!(ui.queue(&all).unwrap(), worker.queue(&all).unwrap());
    assert_eq!((ui.study_index_loads(), worker.study_index_loads()), loads);
    for s in [&ui, &worker] {
        if let Some(d) = s.check_study_index().unwrap() {
            panic!("{d}");
        }
    }
    drop((ui, worker));
    let _ = std::fs::remove_dir_all(&dir);
}

/// SYNC §7: both devices review one card offline; the schedule comes from
/// the review with the highest `(device_time, device_id, device_seq)`,
/// whichever device syncs first.
#[test]
fn the_later_review_sets_the_schedule_whoever_syncs_first() {
    let card = "example/kaishi:oxygen:";
    let all = StudyFilter::default();
    for b_first in [false, true] {
        let clock = Arc::new(AtomicI64::new(T0));
        let mut server = new_server();
        let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
        let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();
        a.apply_import(
            &import::prepare(&kaishi()).unwrap(),
            &ImportChoices::default(),
        )
        .unwrap();
        sync(&mut a, &mut server, T0);
        sync(&mut b, &mut server, T0);
        clock.store(T0 + 60_000, Ordering::Relaxed);
        a.answer(card, Grade::Good, 2_000, &all).unwrap();
        clock.store(T0 + 120_000, Ordering::Relaxed);
        let later = b.answer(card, Grade::Again, 2_000, &all).unwrap().schedule;
        let now = T0 + 180_000;
        if b_first {
            sync(&mut b, &mut server, now);
            sync(&mut a, &mut server, now);
            sync(&mut b, &mut server, now);
        } else {
            sync(&mut a, &mut server, now);
            sync(&mut b, &mut server, now);
            sync(&mut a, &mut server, now);
        }
        for s in [&mut a, &mut b] {
            assert_eq!(s.card_history(card).unwrap().len(), 2, "b_first={b_first}");
            assert_eq!(
                card_schedule(s, card),
                (later.phase, later.due),
                "b_first={b_first}"
            );
        }
    }
}

/// SYNC §7, §6.3: B reviews a never answered card offline while A deletes
/// its note (the card is deleted). After both sync nothing is rejected,
/// the card is archived on both devices, and B's review is in its history.
#[test]
fn a_review_of_a_card_deleted_elsewhere_archives_it() {
    let key = "example/kaishi:de-tisch";
    let card = "example/kaishi:de-tisch:";
    let all = StudyFilter::default();
    let clock = Arc::new(AtomicI64::new(T0));
    let mut server = new_server();
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();
    a.apply_import(
        &import::prepare(&kaishi()).unwrap(),
        &ImportChoices::default(),
    )
    .unwrap();
    sync(&mut a, &mut server, T0);
    sync(&mut b, &mut server, T0);
    clock.store(T0 + 60_000, Ordering::Relaxed);
    a.delete_note(key).unwrap();
    assert_eq!(
        a.card(card).unwrap().status,
        inza_core::RecordStatus::Deleted
    );
    let review = b.answer(card, Grade::Good, 2_000, &all).unwrap().schedule;
    let now = T0 + 120_000;
    sync(&mut a, &mut server, now);
    sync(&mut b, &mut server, now);
    sync(&mut a, &mut server, now);
    for s in [&mut a, &mut b] {
        assert!(s.device().rejections().unwrap().is_empty());
        assert_eq!(
            s.card(card).unwrap().status,
            inza_core::RecordStatus::Archived
        );
        let h = s.card_history(card).unwrap();
        assert_eq!(h.len(), 1);
        assert!(h[0].3);
        assert_eq!(h[0].2, review);
        assert_eq!(s.device().check_local_view().unwrap(), None);
    }
    assert_eq!(
        a.device().confirmed_digest().unwrap(),
        b.device().confirmed_digest().unwrap()
    );
}

/// ABOUT (Sync and data): an app's undo is refused when a sync changed the
/// account after its change; the sync of its own change does not block it.
#[test]
fn undo_own_is_refused_after_a_sync_of_another_devices_change() {
    let mut server = new_server();
    let clock = Arc::new(AtomicI64::new(T0));
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();
    a.apply_import(
        &import::prepare_files(kaishi()).unwrap(),
        &ImportChoices::default(),
    )
    .unwrap();
    sync(&mut a, &mut server, T0);
    sync(&mut b, &mut server, T0);
    let all = StudyFilter::default();
    let first = a.next_card(&all).unwrap().unwrap().card_id;
    a.answer(&first, Grade::Good, 1_000, &all).unwrap();
    sync(&mut a, &mut server, T0);
    assert_eq!(a.own_undo_label().unwrap().as_deref(), Some("Answer"));

    let other = b
        .queue(&all)
        .unwrap()
        .main
        .into_iter()
        .find(|e| e.card_id != first)
        .unwrap()
        .card_id;
    b.suspend(std::slice::from_ref(&other), true).unwrap();
    sync(&mut b, &mut server, T0);
    sync(&mut a, &mut server, T0);
    assert!(a.card(&other).unwrap().suspended);
    assert_eq!(a.own_undo_label().unwrap(), None);
    assert!(matches!(a.undo_own(), Err(inza_core::Error::UndoBlocked)));
    // A new change of A is its own again.
    a.suspend(std::slice::from_ref(&first), true).unwrap();
    assert_eq!(a.undo_own().unwrap(), "Suspend");
}

/// The undo of the newest change of the store (web tabs, `inza undo`) is
/// refused too when a sync of another device's change came after it, also
/// after the store is opened again (web: a reload, with an exclusive lock).
/// Else it would put back the old value over the other device's newer one.
#[test]
fn undo_is_refused_after_a_sync_of_another_devices_change() {
    let mut server = new_server();
    let clock = Arc::new(AtomicI64::new(T0));
    let dir = std::env::temp_dir().join(format!("inza-undo-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let open = |seed: u64| {
        let conn = rusqlite::Connection::open(dir.join("a.sqlite")).unwrap();
        conn.pragma_update(None, "locking_mode", "EXCLUSIVE")
            .unwrap();
        Store::open(conn, TestEnv::new(clock.clone(), seed)).unwrap()
    };
    let mut a = open(1);
    let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();
    a.apply_import(
        &import::prepare_files(kaishi()).unwrap(),
        &ImportChoices::default(),
    )
    .unwrap();
    sync(&mut a, &mut server, T0);
    sync(&mut b, &mut server, T0);
    let key = "example/kaishi:oxygen";
    set_answer(&mut a, key, "A1");
    sync(&mut a, &mut server, T0);
    // A sync of its own change does not block it.
    assert_eq!(a.undo_label().unwrap().as_deref(), Some("Edit note"));
    sync(&mut b, &mut server, T0);
    set_answer(&mut b, key, "B1");
    sync(&mut b, &mut server, T0);
    sync(&mut a, &mut server, T0);
    assert_eq!(answer_of(&a, key), "B1");
    assert_eq!(a.undo_label().unwrap(), None);
    assert!(matches!(a.undo(), Err(inza_core::Error::UndoBlocked)));
    drop(a);
    let mut a = open(3);
    assert!(matches!(a.undo(), Err(inza_core::Error::UndoBlocked)));
    assert_eq!(answer_of(&a, key), "B1");
    // A newer change of A can be undone.
    set_answer(&mut a, key, "A2");
    assert_eq!(a.undo().unwrap(), "Edit note");
    assert_eq!(answer_of(&a, key), "B1");
    drop(a);
    let _ = std::fs::remove_dir_all(&dir);
}

fn answer_of(s: &Store, key: &str) -> String {
    prompt_response(&s.note(key).unwrap().note).answer[0]
        .html
        .clone()
        .unwrap()
}
