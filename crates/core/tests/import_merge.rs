//! Re-import rules of DECK_DESIGN §11 (Import and update, Learner edits,
//! Cards, Deck matching) on small packages, one contract per test. The
//! DECK §13 walk-through is in `import_study.rs`.

mod common;

use std::collections::BTreeMap;

use common::*;
use inza_core::deck::{self, NoteType};
use inza_core::import::{DeckTarget, MissingChoice, Pick, TargetMode};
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
}

#[test]
fn missing_notes_keep_remove_and_restore() {
    let (mut s, _clock) = new_store();
    let v1 = v(r#"
  - {id: m1, type: cloze, text: '<span data-cloze="c1">A</span> <span data-cloze="c2">B</span>'}
  - {id: m2, type: prompt_response, prompt: P, answer: A}
  - {id: k1, type: prompt_response, prompt: K, answer: A}
"#);
    import(&mut s, &v1, &ImportChoices::default());
    answer(&mut s, "t/merge:m1:c1", Grade::Good);
    let c1 = snapshot(&mut s, &["t/merge:m1:c1"]);
    let own = s
        .create_note(D, basic("", "own", "note"), &Default::default())
        .unwrap();

    let v2 = prepare(&v(
        "  - {id: k1, type: prompt_response, prompt: K, answer: A}\n",
    ));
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

    // Remembered Keep is not asked again, even with Remove for all.
    let all_remove = ImportChoices {
        all_missing: Some(MissingChoice::Remove),
        ..Default::default()
    };
    let pv = s.preview_import(&v2, &all_remove).unwrap();
    assert_eq!(pv.missing.len(), 1);
    assert_eq!(
        (
            pv.missing[0].note_id.as_str(),
            pv.missing[0].remembered,
            pv.missing[0].choice
        ),
        ("m2", true, MissingChoice::Keep)
    );
    s.apply_import(&v2, &all_remove).unwrap();
    assert_eq!(s.note("t/merge:m2").unwrap().status, RecordStatus::Live);

    // A removed note can be restored with its cards' scheduling and history.
    let ch = s.restore_note("t/merge:m1").unwrap();
    assert_eq!(ch.restored.len(), 2, "{ch:?}");
    assert_eq!(snapshot(&mut s, &["t/merge:m1:c1"]), c1);
    assert_eq!(phase(&mut s, "t/merge:m1:c2"), Phase::New);
    assert_eq!(s.device().check_local_view().unwrap(), None);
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
"#),
        &ImportChoices::default(),
    );
    for c in ["t/merge:t1:c1", "t/merge:b1:", "t/merge:e1:"] {
        answer(&mut s, c, Grade::Easy);
    }
    set_answer(&mut s, "t/merge:e1", "L");
    let before = snapshot(&mut s, &["t/merge:t1:c1", "t/merge:b1:", "t/merge:e1:"]);
    let b1_history = history(&s, "t/merge:b1:");

    let mut v2 = v(r#"
  - id: t1
    type: occlusion
    image: {src: assets/images/i.webp, alt: An image}
    masks:
      - {id: c1, answer: A, shapes: [{kind: rect, x: 0, y: 0, w: 1, h: 1}]}
      - {id: m9, answer: B, shapes: [{kind: rect, x: 0, y: 0, w: 1, h: 1}]}
  - {id: b1, type: cloze, text: '<span data-cloze="c1">A</span>'}
  - {id: e1, type: cloze, text: '<span data-cloze="c1">A</span>'}
"#);
    v2.insert("assets/images/i.webp".into(), image_bytes());
    let v2 = prepare(&v2);
    let choices = ImportChoices {
        type_maps: [(
            "b1".to_string(),
            BTreeMap::from([(String::new(), "c1".to_string())]),
        )]
        .into(),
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

    s.apply_import(&v2, &choices).unwrap();
    assert_eq!(
        s.note("t/merge:t1").unwrap().note.note_type(),
        NoteType::Occlusion
    );
    assert_eq!(s.card("t/merge:t1:c1").unwrap().status, RecordStatus::Live);
    assert_eq!(
        s.card("t/merge:t1:c2").unwrap().status,
        RecordStatus::Deleted
    );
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
/// nothing (the learner's card keeps its position). Found by the
/// core_import fuzz target.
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
    let pos = row(&mut s, "t/merge:n1:c1").position;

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
        assert_eq!(row(&mut s, "t/merge:n1:c1").position, pos);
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
    import(
        &mut s,
        &v(&["o3", "o4", "o2", "o1"].map(note).concat()),
        &ImportChoices::default(),
    );
    assert_eq!(
        queue_ids(&mut s, &all()),
        ["t/merge:o3:", "t/merge:o4:", "t/merge:o2:"]
    );
    assert_eq!(snapshot(&mut s, &["t/merge:o1:"]), o1);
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
    let big = "word ".repeat(120_000);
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
