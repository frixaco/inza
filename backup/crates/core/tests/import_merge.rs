//! Re-import rules of DECK_DESIGN §11 (Import and update, Learner edits,
//! Cards, Deck matching) on small packages, one contract per test. The
//! DECK §13 walk-through is in `import_study.rs`.

mod common;

use std::collections::BTreeMap;

use common::*;
use inza_core::deck::{self, NoteType};
use inza_core::import::{AssetChange, DeckTarget, MissingChoice, Pick, TargetMode};
use inza_core::sched::{Grade, Phase};
use inza_core::{ImportChoices, RecordStatus, Store};

const D: &str = "t/merge";

fn v(notes: &str) -> deck::Files {
    package(D, "Merge", notes)
}

/// Every card's browser row and history: what an import must not change.
fn snapshot(s: &mut Store, cards: &[&str]) -> Vec<(String, inza_core::CardRow, usize)> {
    cards
        .iter()
        .map(|c| {
            let mut r = row(s, c);
            // Content-derived columns may change with the note.
            r.sort_field = String::new();
            r.tags = vec![];
            r.note_type = String::new();
            (c.to_string(), r, history(s, c).len())
        })
        .collect()
}

#[test]
fn fields_merge_three_ways() {
    let (mut s, _clock) = new_store();
    import(
        &mut s,
        &v(r#"
  - {id: pkg, type: prompt_response, prompt: P, answer: A}
  - {id: mine, type: prompt_response, prompt: P, answer: A}
  - {id: same, type: prompt_response, prompt: P, answer: A}
  - {id: both, type: prompt_response, prompt: P, answer: A}
"#),
        &ImportChoices::default(),
    );
    set_answer(&mut s, "t/merge:mine", "L");
    set_answer(&mut s, "t/merge:same", "S");
    set_answer(&mut s, "t/merge:both", "L");
    let mut n = s.note("t/merge:both").unwrap().note;
    if let deck::NoteBody::PromptResponse(p) = &mut n.body {
        p.prompt = vec![deck::Part::html("LP")];
    }
    s.edit_note("t/merge:both", n, &Default::default(), &Default::default())
        .unwrap();

    let v2 = prepare(&v(r#"
  - {id: pkg, type: prompt_response, prompt: P, answer: A2}
  - {id: mine, type: prompt_response, prompt: P, answer: A}
  - {id: same, type: prompt_response, prompt: P, answer: S}
  - {id: both, type: prompt_response, prompt: P, answer: B2, hint: H}
"#));
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    assert_eq!(pv.target.mode, TargetMode::Update);
    let upd = |id: &str| pv.updated.iter().find(|u| u.note_id == id);
    let pkg = upd("pkg").expect("pkg updated");
    assert_eq!(pkg.package_fields, ["answer"]);
    assert!(pkg.conflicts.is_empty());
    // Only the learner changed it, or both to the same value: no change.
    assert!(pv.unchanged.contains(&"mine".to_string()), "{pv:#?}");
    assert!(pv.unchanged.contains(&"same".to_string()), "{pv:#?}");
    let both = upd("both").expect("both updated");
    assert_eq!(both.package_fields, ["hint"]);
    assert_eq!(both.conflicts.len(), 1);
    assert_eq!(both.conflicts[0].field, "answer");
    assert_eq!(both.conflicts[0].chosen, Pick::Learner);
    assert_eq!(both.conflicts[0].learner.to_string(), r#"[{"html":"L"}]"#);
    assert_eq!(both.conflicts[0].package.to_string(), r#"[{"html":"B2"}]"#);
    assert_eq!(both.conflicts[0].base.to_string(), r#"[{"html":"A"}]"#);

    // A choice per field wins over one per note, which wins over all.
    let chosen = |s: &mut Store, c: ImportChoices| {
        let pv = s.preview_import(&v2, &c).unwrap();
        pv.updated
            .iter()
            .find(|u| u.note_id == "both")
            .unwrap()
            .conflicts[0]
            .chosen
    };
    let all_pkg = ImportChoices {
        all_conflicts: Some(Pick::Package),
        ..Default::default()
    };
    assert_eq!(chosen(&mut s, all_pkg.clone()), Pick::Package);
    let note_learner = ImportChoices {
        note_conflicts: [("both".to_string(), Pick::Learner)].into(),
        ..all_pkg.clone()
    };
    assert_eq!(chosen(&mut s, note_learner.clone()), Pick::Learner);
    let field_pkg = ImportChoices {
        conflicts: [(
            "both".to_string(),
            [("answer".to_string(), Pick::Package)].into(),
        )]
        .into(),
        ..note_learner
    };
    assert_eq!(chosen(&mut s, field_pkg), Pick::Package);

    s.apply_import(&v2, &ImportChoices::default()).unwrap();
    assert_eq!(answer_of(&s, "t/merge:pkg"), "A2");
    assert_eq!(answer_of(&s, "t/merge:mine"), "L");
    assert_eq!(answer_of(&s, "t/merge:same"), "S");
    let both = s.note("t/merge:both").unwrap().note;
    let p = pr(&both);
    assert_eq!(p.answer[0].html.as_deref(), Some("L"));
    assert_eq!(p.prompt[0].html.as_deref(), Some("LP"));
    assert_eq!(p.hint.as_ref().unwrap()[0].html.as_deref(), Some("H"));

    // The package became the base: the same package again keeps the
    // learner's value and changes nothing.
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    assert!(pv.updated.is_empty(), "{pv:#?}");
    assert_eq!(pv.events, 0, "{pv:#?}");
    s.apply_import(&v2, &ImportChoices::default()).unwrap();
    assert_eq!(answer_of(&s, "t/merge:both"), "L");
}

#[test]
fn tags_merge_per_tag() {
    let (mut s, _clock) = new_store();
    import(
        &mut s,
        &v("  - {id: t, type: prompt_response, prompt: P, answer: A, tags: [a, b, c, gone]}\n"),
        &ImportChoices::default(),
    );
    s.change_tags(
        &["t/merge:t".into()],
        &["x".into()],
        &["b".into(), "gone".into()],
    )
    .unwrap();
    let v2 = prepare(&v(
        "  - {id: t, type: prompt_response, prompt: P, answer: A, tags: [a, b, y]}\n",
    ));
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    let u = &pv.updated[0];
    assert!(u.conflicts.is_empty());
    assert_eq!(
        (u.tags_added.as_slice(), u.tags_removed.as_slice()),
        (&["y".to_string()][..], &["c".to_string()][..])
    );
    s.apply_import(&v2, &ImportChoices::default()).unwrap();
    // b: the learner removed it; c: the package removed it; x and y: added.
    assert_eq!(s.note("t/merge:t").unwrap().note.tags, ["a", "x", "y"]);
}

#[test]
fn personal_is_filled_only_when_empty() {
    let (mut s, _clock) = new_store();
    import(
        &mut s,
        &v(r#"
  - {id: p1, type: prompt_response, prompt: P, answer: A}
  - {id: p2, type: prompt_response, prompt: P, answer: A}
"#),
        &ImportChoices::default(),
    );
    let mut n = s.note("t/merge:p1").unwrap().note;
    n.personal = Some(vec![deck::Part::html("mine")]);
    s.edit_note("t/merge:p1", n, &Default::default(), &Default::default())
        .unwrap();
    let v2 = prepare(&v(r#"
  - {id: p1, type: prompt_response, prompt: P, answer: A, personal: pkg1}
  - {id: p2, type: prompt_response, prompt: P, answer: A, personal: pkg2}
"#));
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    let filled: Vec<&str> = pv
        .updated
        .iter()
        .filter(|u| u.personal_filled)
        .map(|u| u.note_id.as_str())
        .collect();
    assert_eq!(filled, ["p2"]);
    s.apply_import(&v2, &ImportChoices::default()).unwrap();
    let personal = |s: &Store, k: &str| {
        s.note(k).unwrap().note.personal.unwrap()[0]
            .html
            .clone()
            .unwrap()
    };
    assert_eq!(personal(&s, "t/merge:p1"), "mine");
    assert_eq!(personal(&s, "t/merge:p2"), "pkg2");

    // p2's personal came from the package; a new package value does not
    // replace it (it is filled only when the stored note has none).
    let v3 = prepare(&v(r#"
  - {id: p1, type: prompt_response, prompt: P, answer: A, personal: pkg1b}
  - {id: p2, type: prompt_response, prompt: P, answer: A, personal: pkg2b}
"#));
    let pv = s.preview_import(&v3, &ImportChoices::default()).unwrap();
    assert!(pv.updated.iter().all(|u| !u.personal_filled), "{pv:#?}");
    s.apply_import(&v3, &ImportChoices::default()).unwrap();
    assert_eq!(personal(&s, "t/merge:p1"), "mine");
    assert_eq!(personal(&s, "t/merge:p2"), "pkg2");

    // Also when a deck delete removed the note and the import brings it
    // back.
    s.delete_deck(D).unwrap();
    s.apply_import(&v3, &ImportChoices::default()).unwrap();
    assert_eq!(personal(&s, "t/merge:p1"), "mine");
}

#[test]
fn missing_notes_keep_remove_and_restore() {
    let (mut s, _clock) = new_store();
    let v1 = v(r#"
  - {id: m1, type: cloze, text: '<span data-cloze="c1">A</span> <span data-cloze="c2">B</span>'}
  - {id: m2, type: prompt_response, prompt: P, answer: A}
  - {id: k1, type: prompt_response, prompt: K, answer: A}
  - {id: m3, type: prompt_response, prompt: P3, answer: A}
  - {id: m4, type: prompt_response, prompt: P4, answer: A}
"#);
    import(&mut s, &v1, &ImportChoices::default());
    answer(&mut s, "t/merge:m1:c1", Grade::Good);
    let c1 = snapshot(&mut s, &["t/merge:m1:c1"]);
    let own = s
        .create_note(D, basic("", "own", "note"), &Default::default())
        .unwrap();

    let v2 = prepare(&v(r#"
  - {id: k1, type: prompt_response, prompt: K, answer: A}
  - {id: m3, type: prompt_response, prompt: P3, answer: A}
  - {id: m4, type: prompt_response, prompt: P4, answer: A}
"#));
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    let missing: Vec<(&str, MissingChoice, bool)> = pv
        .missing
        .iter()
        .map(|m| (m.note_id.as_str(), m.choice, m.remembered))
        .collect();
    // The learner's own note is never listed.
    assert_eq!(
        missing,
        [
            ("m1", MissingChoice::Keep, false),
            ("m2", MissingChoice::Keep, false)
        ]
    );
    let remove_m1 = ImportChoices {
        missing: [("m1".to_string(), MissingChoice::Remove)].into(),
        ..Default::default()
    };
    s.apply_import(&v2, &remove_m1).unwrap();
    // Remove: the note goes to the archive; the answered card is archived
    // with its history, the never answered one is deleted.
    assert_eq!(s.note("t/merge:m1").unwrap().status, RecordStatus::Archived);
    assert_eq!(
        s.card("t/merge:m1:c1").unwrap().status,
        RecordStatus::Archived
    );
    assert_eq!(history(&s, "t/merge:m1:c1").len(), 1);
    assert_eq!(
        s.card("t/merge:m1:c2").unwrap().status,
        RecordStatus::Deleted
    );
    // Keep: unchanged and remembered.
    let m2 = s.note("t/merge:m2").unwrap();
    assert_eq!((m2.status, m2.keep), (RecordStatus::Live, true));
    assert_eq!(s.note(&own).unwrap().status, RecordStatus::Live);

    // Remove for all: a remembered Keep is not asked again; a note never
    // asked before is removed; a per-note Keep wins over Remove for all.
    let v3 = prepare(&v(
        "  - {id: k1, type: prompt_response, prompt: K, answer: A}\n",
    ));
    let all_remove = ImportChoices {
        all_missing: Some(MissingChoice::Remove),
        missing: [("m4".to_string(), MissingChoice::Keep)].into(),
        ..Default::default()
    };
    let pv = s.preview_import(&v3, &all_remove).unwrap();
    let missing: Vec<(&str, MissingChoice, bool)> = pv
        .missing
        .iter()
        .map(|m| (m.note_id.as_str(), m.choice, m.remembered))
        .collect();
    assert_eq!(
        missing,
        [
            ("m2", MissingChoice::Keep, true),
            ("m3", MissingChoice::Remove, false),
            ("m4", MissingChoice::Keep, false)
        ]
    );
    s.apply_import(&v3, &all_remove).unwrap();
    assert_eq!(s.note("t/merge:m2").unwrap().status, RecordStatus::Live);
    assert_eq!(s.note("t/merge:m3").unwrap().status, RecordStatus::Archived);
    assert_eq!(s.card("t/merge:m3:").unwrap().status, RecordStatus::Deleted);
    let m4 = s.note("t/merge:m4").unwrap();
    assert_eq!((m4.status, m4.keep), (RecordStatus::Live, true));

    // A removed note can be restored with its cards' scheduling and history.
    let ch = s.restore_note("t/merge:m1").unwrap();
    assert_eq!(ch.restored.len(), 2, "{ch:?}");
    assert_eq!(snapshot(&mut s, &["t/merge:m1:c1"]), c1);
    assert_eq!(phase(&mut s, "t/merge:m1:c2"), Phase::New);
    assert_eq!(s.device().check_local_view().unwrap(), None);
    // It then behaves as a kept note: Remove for all leaves it.
    assert!(s.note("t/merge:m1").unwrap().keep);
    let pv = s.preview_import(&v3, &all_remove).unwrap();
    let m1 = pv.missing.iter().find(|m| m.note_id == "m1").unwrap();
    assert_eq!((m1.choice, m1.remembered), (MissingChoice::Keep, true));
}

#[test]
fn a_rejected_rename_adds_a_new_note_and_keeps_the_old() {
    let (mut s, _clock) = new_store();
    import(
        &mut s,
        &v("  - {id: old, type: prompt_response, prompt: Same?, answer: Yes}\n"),
        &ImportChoices::default(),
    );
    answer(&mut s, "t/merge:old:", Grade::Easy);
    let old = snapshot(&mut s, &["t/merge:old:"]);
    let v2 = prepare(&v(
        "  - {id: new, type: prompt_response, prompt: Same?, answer: Yes}\n",
    ));
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    assert_eq!(pv.renames.len(), 1);
    assert!(pv.renames[0].accepted);
    let reject = ImportChoices {
        rejected_renames: ["new".to_string()].into(),
        ..Default::default()
    };
    let r = s.apply_import(&v2, &reject).unwrap();
    assert!(!r.preview.renames[0].accepted);
    assert!(r.preview.cards.remapped.is_empty());
    assert!(history(&s, "t/merge:new:").is_empty());
    assert_eq!(phase(&mut s, "t/merge:new:"), Phase::New);
    // The old note is a missing note (Keep by default) with its history.
    assert_eq!(s.note("t/merge:old").unwrap().status, RecordStatus::Live);
    assert_eq!(snapshot(&mut s, &["t/merge:old:"]), old);
}

#[test]
fn note_type_changes_map_cards() {
    let (mut s, _clock) = new_store();
    import(
        &mut s,
        &v(r#"
  - {id: t1, type: cloze, text: '<span data-cloze="c1">A</span> <span data-cloze="c2">B</span>'}
  - {id: b1, type: prompt_response, prompt: P, answer: A}
  - {id: e1, type: prompt_response, prompt: P, answer: A}
  - {id: e2, type: prompt_response, prompt: P, answer: A}
"#),
        &ImportChoices::default(),
    );
    for c in [
        "t/merge:t1:c1",
        "t/merge:t1:c2",
        "t/merge:b1:",
        "t/merge:e1:",
        "t/merge:e2:",
    ] {
        answer(&mut s, c, Grade::Easy);
    }
    set_answer(&mut s, "t/merge:e1", "L");
    set_answer(&mut s, "t/merge:e2", "L");
    s.change_tags(&["t/merge:e1".to_string()], &["mine".to_string()], &[])
        .unwrap();
    let before = snapshot(&mut s, &["t/merge:t1:c1", "t/merge:b1:", "t/merge:e1:"]);
    let b1_history = history(&s, "t/merge:b1:");
    let t1_c2 = snapshot(&mut s, &["t/merge:t1:c2"]);
    let e2 = snapshot(&mut s, &["t/merge:e2:"]);

    let mut v2 = v(r#"
  - id: t1
    type: occlusion
    image: {src: assets/images/i.webp, alt: An image}
    masks:
      - {id: c1, answer: A, shapes: [{kind: rect, x: 0, y: 0, w: 1, h: 1}]}
      - {id: m9, answer: B, shapes: [{kind: rect, x: 0, y: 0, w: 1, h: 1}]}
  - {id: b1, type: cloze, text: '<span data-cloze="c1">A</span>'}
  - {id: e1, type: cloze, tags: [pkg], text: '<span data-cloze="c1">A</span>'}
  - {id: e2, type: cloze, text: '<span data-cloze="c1">A</span>'}
"#);
    v2.insert("assets/images/i.webp".into(), image_bytes());
    let v2 = prepare(&v2);
    // e2: the learner takes the package version of the whole note.
    let choices = ImportChoices {
        type_maps: [(
            "b1".to_string(),
            BTreeMap::from([(String::new(), "c1".to_string())]),
        )]
        .into(),
        note_conflicts: [("e2".to_string(), Pick::Package)].into(),
        ..Default::default()
    };
    let pv = s.preview_import(&v2, &choices).unwrap();
    let upd = |id: &str| pv.updated.iter().find(|u| u.note_id == id).unwrap();
    // Without a choice, equal variant IDs map to each other.
    let t1 = upd("t1").type_change.clone().expect("t1 changes type");
    assert_eq!(
        t1.mapping,
        BTreeMap::from([("c1".to_string(), "c1".to_string())])
    );
    assert_eq!(t1.new_cards, ["c1", "m9"]);
    // The learner edited e1: the whole note is one conflict, default learner.
    let e1 = upd("e1");
    assert_eq!(e1.conflicts.len(), 1);
    assert_eq!(
        (e1.conflicts[0].field.as_str(), e1.conflicts[0].chosen),
        ("*", Pick::Learner)
    );
    let e2_up = upd("e2");
    assert_eq!(
        (e2_up.conflicts[0].field.as_str(), e2_up.conflicts[0].chosen),
        ("*", Pick::Package)
    );

    s.apply_import(&v2, &choices).unwrap();
    assert_eq!(
        s.note("t/merge:t1").unwrap().note.note_type(),
        NoteType::Occlusion
    );
    assert_eq!(s.card("t/merge:t1:c1").unwrap().status, RecordStatus::Live);
    // The unmapped old card was answered: archived with its schedule and
    // history, not deleted.
    let mut archived = t1_c2.clone();
    archived[0].1.status = RecordStatus::Archived;
    assert_eq!(snapshot(&mut s, &["t/merge:t1:c2"]), archived);
    assert_eq!(phase(&mut s, "t/merge:t1:m9"), Phase::New);
    // The mapped card moved its scheduling and history.
    assert_eq!(history(&s, "t/merge:b1:c1"), b1_history);
    let mut moved = snapshot(&mut s, &["t/merge:b1:c1"]);
    moved[0].0 = "t/merge:b1:".into();
    moved[0].1.card_id = "t/merge:b1:".into();
    moved[0].1.variant = String::new();
    let mut want = before[1].clone();
    want.1.position = moved[0].1.position;
    assert_eq!(moved[0], want);
    assert_eq!(
        s.note("t/merge:e1").unwrap().note.note_type(),
        NoteType::PromptResponse
    );
    assert_eq!(answer_of(&s, "t/merge:e1"), "L");
    // Tags still merge per tag in a whole-note conflict.
    assert_eq!(s.note("t/merge:e1").unwrap().note.tags, ["mine", "pkg"]);
    // e2 took the package: a cloze now; its answered old card is archived
    // with its history; the new card is new.
    assert_eq!(
        s.note("t/merge:e2").unwrap().note.note_type(),
        NoteType::Cloze
    );
    let mut archived = e2.clone();
    archived[0].1.status = RecordStatus::Archived;
    assert_eq!(snapshot(&mut s, &["t/merge:e2:"]), archived);
    assert_eq!(phase(&mut s, "t/merge:e2:c1"), Phase::New);
    assert!(history(&s, "t/merge:e2:c1").is_empty());
    // An import never changes scheduling or review history.
    assert_eq!(
        snapshot(&mut s, &["t/merge:t1:c1", "t/merge:e1:"]),
        [before[0].clone(), before[2].clone()]
    );
    assert_eq!(s.device().check_local_view().unwrap(), None);

    // The server accepts the import group: the change stays after a sync.
    let mut srv = server();
    sync(&mut s, &mut srv, T0 + 1_000);
    assert_eq!(
        s.note("t/merge:t1").unwrap().note.note_type(),
        NoteType::Occlusion
    );
    assert_eq!(history(&s, "t/merge:b1:c1"), b1_history);
}

/// A type change by the learner alone is a learner edit, not a whole-note
/// conflict: an unchanged package keeps it, the package's field changes
/// still merge per field, and importing the same package again writes
/// nothing. The learner's card, which the package does not order, goes
/// after the package's cards. Found by the core_import fuzz target.
#[test]
fn a_type_change_by_the_learner_is_kept_without_a_conflict() {
    let (mut s, _clock) = new_store();
    let v1 = v(r#"
  - {id: n1, type: prompt_response, prompt: P, answer: A}
  - {id: n2, type: prompt_response, prompt: Q, answer: B}
"#);
    import(&mut s, &v1, &ImportChoices::default());
    let mut n = s.note("t/merge:n1").unwrap().note;
    n.body = deck::NoteBody::Cloze(deck::Cloze {
        text: vec![deck::Part::html(r#"P <span data-cloze="c1">A</span>"#)],
        extra: None,
        typed: false,
    });
    s.edit_note("t/merge:n1", n, &Default::default(), &Default::default())
        .unwrap();

    // n2 changes in the package. n1 gets a reverse, a field that the
    // learner's cloze note does not have: it is not merged in.
    let v2 = prepare(&v(r#"
  - {id: n1, type: prompt_response, prompt: P, answer: A, reverse: R}
  - {id: n2, type: prompt_response, prompt: Q, answer: B2}
"#));
    for round in 0..2 {
        let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
        assert!(
            pv.updated.iter().all(|u| u.note_id != "n1"),
            "round {round}: {:?}",
            pv.updated
        );
        if round == 1 {
            assert_eq!(pv.events, 0, "{pv:?}");
        }
        let rec = s.device().record(&inza_core::sync::types::RecordKey::new(
            inza_core::schema::NOTE,
            "t/merge:n1",
        ));
        let reverse = rec.unwrap().unwrap();
        let reverse = reverse.value(inza_core::schema::note::REVERSE);
        assert!(
            reverse.is_none_or(inza_core::codec::is_null),
            "round {round}: a prompt_response field in a cloze note"
        );
        s.apply_import(&v2, &ImportChoices::default()).unwrap();
        assert_eq!(
            s.note("t/merge:n1").unwrap().note.note_type(),
            NoteType::Cloze
        );
        // After the 3 cards of the package.
        assert_eq!(row(&mut s, "t/merge:n1:c1").position, 3);
        assert_eq!(answer_of(&s, "t/merge:n2"), "B2");
    }
}

#[test]
fn new_card_order_follows_the_latest_package() {
    let (mut s, _clock) = new_store();
    let note =
        |id: &str| format!("  - {{id: {id}, type: prompt_response, prompt: {id}, answer: A}}\n");
    import(
        &mut s,
        &v(&["o1", "o2", "o3"].map(note).concat()),
        &ImportChoices::default(),
    );
    answer(&mut s, "t/merge:o1:", Grade::Easy);
    let o1 = snapshot(&mut s, &["t/merge:o1:"]);
    let v2 = v(&["o3", "o4", "o2", "o1"].map(note).concat());
    // A new position is not a content update.
    let pv = s
        .preview_import(&prepare(&v2), &ImportChoices::default())
        .unwrap();
    assert!(pv.updated.is_empty(), "{pv:#?}");
    assert_eq!(pv.added, ["o4"]);
    let mut unchanged = pv.unchanged.clone();
    unchanged.sort();
    assert_eq!(unchanged, ["o1", "o2", "o3"]);
    import(&mut s, &v2, &ImportChoices::default());
    assert_eq!(
        queue_ids(&mut s, &all()),
        ["t/merge:o3:", "t/merge:o4:", "t/merge:o2:"]
    );
    assert_eq!(snapshot(&mut s, &["t/merge:o1:"]), o1);
}

/// The package's new cards come first, in package order; the new cards
/// of notes the learner created follow them, in the order they had, also
/// when a new package has more cards than the last.
#[test]
fn learner_cards_follow_the_package_cards() {
    let (mut s, _clock) = new_store();
    let note =
        |id: &str| format!("  - {{id: {id}, type: prompt_response, prompt: {id}, answer: A}}\n");
    import(
        &mut s,
        &v(&["p1", "p2"].map(note).concat()),
        &ImportChoices::default(),
    );
    for id in ["z-first", "a-second"] {
        s.create_note(D, basic(id, "Q", "A"), &Default::default())
            .unwrap();
    }
    let v2 = v(&["p0", "p1", "p2", "p3"].map(note).concat());
    import(&mut s, &v2, &ImportChoices::default());
    let want = [
        "t/merge:p0:",
        "t/merge:p1:",
        "t/merge:p2:",
        "t/merge:p3:",
        "t/merge:z-first:",
        "t/merge:a-second:",
    ];
    assert_eq!(queue_ids(&mut s, &all()), want);
    // The same package again writes nothing.
    let pv = s
        .preview_import(&prepare(&v2), &ImportChoices::default())
        .unwrap();
    assert_eq!(pv.events, 0, "{pv:#?}");
    // A smaller package: the notes it left out (kept) and the learner's
    // follow its cards, in their order.
    import(
        &mut s,
        &v(&["p3", "p1"].map(note).concat()),
        &ImportChoices::default(),
    );
    assert_eq!(
        queue_ids(&mut s, &all()),
        [
            "t/merge:p3:",
            "t/merge:p1:",
            "t/merge:p0:",
            "t/merge:p2:",
            "t/merge:z-first:",
            "t/merge:a-second:"
        ]
    );
    // A card that the import deletes (p0 is a cloze now) does not count:
    // the same package again writes nothing.
    let v3 = v(&format!(
        "{}  - {{id: p0, type: cloze, text: '<span data-cloze=\"c1\">A</span>'}}\n",
        note("p3")
    ));
    import(&mut s, &v3, &ImportChoices::default());
    assert_eq!(
        queue_ids(&mut s, &all()),
        [
            "t/merge:p3:",
            "t/merge:p0:c1",
            "t/merge:p1:",
            "t/merge:p2:",
            "t/merge:z-first:",
            "t/merge:a-second:"
        ]
    );
    let pv = s
        .preview_import(&prepare(&v3), &ImportChoices::default())
        .unwrap();
    assert_eq!(pv.events, 0, "{pv:#?}");
}

#[test]
fn a_matching_deck_id_with_another_title_imports_as_a_separate_deck() {
    let (mut s, _clock) = new_store();
    s.create_deck(Some("t/match"), "My deck").unwrap();
    let own = s
        .create_note("t/match", basic("mine", "q", "a"), &Default::default())
        .unwrap();
    let v1 = prepare(&package(
        "t/match",
        "Package deck",
        "  - {id: p1, type: prompt_response, prompt: P, answer: A}\n",
    ));
    let pv = s.preview_import(&v1, &ImportChoices::default()).unwrap();
    assert!(pv.target.title_differs);
    assert_eq!(pv.target.default_mode, TargetMode::Separate);
    assert_eq!(pv.target.deck_id, "t/match~2");
    let r = s.apply_import(&v1, &ImportChoices::default()).unwrap();
    assert_eq!(r.deck_id, "t/match~2");
    assert_eq!(
        s.deck("t/match~2").unwrap().package_id.as_deref(),
        Some("t/match")
    );
    let mine: Vec<String> = s
        .deck_notes("t/match", true)
        .unwrap()
        .into_iter()
        .map(|n| n.key)
        .collect();
    assert_eq!(mine, [own]);

    // A later import of that ID updates the separate deck by default.
    let v2 = prepare(&package(
        "t/match",
        "Package deck",
        "  - {id: p1, type: prompt_response, prompt: P, answer: A}\n  - {id: p2, type: prompt_response, prompt: Q, answer: B}\n",
    ));
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    assert_eq!(pv.target.candidates.len(), 2);
    assert_eq!(
        (pv.target.mode.clone(), pv.target.deck_id.as_str()),
        (TargetMode::Update, "t/match~2")
    );
    s.apply_import(&v2, &ImportChoices::default()).unwrap();
    assert_eq!(s.deck_notes("t/match~2", false).unwrap().len(), 2);
    assert_eq!(s.deck_notes("t/match", false).unwrap().len(), 1);
    assert_eq!(s.decks().unwrap().len(), 2);

    // The learner can still pick the deck to update.
    let pick = ImportChoices {
        target: DeckTarget::Update {
            deck_id: Some("t/match".into()),
        },
        ..Default::default()
    };
    let pv = s.preview_import(&v2, &pick).unwrap();
    assert_eq!(pv.target.deck_id, "t/match");
    assert_eq!(pv.added, ["p1", "p2"]);

    // Update without a deck ID updates the deck that matches the package
    // best (here the separate deck with the package's title), also in JSON
    // (`{"mode": "update"}`).
    let pick: ImportChoices = serde_json::from_str(r#"{"target": {"mode": "update"}}"#).unwrap();
    let pv = s.preview_import(&v2, &pick).unwrap();
    assert_eq!(pv.target.mode, TargetMode::Update);
    assert_eq!(pv.target.deck_id, "t/match~2");
    // A package that matches no deck has nothing to update.
    let other = prepare(&package(
        "t/other",
        "Other",
        "  - {id: o1, type: prompt_response, prompt: a, answer: b}\n",
    ));
    assert!(s.preview_import(&other, &pick).is_err());
}

/// A note larger than one sync event (512 KiB, SYNC §8.6) is refused at
/// the preview, which names it; nothing is written.
#[test]
fn a_note_over_512_kib_is_refused_at_the_preview() {
    let (mut s, _clock) = new_store();
    // 525,000 bytes: just over 512 KiB (524,288).
    let big = "word ".repeat(105_000);
    let notes = format!(
        "  - {{id: small, type: prompt_response, prompt: Q, answer: A}}\n  - {{id: huge-one, type: prompt_response, prompt: Q, answer: '{big}'}}\n"
    );
    let p = prepare(&package("me/big", "Big", &notes));
    let e = s.preview_import(&p, &Default::default()).unwrap_err();
    assert!(matches!(e, inza_core::Error::Invalid(_)), "{e:?}");
    let m = e.to_string();
    assert!(m.contains("`huge-one`") && !m.contains("`small`"), "{m}");
    assert!(s.apply_import(&p, &Default::default()).is_err());
    assert!(s.decks().unwrap().is_empty());
}

/// An accepted rename moves each card's scheduling and history to the card
/// of the new note with the same variant ID, not the same position: the
/// note lists c2 before c1, and only c2 was answered.
#[test]
fn an_accepted_rename_matches_cards_by_variant_id() {
    let (mut s, _clock) = new_store();
    let text = r#"'<span data-cloze="c2">A</span> <span data-cloze="c1">B</span>'"#;
    import(
        &mut s,
        &v(&format!("  - {{id: old, type: cloze, text: {text}}}\n")),
        &ImportChoices::default(),
    );
    answer(&mut s, "t/merge:old:c2", Grade::Easy);
    let old_c2 = row(&mut s, "t/merge:old:c2");
    let old_c2_history = history(&s, "t/merge:old:c2");
    let v2 = prepare(&v(&format!("  - {{id: new, type: cloze, text: {text}}}\n")));
    let r = s.apply_import(&v2, &ImportChoices::default()).unwrap();
    assert_eq!(r.preview.renames.len(), 1);
    assert!(r.preview.renames[0].accepted);
    let new_c2 = row(&mut s, "t/merge:new:c2");
    assert_eq!(
        (new_c2.phase, new_c2.due, new_c2.reps, new_c2.interval_days),
        (old_c2.phase, old_c2.due, old_c2.reps, old_c2.interval_days)
    );
    assert_eq!(history(&s, "t/merge:new:c2"), old_c2_history);
    assert_eq!(phase(&mut s, "t/merge:new:c1"), Phase::New);
    assert!(history(&s, "t/merge:new:c1").is_empty());
}

/// A card archived by an earlier import (its variant was removed) comes
/// back when the package has the variant again: listed as restored, live,
/// with the schedule and history it had.
#[test]
fn an_archived_card_is_restored_when_its_variant_returns() {
    let (mut s, _clock) = new_store();
    let with = "  - {id: r, type: prompt_response, prompt: P, answer: A, reverse: A}\n";
    let without = "  - {id: r, type: prompt_response, prompt: P, answer: A}\n";
    let rev = "t/merge:r:reverse";
    import(&mut s, &v(with), &ImportChoices::default());
    answer(&mut s, rev, Grade::Good);
    let before = snapshot(&mut s, &[rev]);
    let h = history(&s, rev);

    import(&mut s, &v(without), &ImportChoices::default());
    assert_eq!(s.card(rev).unwrap().status, RecordStatus::Archived);

    let v3 = prepare(&v(with));
    let pv = s.preview_import(&v3, &ImportChoices::default()).unwrap();
    assert_eq!(pv.cards.restored, [rev.to_string()], "{:#?}", pv.cards);
    assert!(pv.cards.new.is_empty(), "{:#?}", pv.cards);
    s.apply_import(&v3, &ImportChoices::default()).unwrap();
    assert_eq!(s.card(rev).unwrap().status, RecordStatus::Live);
    assert_eq!(snapshot(&mut s, &[rev]), before);
    assert_eq!(history(&s, rev), h);
}

/// A note that an earlier import removed (Remove) and that the package
/// contains again is updated and restored: its answered card keeps its
/// schedule, its never answered card is new again.
#[test]
fn a_removed_note_comes_back_when_the_package_has_it_again() {
    let (mut s, _clock) = new_store();
    let m1 = r#"  - {id: m1, type: cloze, text: '<span data-cloze="c1">A</span> <span data-cloze="c2">B</span>'}
"#;
    let k1 = "  - {id: k1, type: prompt_response, prompt: K, answer: A}\n";
    import(&mut s, &v(&format!("{m1}{k1}")), &ImportChoices::default());
    answer(&mut s, "t/merge:m1:c1", Grade::Good);
    let c1 = snapshot(&mut s, &["t/merge:m1:c1"]);
    let h = history(&s, "t/merge:m1:c1");
    let remove = ImportChoices {
        missing: [("m1".to_string(), MissingChoice::Remove)].into(),
        ..Default::default()
    };
    import(&mut s, &v(k1), &remove);
    assert_eq!(s.note("t/merge:m1").unwrap().status, RecordStatus::Archived);

    let v3 = prepare(&v(&format!("{m1}{k1}")));
    let pv = s.preview_import(&v3, &ImportChoices::default()).unwrap();
    let u = pv
        .updated
        .iter()
        .find(|u| u.note_id == "m1")
        .unwrap_or_else(|| panic!("m1 not updated: {pv:#?}"));
    assert!(u.restored, "{u:#?}");
    s.apply_import(&v3, &ImportChoices::default()).unwrap();
    assert_eq!(s.note("t/merge:m1").unwrap().status, RecordStatus::Live);
    assert_eq!(snapshot(&mut s, &["t/merge:m1:c1"]), c1);
    assert_eq!(history(&s, "t/merge:m1:c1"), h);
    let c2 = row(&mut s, "t/merge:m1:c2");
    assert_eq!((c2.status, c2.phase), (RecordStatus::Live, Phase::New));
    assert_eq!(s.device().check_local_view().unwrap(), None);
}

/// A deleted note that comes back with its deck, or by a restore, merges
/// per field against the base of its tombstone: the learner's last edits
/// stay, and a field both changed is a conflict (DECK §11 Learner edits).
#[test]
fn a_deleted_note_that_comes_back_merges_with_its_base() {
    let (mut s, _clock) = new_store();
    import(
        &mut s,
        &v(r#"
  - {id: a, type: prompt_response, prompt: P, answer: A}
  - {id: b, type: prompt_response, prompt: P, answer: A}
"#),
        &ImportChoices::default(),
    );
    set_answer(&mut s, "t/merge:a", "LA");
    set_answer(&mut s, "t/merge:b", "LB");
    let v2 = v(r#"
  - {id: a, type: prompt_response, prompt: P2, answer: A}
  - {id: b, type: prompt_response, prompt: P2, answer: B2}
"#);
    let check = |s: &mut Store, choices: &ImportChoices, note: &str, answer: &str| {
        let p = prepare(&v2);
        let pv = s.preview_import(&p, choices).unwrap();
        let u = pv
            .updated
            .iter()
            .find(|u| u.note_id == note)
            .unwrap_or_else(|| panic!("{note} not updated: {pv:#?}"));
        assert!(u.restored, "{u:#?}");
        assert_eq!(u.package_fields, ["prompt"], "{u:#?}");
        let conflicts: Vec<&str> = u.conflicts.iter().map(|c| c.field.as_str()).collect();
        assert_eq!(conflicts, if note == "b" { vec!["answer"] } else { vec![] });
        s.apply_import(&p, choices).unwrap();
        let k = format!("{D}:{note}");
        assert_eq!(s.note(&k).unwrap().status, RecordStatus::Live);
        assert_eq!(answer_of(s, &k), answer);
        assert_eq!(
            pr(&s.note(&k).unwrap().note).prompt[0].html.as_deref(),
            Some("P2")
        );
    };
    // With its deck.
    s.delete_deck(D).unwrap();
    check(&mut s, &ImportChoices::default(), "a", "LA");
    // A note the learner deleted, restored by choice.
    let (mut s2, _clock2) = new_store();
    import(
        &mut s2,
        &v(r#"
  - {id: b, type: prompt_response, prompt: P, answer: A}
"#),
        &ImportChoices::default(),
    );
    set_answer(&mut s2, "t/merge:b", "LB");
    s2.delete_note("t/merge:b").unwrap();
    let restore = ImportChoices {
        restore_deleted: ["b".to_string()].into(),
        ..Default::default()
    };
    check(&mut s2, &restore, "b", "LB");
    assert_eq!(s2.device().check_local_view().unwrap(), None);
}

/// A deck field that the learner and the package both changed, to
/// different values, is a conflict in the preview, with the base; the
/// default keeps the learner version (ABOUT Re-import).
#[test]
fn deck_fields_changed_on_both_sides_are_conflicts() {
    let (mut s, _clock) = new_store();
    let pkg = |description: &str, license: &str| {
        let mut f = v("  - {id: a, type: prompt_response, prompt: P, answer: A}\n");
        f.insert(
            "deck.yaml".into(),
            format!(
                "format: open-deck\nid: {D}\ntitle: Merge\ndescription: {description}\nlicense: {license}\n"
            )
            .into_bytes(),
        );
        f
    };
    import(&mut s, &pkg("D1", "L1"), &ImportChoices::default());
    let edit = inza_core::DeckEdit {
        description: Some(Some("Mine".into())),
        license: Some(Some("L1 mine".into())),
        ..Default::default()
    };
    s.edit_deck(D, &edit).unwrap();
    // The package changes the description only; both change the license.
    let v2 = prepare(&pkg("D1", "L2"));
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    assert!(pv.deck_fields.is_empty(), "{pv:#?}");
    assert_eq!(pv.deck_conflicts.len(), 1, "{pv:#?}");
    let c = &pv.deck_conflicts[0];
    assert_eq!(c.field, "license");
    assert_eq!(
        (c.base.clone(), c.learner.clone(), c.package.clone()),
        ("L1".into(), "L1 mine".into(), "L2".into())
    );
    assert_eq!(c.chosen, Pick::Learner);
    let take = ImportChoices {
        deck_conflicts: [("license".to_string(), Pick::Package)].into(),
        ..Default::default()
    };
    assert_eq!(
        s.preview_import(&v2, &take).unwrap().deck_conflicts[0].chosen,
        Pick::Package
    );
    s.apply_import(&v2, &ImportChoices::default()).unwrap();
    let d = s.deck(D).unwrap();
    assert_eq!(
        (d.description.as_deref(), d.license.as_deref()),
        (Some("Mine"), Some("L1 mine"))
    );
    // The kept value is still a learner edit: a third package that changes
    // it again is a conflict again; taken, the package value wins.
    let v3 = prepare(&pkg("D1", "L3"));
    let pv = s.preview_import(&v3, &take).unwrap();
    assert_eq!(pv.deck_conflicts[0].base, "L2");
    s.apply_import(&v3, &take).unwrap();
    assert_eq!(s.deck(D).unwrap().license.as_deref(), Some("L3"));
}

/// An update replaces an asset whose bytes changed and removes an asset
/// that no note references any more; the preview lists both with sizes.
#[test]
fn assets_are_replaced_and_removed() {
    let (mut s, _clock) = new_store();
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/assets");
    let a1 = image_bytes();
    let a2 = std::fs::read(fixtures.join("still.webp")).unwrap();
    let b = std::fs::read(fixtures.join("still.png")).unwrap();
    assert_ne!(a1, a2);
    let note = |media: &str| {
        format!(
            r#"  - id: pic
    type: prompt_response
    prompt:
      - html: P
        media:
{media}    answer: A
"#
        )
    };
    let a_ref = "          - {kind: image, src: assets/images/a.webp, alt: A}\n";
    let b_ref = "          - {kind: image, src: assets/images/b.png, alt: B}\n";
    let mut v1 = v(&note(&format!("{a_ref}{b_ref}")));
    v1.insert("assets/images/a.webp".into(), a1);
    v1.insert("assets/images/b.png".into(), b.clone());
    import(&mut s, &v1, &ImportChoices::default());
    assert_eq!(s.note("t/merge:pic").unwrap().assets.len(), 2);

    let mut v2 = v(&note(a_ref));
    v2.insert("assets/images/a.webp".into(), a2.clone());
    let v2 = prepare(&v2);
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    let change = |path: &str, size: usize| AssetChange {
        path: path.into(),
        size: size as u64,
    };
    assert!(pv.assets.added.is_empty(), "{:#?}", pv.assets);
    assert_eq!(
        pv.assets.replaced,
        [change("assets/images/a.webp", a2.len())]
    );
    assert_eq!(pv.assets.removed, [change("assets/images/b.png", b.len())]);
    s.apply_import(&v2, &ImportChoices::default()).unwrap();
    let n = s.note("t/merge:pic").unwrap();
    let paths: Vec<&String> = n.assets.keys().collect();
    assert_eq!(paths, ["assets/images/a.webp"]);
    let sha = &v2.assets["assets/images/a.webp"].sha256;
    assert_eq!(&n.assets["assets/images/a.webp"].sha256, sha);
    assert_eq!(s.get_media(sha).unwrap(), Some(a2.clone()));
    assert!(s.missing_media().unwrap().is_empty());

    // An archived note still references its assets (SYNC §10): a later
    // import does not list them as removed.
    let extra = "  - {id: extra, type: prompt_response, prompt: [{media: [{kind: image, src: assets/images/b.png, alt: B}]}], answer: A}\n";
    let mut v3 = v(&format!("{}{extra}", note(a_ref)));
    v3.insert("assets/images/a.webp".into(), a2.clone());
    v3.insert("assets/images/b.png".into(), b.clone());
    import(&mut s, &v3, &ImportChoices::default());
    let remove = ImportChoices {
        all_missing: Some(MissingChoice::Remove),
        ..Default::default()
    };
    let pv = s.preview_import(&v2, &remove).unwrap();
    assert!(pv.assets.removed.is_empty(), "{:#?}", pv.assets);
    s.apply_import(&v2, &remove).unwrap();
    assert_eq!(
        s.note("t/merge:extra").unwrap().status,
        RecordStatus::Archived
    );
    let pv = s.preview_import(&v2, &ImportChoices::default()).unwrap();
    assert!(pv.assets.removed.is_empty(), "{:#?}", pv.assets);
}

/// A note the learner created with an ID the package also has: the whole
/// note is one conflict. By default the learner version stays; with the
/// package version the note gets a base, so a later package change to
/// another field merges without a conflict.
#[test]
fn a_learner_note_with_a_package_id_is_one_conflict() {
    let (mut s, _clock) = new_store();
    import(
        &mut s,
        &v("  - {id: p1, type: prompt_response, prompt: P, answer: A}\n"),
        &ImportChoices::default(),
    );
    for id in ["x1", "x2"] {
        s.create_note(D, basic(id, "mine q", "mine a"), &Default::default())
            .unwrap();
    }
    let v2 = prepare(&v(r#"
  - {id: p1, type: prompt_response, prompt: P, answer: A}
  - {id: x1, type: prompt_response, prompt: Q2, answer: A2}
  - {id: x2, type: prompt_response, prompt: Q2, answer: A2}
"#));
    let choices = ImportChoices {
        note_conflicts: [("x2".to_string(), Pick::Package)].into(),
        ..Default::default()
    };
    let pv = s.preview_import(&v2, &choices).unwrap();
    let created: Vec<(&str, &str, Pick)> = pv
        .learner_created
        .iter()
        .map(|u| {
            assert_eq!(u.conflicts.len(), 1, "{u:#?}");
            (
                u.note_id.as_str(),
                u.conflicts[0].field.as_str(),
                u.conflicts[0].chosen,
            )
        })
        .collect();
    assert_eq!(
        created,
        [("x1", "*", Pick::Learner), ("x2", "*", Pick::Package)]
    );
    s.apply_import(&v2, &choices).unwrap();
    assert_eq!(answer_of(&s, "t/merge:x1"), "mine a");
    assert_eq!(answer_of(&s, "t/merge:x2"), "A2");
    let x2 = s.note("t/merge:x2").unwrap();
    assert!(x2.imported);
    assert_eq!(pr(&x2.note).prompt[0].html.as_deref(), Some("Q2"));

    let v3 = prepare(&v(r#"
  - {id: p1, type: prompt_response, prompt: P, answer: A}
  - {id: x1, type: prompt_response, prompt: Q2, answer: A2}
  - {id: x2, type: prompt_response, prompt: Q2, answer: A2, hint: H}
"#));
    let pv = s.preview_import(&v3, &ImportChoices::default()).unwrap();
    assert!(
        pv.learner_created.iter().all(|u| u.note_id != "x2"),
        "{pv:#?}"
    );
    let u = pv
        .updated
        .iter()
        .find(|u| u.note_id == "x2")
        .unwrap_or_else(|| panic!("x2 not updated: {pv:#?}"));
    assert_eq!(u.package_fields, ["hint"]);
    assert!(u.conflicts.is_empty(), "{u:#?}");
    s.apply_import(&v3, &ImportChoices::default()).unwrap();
    let x2 = s.note("t/merge:x2").unwrap().note;
    assert_eq!(pr(&x2).hint.as_ref().unwrap()[0].html.as_deref(), Some("H"));
    assert_eq!(pr(&x2).answer[0].html.as_deref(), Some("A2"));
}

/// Formatting-only changes (comments, key order, flow or block style,
/// quoting) are not changes: no update and no event.
#[test]
fn a_formatting_only_change_is_no_update() {
    let (mut s, _clock) = new_store();
    import(
        &mut s,
        &v(r#"
  - {id: f1, type: prompt_response, prompt: P, answer: A, hint: H, tags: [x, y]}
  - {id: f2, type: cloze, text: '<span data-cloze="c1">A</span> B', extra: E}
"#),
        &ImportChoices::default(),
    );
    let mut f = deck::Files::new();
    f.insert(
        "deck.yaml".into(),
        format!("# The same deck.\ntitle: Merge\nid: {D}\nformat: open-deck\n").into_bytes(),
    );
    f.insert(
        "notes/notes.yaml".into(),
        br#"# Comments, key order, block style, and other quotes.
notes:
  - answer: A  # the answer
    tags:
      - x
      - y
    hint: "H"
    prompt: P
    type: prompt_response
    id: f1

  - extra: E
    text: "<span data-cloze=\"c1\">A</span> B"
    type: cloze
    id: f2
"#
        .to_vec(),
    );
    let pv = s
        .preview_import(&prepare(&f), &ImportChoices::default())
        .unwrap();
    assert!(pv.added.is_empty() && pv.updated.is_empty(), "{pv:#?}");
    assert_eq!(pv.unchanged, ["f1", "f2"]);
    assert!(pv.deck_fields.is_empty(), "{pv:#?}");
    assert_eq!(pv.events, 0, "{pv:#?}");
}
