//! Export (DECK §11 Source of truth): a stored deck, with learner edits and
//! learner notes, written as a package keeps every deck, note, cloze, and
//! mask ID; `personal` only when the learner includes it.

mod common;

use std::collections::BTreeSet;

use common::*;
use inza_core::{ExportOptions, ImportChoices, Store};

const NOTES: &str = r#"
  - {id: r, type: prompt_response, prompt: front, answer: back, reverse: back}
  - {id: z, type: cloze, text: '<span data-cloze="c3">A</span> and <span data-cloze="c1">B</span>'}
  - id: o
    type: occlusion
    image: {src: assets/images/i.webp, alt: An image}
    masks:
      - {id: m-b, answer: B, shapes: [{kind: rect, x: 0, y: 0, w: 1, h: 1}]}
      - {id: m-a, answer: A, shapes: [{kind: ellipse, x: 0, y: 0, w: 1, h: 1}]}
"#;

/// `(note key, [card IDs in card order])` of every live note of a deck.
fn identities(s: &Store, deck: &str) -> BTreeSet<(String, Vec<String>)> {
    s.deck_notes(deck, false)
        .unwrap()
        .into_iter()
        .map(|n| {
            let cards = s
                .note_cards(&n.key)
                .unwrap()
                .into_iter()
                .map(|c| c.id)
                .collect();
            (n.key, cards)
        })
        .collect()
}

#[test]
fn export_keeps_every_id_and_personal_only_on_request() {
    let (mut s, _clock) = new_store();
    let mut files = package("t/exp", "Export", NOTES);
    files.insert("assets/images/i.webp".into(), image_bytes());
    import(&mut s, &files, &ImportChoices::default());
    // Learner changes: an edit with `personal`, and an own note.
    let mut n = s.note("t/exp:r").unwrap().note;
    n.personal = Some(vec![inza_core::deck::Part::html("my mnemonic")]);
    s.edit_note("t/exp:r", n, &Default::default(), &Default::default())
        .unwrap();
    set_answer(&mut s, "t/exp:r", "learner back");
    s.create_note(
        "t/exp",
        cloze("own", r#"<span data-cloze="k9">x</span>"#),
        &Default::default(),
    )
    .unwrap();
    let ids = identities(&s, "t/exp");
    assert!(ids.contains(&(
        "t/exp:o".to_string(),
        vec!["t/exp:o:m-b".to_string(), "t/exp:o:m-a".to_string()]
    )));
    assert!(ids.contains(&(
        "t/exp:z".to_string(),
        vec!["t/exp:z:c3".to_string(), "t/exp:z:c1".to_string()]
    )));

    for include_personal in [false, true] {
        let out = s
            .export_files("t/exp", &ExportOptions { include_personal })
            .unwrap();
        let (mut fresh, _c) = new_store();
        let r = import(&mut fresh, &out, &ImportChoices::default());
        assert_eq!(r.deck_id, "t/exp");
        assert_eq!(identities(&fresh, "t/exp"), ids);
        assert_eq!(fresh.deck("t/exp").unwrap().title, "Export");
        let personal = fresh.note("t/exp:r").unwrap().note.personal;
        assert_eq!(personal.is_some(), include_personal);
        // The export has the learner's answer, not the package base.
        assert_eq!(answer_of(&fresh, "t/exp:r"), "learner back");
        assert!(fresh.missing_media().unwrap().is_empty());
    }

    // The export imports back into the same deck without changing cards.
    // The learner's own note has no base: one whole-note conflict.
    let out = s.export_files("t/exp", &Default::default()).unwrap();
    let pv = s
        .preview_import(&prepare(&out), &ImportChoices::default())
        .unwrap();
    assert!(pv.added.is_empty() && pv.updated.is_empty(), "{pv:#?}");
    let created: Vec<&str> = pv
        .learner_created
        .iter()
        .map(|u| u.note_id.as_str())
        .collect();
    assert_eq!(created, ["own"]);
    assert!(pv.cards.new.is_empty() && pv.cards.archived.is_empty() && pv.cards.deleted.is_empty());
    s.apply_import(&prepare(&out), &ImportChoices::default())
        .unwrap();
    assert_eq!(identities(&s, "t/exp"), ids);
    assert!(s.note("t/exp:r").unwrap().note.personal.is_some());
}
