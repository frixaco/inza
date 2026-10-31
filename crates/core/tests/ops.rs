//! Deck, note, and tag operations through `Store` (DECK §11 Source of
//! truth, Cards; §3 tags), and the core validator's ID and Text rules
//! (DECK §2, §5).

mod common;

use common::*;
use inza_core::sched::{Grade, Phase};
use inza_core::sync::event::Body;
use inza_core::sync::types::{RecordId, RecordKey};
use inza_core::{
    DeckEdit, Error, NoteQuery, RecordStatus, SearchQuery, Store, StudyFilter, model, schema,
};

#[test]
fn decks_create_edit_archive_restore_delete() {
    let (mut s, _clock) = new_store();
    assert!(matches!(
        s.create_deck(Some("me/a"), "  "),
        Err(Error::Invalid(_))
    ));
    let a = s.create_deck(Some("me/a"), "Alpha").unwrap();
    assert!(matches!(
        s.create_deck(Some("me/a"), "Again"),
        Err(Error::Invalid(_))
    ));
    let generated = s.create_deck(None, "Generated").unwrap();
    assert!(generated.starts_with("local/"), "{generated}");

    s.edit_deck(
        &a,
        &DeckEdit {
            title: Some("Alpha 2".into()),
            description: Some(Some("Letters".into())),
            ..Default::default()
        },
    )
    .unwrap();
    let d = s.deck(&a).unwrap();
    assert_eq!(
        (d.title.as_str(), d.description.as_deref()),
        ("Alpha 2", Some("Letters"))
    );
    s.edit_deck(
        &a,
        &DeckEdit {
            description: Some(None),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(s.deck(&a).unwrap().description, None);

    s.create_note(&a, basic("n1", "q1", "a1"), &Default::default())
        .unwrap();
    s.create_note(&a, basic("n2", "q2", "a2"), &Default::default())
        .unwrap();
    answer(&mut s, "me/a:n1:", Grade::Good);

    // Archive: out of study and counts; notes and cards kept.
    s.archive_deck(&a).unwrap();
    assert_eq!(s.deck(&a).unwrap().status, RecordStatus::Archived);
    assert!(queue_ids(&mut s, &all()).is_empty());
    assert!(s.deck_counts().unwrap().iter().all(|d| d.deck_id != a));
    assert!(matches!(
        s.create_note(&a, basic("n3", "q", "a"), &Default::default()),
        Err(Error::Invalid(_))
    ));
    s.restore_deck(&a).unwrap();
    assert_eq!(queue_ids(&mut s, &all()).len(), 2);

    // Delete: notes deleted; answered cards archived, others deleted.
    s.delete_deck(&a).unwrap();
    assert!(matches!(s.deck(&a), Err(Error::NotFound(_))));
    assert!(s.decks().unwrap().iter().all(|d| d.id != a));
    assert_eq!(s.note("me/a:n1").unwrap().status, RecordStatus::Deleted);
    assert_eq!(s.card("me/a:n1:").unwrap().status, RecordStatus::Archived);
    assert_eq!(s.card("me/a:n2:").unwrap().status, RecordStatus::Deleted);
    assert_eq!(history(&s, "me/a:n1:").len(), 1);
    // The deck's ID is kept (a tombstone).
    assert!(s.create_deck(Some("me/a"), "Alpha").is_err());
    assert_eq!(s.device().check_local_view().unwrap(), None);
}

#[test]
fn deck_text_fields_need_text() {
    // DECK §2: Text has at least one non-whitespace character, and an
    // export of the deck must be a valid package.
    let (mut s, _clock) = new_store();
    let a = s.create_deck(Some("me/a"), "Alpha").unwrap();
    for bad in ["", " \t"] {
        for e in [
            DeckEdit {
                description: Some(Some(bad.into())),
                ..Default::default()
            },
            DeckEdit {
                license: Some(Some(bad.into())),
                ..Default::default()
            },
            DeckEdit {
                title: Some(bad.into()),
                ..Default::default()
            },
        ] {
            assert!(
                matches!(s.edit_deck(&a, &e), Err(Error::Invalid(_))),
                "{e:?} was accepted"
            );
        }
    }
    s.create_note(&a, basic("n1", "q", "a"), &Default::default())
        .unwrap();
    let pkg = inza_core::deck::read_package(&s.export_files(&a, &Default::default()).unwrap());
    assert!(pkg.is_ok(), "{:?}", pkg.err());
}

#[test]
fn ids_with_control_characters_are_rejected() {
    let (mut s, _clock) = new_store();
    s.create_deck(Some("me/a"), "Alpha").unwrap();
    // Through the operations: deck and note IDs (DECK §5).
    assert!(s.create_deck(Some("me/a\u{7}b"), "Bell").is_err());
    assert!(s.create_deck(Some("me/a\u{0}"), "Nul").is_err());
    assert!(matches!(
        s.create_note("me/a", basic("n\u{1b}1", "q", "a"), &Default::default()),
        Err(Error::Deck(_))
    ));
    // Through the validator every replica runs (SYNC §9.5): a card record
    // or a remap target whose ID parts are not IDs.
    for card in [
        "me/a:n\u{7}:",
        "me/a:n1:c\u{0}",
        "me/a\u{1}:n1:",
        "me/a:n 1:",
    ] {
        let (d, n, v) = schema::parse_card_id(card).unwrap();
        let body = Body::RecordCreate {
            key: RecordKey::new(schema::CARD, card),
            fields: model::card_fields(&d, &n, &v, 0),
            tags: vec![],
        };
        assert!(
            matches!(
                s.device_mut().commit(vec![body], false),
                Err(inza_core::sync::Error::Rejected(_))
            ),
            "card {card:?} was accepted"
        );
    }
    s.create_note("me/a", basic("n1", "q", "a"), &Default::default())
        .unwrap();
    let remap = Body::CardRemap {
        old: RecordId::from("me/a:n1:"),
        new: RecordId::from("me/a:n1:x\u{7}"),
    };
    assert!(matches!(
        s.device_mut().commit(vec![remap], false),
        Err(inza_core::sync::Error::Rejected(_))
    ));
    // A valid card ID with any script is accepted.
    let ok = "me/a:kaishi-0002-私:";
    let body = Body::RecordCreate {
        key: RecordKey::new(schema::CARD, ok),
        fields: model::card_fields("me/a", "kaishi-0002-私", "", 5),
        tags: vec![],
    };
    s.device_mut().commit(vec![body], false).unwrap();
}

#[test]
fn notes_create_edit_delete_archive_restore() {
    let (mut s, _clock) = new_store();
    s.create_deck(Some("me/n"), "Notes").unwrap();
    let k1 = s
        .create_note("me/n", with_reverse("n1", "q1", "a1"), &Default::default())
        .unwrap();
    assert_eq!(k1, "me/n:n1");
    let cards: Vec<String> = s
        .note_cards(&k1)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(cards, ["me/n:n1:", "me/n:n1:reverse"]);
    // A generated ID; its cards come after the existing cards.
    let k2 = s
        .create_note("me/n", basic("", "q2", "a2"), &Default::default())
        .unwrap();
    assert!(k2.starts_with("me/n:n-"), "{k2}");
    let last = s.note_cards(&k2).unwrap()[0].position;
    assert!(s.note_cards(&k1).unwrap().iter().all(|c| c.position < last));
    // Undo of a create removes the note and its cards.
    s.undo().unwrap();
    assert_eq!(s.note(&k2).unwrap().status, RecordStatus::Deleted);
    assert_eq!(queue_ids(&mut s, &all()).len(), 2);

    // Editing removes the reverse card: unanswered, so it is deleted.
    set_answer(&mut s, &k1, "a1 edited");
    let mut n = s.note(&k1).unwrap().note;
    if let inza_core::deck::NoteBody::PromptResponse(p) = &mut n.body {
        p.reverse = None;
    }
    let ch = s
        .edit_note(&k1, n, &Default::default(), &Default::default())
        .unwrap();
    assert_eq!(ch.deleted, ["me/n:n1:reverse".to_string()]);
    assert_eq!(answer_of(&s, &k1), "a1 edited");

    // Archive keeps the note; answered cards are archived with history.
    answer(&mut s, "me/n:n1:", Grade::Easy);
    let before = row(&mut s, "me/n:n1:");
    let ch = s.archive_note(&k1).unwrap();
    assert_eq!(ch.archived, ["me/n:n1:".to_string()]);
    assert_eq!(s.note(&k1).unwrap().status, RecordStatus::Archived);
    assert!(queue_ids(&mut s, &all()).is_empty());
    assert!(s.deck_notes("me/n", false).unwrap().is_empty());
    assert_eq!(s.deck_notes("me/n", true).unwrap().len(), 1);
    let ch = s.restore_note(&k1).unwrap();
    assert_eq!(ch.restored, ["me/n:n1:".to_string()]);
    let after = row(&mut s, "me/n:n1:");
    assert_eq!(
        (after.phase, after.due, after.reps, after.status),
        (before.phase, before.due, before.reps, RecordStatus::Live)
    );
    assert_eq!(history(&s, "me/n:n1:").len(), 1);

    // Delete keeps a tombstone: the ID cannot be created again, edits are
    // refused, and restore brings it back.
    s.delete_note(&k1).unwrap();
    assert_eq!(s.note(&k1).unwrap().status, RecordStatus::Deleted);
    assert_eq!(s.card("me/n:n1:").unwrap().status, RecordStatus::Archived);
    assert!(matches!(
        s.create_note("me/n", basic("n1", "q", "a"), &Default::default()),
        Err(Error::Invalid(_))
    ));
    let n = s.note(&k1).unwrap().note;
    assert!(
        s.edit_note(&k1, n, &Default::default(), &Default::default())
            .is_err()
    );
    s.restore_note(&k1).unwrap();
    assert_eq!(s.note(&k1).unwrap().status, RecordStatus::Live);
    assert_eq!(phase(&mut s, "me/n:n1:"), Phase::Review);
    assert_eq!(s.device().check_local_view().unwrap(), None);
}

#[test]
fn a_cloze_edited_away_and_back_keeps_its_history() {
    let (mut s, _clock) = new_store();
    s.create_deck(Some("me/c"), "Cloze").unwrap();
    let two = r#"<span data-cloze="c1">H</span> and <span data-cloze="c2">O</span>"#;
    let k = s
        .create_note("me/c", cloze("w", two), &Default::default())
        .unwrap();
    answer(&mut s, "me/c:w:c1", Grade::Easy);
    let before = row(&mut s, "me/c:w:c1");
    let h = history(&s, "me/c:w:c1");

    let ch = s
        .edit_note(
            &k,
            cloze("w", r#"<span data-cloze="c2">O</span>"#),
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
    assert_eq!(ch.archived, ["me/c:w:c1".to_string()]);
    assert_eq!(s.card("me/c:w:c1").unwrap().status, RecordStatus::Archived);
    // Archived cards are out of study and counts.
    assert!(!queue_ids(&mut s, &all()).contains(&"me/c:w:c1".to_string()));

    let ch = s
        .edit_note(
            &k,
            cloze("w", two),
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
    assert_eq!(ch.restored, ["me/c:w:c1".to_string()]);
    let after = row(&mut s, "me/c:w:c1");
    assert_eq!(
        (after.phase, after.due, after.reps),
        (before.phase, before.due, before.reps)
    );
    assert_eq!(history(&s, "me/c:w:c1"), h);
}

#[test]
fn tags_change_and_rename_with_children() {
    let (mut s, _clock) = new_store();
    s.create_deck(Some("me/t"), "Tags").unwrap();
    let mut keys = Vec::new();
    for (id, tags) in [
        ("a", vec!["jlpt", "x"]),
        ("b", vec!["jlpt/n5", "jlpt/n5/kanji"]),
        ("c", vec!["jlptx", "xjlpt", "pre/jlpt"]),
        ("d", vec!["japanese/jlpt", "jlpt"]),
    ] {
        let mut n = basic(id, "q", "a");
        n.tags = tags.into_iter().map(String::from).collect();
        keys.push(s.create_note("me/t", n, &Default::default()).unwrap());
    }

    // Studying a tag includes its children only.
    let f = StudyFilter {
        decks: vec![],
        tags: vec!["jlpt".into()],
    };
    let mut ids = queue_ids(&mut s, &f);
    ids.sort();
    assert_eq!(ids, ["me/t:a:", "me/t:b:", "me/t:d:"]);
    let found = s
        .search(&SearchQuery {
            tags: vec!["jlpt/n5".into()],
            ..Default::default()
        })
        .unwrap()
        .rows;
    assert_eq!(found.len(), 1);

    // change_tags: add and remove on several notes; a tag in both stays.
    s.change_tags(
        &keys[..2],
        &["new".into(), "x".into()],
        &["x".into(), "jlpt/n5".into()],
    )
    .unwrap();
    assert_eq!(s.note(&keys[0]).unwrap().note.tags, ["jlpt", "new", "x"]);
    assert_eq!(
        s.note(&keys[1]).unwrap().note.tags,
        ["jlpt/n5/kanji", "new", "x"]
    );
    // An invalid tag is refused for every note at once.
    for bad in ["a b", "a//b", "a/", ""] {
        assert!(
            s.change_tags(&keys[..2], &[bad.into()], &["new".into()])
                .is_err(),
            "{bad:?}"
        );
    }
    assert!(
        s.note(&keys[1])
            .unwrap()
            .note
            .tags
            .contains(&"new".to_string())
    );

    // rename_tag: the tag and its children, never a tag that only starts
    // with the same letters; renaming onto an existing tag merges.
    let changed = s.rename_tag("jlpt", "japanese/jlpt").unwrap();
    assert_eq!(changed, 3);
    assert_eq!(
        s.note(&keys[0]).unwrap().note.tags,
        ["japanese/jlpt", "new", "x"]
    );
    assert_eq!(
        s.note(&keys[1]).unwrap().note.tags,
        ["japanese/jlpt/n5/kanji", "new", "x"]
    );
    assert_eq!(
        s.note(&keys[2]).unwrap().note.tags,
        ["jlptx", "pre/jlpt", "xjlpt"]
    );
    assert_eq!(s.note(&keys[3]).unwrap().note.tags, ["japanese/jlpt"]);
    assert!(s.rename_tag("x", "two words").is_err());
    assert_eq!(s.undo_label().unwrap().as_deref(), Some("Rename tag"));
    s.undo().unwrap();
    assert_eq!(
        s.note(&keys[3]).unwrap().note.tags,
        ["japanese/jlpt", "jlpt"]
    );

    // Tag counts are over live notes.
    s.archive_note(&keys[2]).unwrap();
    let tags = s.tags().unwrap();
    assert!(tags.iter().all(|(t, _)| t != "jlptx"), "{tags:?}");
    assert!(tags.contains(&("new".to_string(), 2)), "{tags:?}");
}

/// A full disk names the cause (not "cannot rollback - no transaction is
/// active"), keeps the store as it was, and the store works again when
/// there is space.
#[test]
fn a_full_disk_names_the_cause_and_changes_nothing() {
    let (mut s, _clock) = new_store();
    let notes: String = (0..400)
        .map(|i| format!("  - {{id: n{i}, type: prompt_response, prompt: 'Question {i}', answer: 'Answer {i}'}}\n"))
        .collect();
    let p = prepare(&package("me/full", "Full", &notes));
    let pages: i64 = s
        .device()
        .connection()
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .unwrap();
    s.device()
        .connection()
        .pragma_update(None, "max_page_count", pages + 2)
        .unwrap();
    let e = s
        .apply_import(&p, &Default::default())
        .unwrap_err()
        .to_string();
    assert!(e.contains("full"), "{e}");
    assert!(!e.contains("rollback"), "{e}");
    assert!(s.decks().unwrap().is_empty());
    s.device()
        .connection()
        .pragma_update(None, "max_page_count", 1_000_000)
        .unwrap();
    s.apply_import(&p, &Default::default()).unwrap();
    assert_eq!(s.deck_notes("me/full", false).unwrap().len(), 400);
}

/// `note_page`: a deck's notes in new-card order (not note ID order), the
/// hierarchical tag filter, archived notes only on request, and a total
/// of all matches before the page is cut.
#[test]
fn note_pages_follow_new_card_order() {
    let (mut s, _clock) = new_store();
    // Package order b, a, c, d: IDs sort differently.
    let notes = "  - {id: b, type: prompt_response, tags: [jlpt/n5], prompt: P, answer: A}
  - {id: a, type: prompt_response, tags: [jlptx], prompt: P, answer: A}
  - {id: c, type: prompt_response, tags: [jlpt], prompt: P, answer: A}
  - {id: d, type: prompt_response, tags: [jlpt/n4], prompt: P, answer: A}
";
    import(&mut s, &package("me/p", "P", notes), &Default::default());
    s.create_deck(Some("me/q"), "Q").unwrap();
    s.create_note("me/q", basic("a", "x", "y"), &Default::default())
        .unwrap();
    s.archive_note("me/p:d").unwrap();
    let page = |s: &Store, tags: &[&str], archived: bool, offset: u32, limit: u32| {
        let p = s
            .note_page(&NoteQuery {
                deck: "me/p".into(),
                tags: tags.iter().map(|t| t.to_string()).collect(),
                include_archived: archived,
                offset,
                limit,
            })
            .unwrap();
        let ids: Vec<String> = p.notes.iter().map(|n| n.note_id.clone()).collect();
        (p.total, ids)
    };
    assert_eq!(page(&s, &[], false, 0, 0), (3, ids(&["b", "a", "c"])));
    assert_eq!(page(&s, &[], true, 0, 0), (4, ids(&["b", "a", "c", "d"])));
    assert_eq!(page(&s, &["jlpt"], true, 0, 0), (3, ids(&["b", "c", "d"])));
    assert_eq!(page(&s, &[], true, 1, 2), (4, ids(&["a", "c"])));
    assert_eq!(page(&s, &[], true, 4, 2), (4, ids(&[])));
    assert_eq!(
        s.deck_notes("me/p", true)
            .unwrap()
            .iter()
            .map(|n| n.note_id.clone())
            .collect::<Vec<_>>(),
        ids(&["b", "a", "c", "d"])
    );
}

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}
