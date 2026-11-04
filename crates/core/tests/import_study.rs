//! Imports the DECK_DESIGN §13 example, studies it, edits it as the
//! learner, and imports a changed package: merge, conflicts, renames,
//! missing and deleted notes, archived cards, assets, export.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use inza_core::deck::{self, Files};
use inza_core::import::{self, MissingChoice, Pick, TargetMode};
use inza_core::render::Side;
use inza_core::sched::{Grade, Phase};
use inza_core::sync::sim::TestEnv;
use inza_core::{ImportChoices, RecordStatus, Store, StudyFilter};

/// 2026-01-01 12:00 UTC.
const T0: i64 = 1_767_268_800_000;
const DAY: i64 = 86_400_000;

fn fixture() -> Files {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi");
    deck::load_dir(dir).expect("fixture package")
}

fn store(clock: &Arc<AtomicI64>) -> Store {
    Store::open_in_memory(TestEnv::new(clock.clone(), 7)).unwrap()
}

/// The fixture with changes an author made for a new version.
fn version_two() -> Files {
    let mut f = fixture();
    let notes = r#"notes:
  # oxygen: the answer changed (the learner changed it too: conflict).
  - {id: oxygen, type: prompt_response, prompt: "Symbol for oxygen?", answer: "O (element 8)"}

  # kaishi: the reverse card is removed.
  - id: kaishi-0002-私
    type: prompt_response
    tags: [jlpt/n5, pronoun]
    prompt:
      - html: 私
        language: ja
        media:
          - kind: audio
            src: assets/audio/watashi.mp3
            label: Word audio
            side: back
    answer:
      - label: Meaning
        html: I (polite, general)
      - label: Reading
        html: <ruby>私<rt>わたし</rt></ruby>
        language: ja
      - label: Example
        html: <mark>私</mark>はアンです。
        language: ja
        media:
          - kind: audio
            src: assets/audio/watashi-sentence.mp3
            label: Sentence audio
          - kind: image
            src: assets/images/jikosyoukai_man.webp
            alt: A man introducing himself to three people
      - label: Translation
        html: I am Ann.
      - label: Notes
        html: Can also be read わたくし (formal) and あたし (feminine).

  # wa-topic, renamed: same content, new ID.
  - id: wa-topic-v2
    type: cloze
    language: ja
    text:
      - html: 私<span data-cloze="c1">は</span>アンです。
        media:
          - kind: audio
            src: assets/audio/watashi-sentence.mp3
            side: back
    extra: は marks the topic of the sentence.

  # de-tisch: only the package changed the hint, and adds a tag.
  - id: de-tisch
    type: prompt_response
    tags: [german]
    prompt: table
    hint: Masculine noun
    answer:
      - html: '<span style="color: blue">der</span> Tisch'
        language: de
    typed: der Tisch

  # rust-move is gone (missing from the package).

  # The learner deleted this note; the package still has it.
  - id: rust-borrow-scope
    type: prompt_response
    prompt: |
      <p>Does this compile?</p>
      <pre><code data-language="rust">let r1 = &amp;s;
      let r2 = &amp;mut s;
      println!("{r1}");</code></pre>
    answer: No. <code>r1</code> is still used after the mutable borrow begins.

  # A new note.
  - {id: water, type: prompt_response, prompt: "Formula of water?", answer: "H<sub>2</sub>O"}
"#;
    f.insert("notes/0001-0250.yaml".into(), notes.as_bytes().to_vec());
    f
}

fn answer_all(s: &mut Store, filter: &StudyFilter, grade: Grade, max: usize) -> Vec<String> {
    let mut done = Vec::new();
    for _ in 0..max {
        let Some(e) = s.next_card(filter).unwrap() else {
            break;
        };
        s.answer(&e.card_id, grade, 3_000, filter).unwrap();
        done.push(e.card_id);
    }
    done
}

#[test]
fn import_study_reimport() {
    let clock = Arc::new(AtomicI64::new(T0));
    let mut s = store(&clock);

    // ---- first import ----
    let p = import::prepare(&fixture()).unwrap();
    let pv = s.preview_import(&p, &ImportChoices::default()).unwrap();
    assert_eq!(pv.target.mode, TargetMode::New);
    assert_eq!(pv.target.deck_id, "example/kaishi");
    assert_eq!(pv.added.len(), 6);
    assert_eq!(pv.cards.new.len(), 7);
    assert_eq!(pv.assets.added.len(), 3);
    let report = s.apply_import(&p, &ImportChoices::default()).unwrap();
    assert_eq!(report.deck_id, "example/kaishi");
    let deck_id = "example/kaishi";
    assert_eq!(s.deck(deck_id).unwrap().title, "Kaishi 1.5k");
    assert_eq!(s.deck_notes(deck_id, false).unwrap().len(), 6);
    assert!(s.missing_media().unwrap().is_empty());
    let kaishi = s.note("example/kaishi:kaishi-0002-私").unwrap();
    assert!(kaishi.imported);
    let audio = &kaishi.assets["assets/audio/watashi.mp3"];
    assert!(s.get_media(&audio.sha256).unwrap().is_some());

    // Importing the same package again changes nothing.
    let again = s.preview_import(&p, &ImportChoices::default()).unwrap();
    assert_eq!(again.target.mode, TargetMode::Update);
    assert!(
        again.added.is_empty() && again.updated.is_empty(),
        "{again:#?}"
    );
    assert_eq!(again.unchanged.len(), 6);
    assert_eq!(again.events, 0, "{again:#?}");

    // ---- study ----
    let all = StudyFilter::default();
    let q = s.queue(&all).unwrap();
    assert_eq!(q.counts.new, 7);
    // New cards follow the package order.
    assert_eq!(q.main[0].card_id, "example/kaishi:oxygen:");
    let shown = s.show_card("example/kaishi:oxygen:", Side::Front).unwrap();
    assert_eq!(shown.deck_title, "Kaishi 1.5k");
    assert!(
        serde_json::to_string(&shown.card)
            .unwrap()
            .contains("Symbol for oxygen?")
    );
    let back = s
        .show_card("example/kaishi:kaishi-0002-私:", Side::Back)
        .unwrap();
    assert!(back.media["assets/audio/watashi.mp3"].available);
    let json = serde_json::to_string(&back.card).unwrap();
    assert!(json.contains("\"front_size\":\"word\""), "{json}");

    // Answer every card Good (learning steps), then undo the last answer.
    let answered = answer_all(&mut s, &all, Grade::Good, 7);
    assert_eq!(answered.len(), 7);
    let last = answered.last().unwrap().clone();
    assert_eq!(s.undo_label().unwrap().as_deref(), Some("Answer"));
    s.undo().unwrap();
    assert!(
        s.card_history(&last)
            .unwrap()
            .iter()
            .all(|(_, _, _, live)| !live)
    );
    s.answer(&last, Grade::Good, 2_000, &all).unwrap();

    // A day later, the learning cards are due again; Good graduates them
    // (the default steps are 1 and 10 minutes: Good on a new card goes to
    // the last step, Good on the last step graduates). Each card once.
    clock.store(T0 + DAY, Ordering::Relaxed);
    let mut graduated = answer_all(&mut s, &all, Grade::Good, 20);
    graduated.sort();
    let mut first_day = answered.clone();
    first_day.sort();
    assert_eq!(graduated, first_day);
    let oxygen = s
        .search(&inza_core::SearchQuery {
            text: Some("oxygen".into()),
            ..Default::default()
        })
        .unwrap()
        .rows;
    assert_eq!(oxygen.len(), 1);
    let oxygen_before = oxygen[0].clone();
    assert_ne!(oxygen_before.phase, Phase::New);
    let reverse_id = "example/kaishi:kaishi-0002-私:reverse";
    assert!(!s.card_history(reverse_id).unwrap().is_empty());
    let wa_history = s.card_history("example/kaishi:wa-topic:c1").unwrap().len();
    assert!(wa_history > 0);

    // ---- learner edits ----
    let mut ox = s.note("example/kaishi:oxygen").unwrap().note;
    if let deck::NoteBody::PromptResponse(pr) = &mut ox.body {
        pr.answer = vec![deck::Part::html("O — my wording")];
    }
    s.edit_note(
        "example/kaishi:oxygen",
        ox,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let mut de = s.note("example/kaishi:de-tisch").unwrap().note;
    de.personal = Some(vec![deck::Part::html("der Tisch, die Tische")]);
    s.edit_note(
        "example/kaishi:de-tisch",
        de,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    s.change_tags(
        &["example/kaishi:kaishi-0002-私".into()],
        &["mine".into()],
        &["pronoun".into()],
    )
    .unwrap();
    let borrow_card = "example/kaishi:rust-borrow-scope:";
    let borrow_before = (
        card_row(&mut s, borrow_card),
        s.card_history(borrow_card).unwrap(),
    );
    s.delete_note("example/kaishi:rust-borrow-scope").unwrap();
    // The learner's own note is never affected by imports.
    let own = deck::Note {
        id: String::new(),
        tags: vec![],
        language: None,
        media: vec![],
        personal: None,
        body: deck::NoteBody::PromptResponse(deck::PromptResponse {
            prompt: vec![deck::Part::html("Symbol for gold?")],
            answer: vec![deck::Part::html("Au")],
            hint: None,
            typed: None,
            reverse: None,
        }),
    };
    let own_key = s.create_note(deck_id, own, &Default::default()).unwrap();

    // ---- re-import a changed package ----
    let p2 = import::prepare(&version_two()).unwrap();
    let pv = s.preview_import(&p2, &ImportChoices::default()).unwrap();
    assert_eq!(pv.target.mode, TargetMode::Update);
    assert_eq!(
        pv.added,
        vec!["wa-topic-v2".to_string(), "water".to_string()]
    );
    assert_eq!(pv.deleted, vec!["rust-borrow-scope".to_string()]);
    // A deleted note chosen for restore stays in the list (DECK §11
    // Preview), so the learner can take the restore back; it is restored.
    let restore = ImportChoices {
        restore_deleted: ["rust-borrow-scope".to_string()].into(),
        ..Default::default()
    };
    let pv_restore = s.preview_import(&p2, &restore).unwrap();
    assert_eq!(pv_restore.deleted, vec!["rust-borrow-scope".to_string()]);
    assert!(
        pv_restore
            .updated
            .iter()
            .any(|u| u.note_id == "rust-borrow-scope" && u.restored)
    );
    assert!(!pv.added.contains(&"rust-borrow-scope".to_string()));
    assert_eq!(pv.renames.len(), 1);
    assert_eq!(pv.renames[0].old_note, "wa-topic");
    assert!(pv.renames[0].accepted);
    assert_eq!(pv.missing.len(), 1);
    assert_eq!(pv.missing[0].note_id, "rust-move");
    assert_eq!(pv.missing[0].choice, MissingChoice::Keep);
    let ox_up = pv
        .updated
        .iter()
        .find(|u| u.note_id == "oxygen")
        .expect("oxygen update");
    assert_eq!(ox_up.conflicts.len(), 1);
    assert_eq!(ox_up.conflicts[0].field, "answer");
    assert_eq!(ox_up.conflicts[0].chosen, Pick::Learner);
    let de_up = pv
        .updated
        .iter()
        .find(|u| u.note_id == "de-tisch")
        .expect("de-tisch update");
    assert_eq!(de_up.package_fields, vec!["hint".to_string()]);
    assert_eq!(de_up.tags_added, vec!["german".to_string()]);
    assert!(de_up.conflicts.is_empty());
    let ka_up = pv
        .updated
        .iter()
        .find(|u| u.note_id == "kaishi-0002-私")
        .expect("kaishi update");
    assert_eq!(ka_up.package_fields, vec!["reverse".to_string()]);
    assert!(
        pv.cards.archived.contains(&reverse_id.to_string()),
        "{:#?}",
        pv.cards
    );
    assert!(pv.cards.remapped.contains(&(
        "example/kaishi:wa-topic:c1".into(),
        "example/kaishi:wa-topic-v2:c1".into()
    )));
    assert!(
        !pv.learner_created
            .iter()
            .any(|u| own_key.ends_with(&u.note_id))
    );

    let report = s.apply_import(&p2, &ImportChoices::default()).unwrap();
    assert_eq!(report.preview, pv);

    // Conflict defaulted to the learner version.
    let ox = s.note("example/kaishi:oxygen").unwrap();
    let deck::NoteBody::PromptResponse(pr) = &ox.note.body else {
        panic!()
    };
    assert_eq!(pr.answer[0].html.as_deref(), Some("O — my wording"));
    // Package-only change applied; personal kept; tags merged.
    let de = s.note("example/kaishi:de-tisch").unwrap();
    let deck::NoteBody::PromptResponse(pr) = &de.note.body else {
        panic!()
    };
    assert_eq!(
        pr.hint.as_ref().unwrap()[0].html.as_deref(),
        Some("Masculine noun")
    );
    assert_eq!(
        de.note.personal,
        Some(vec![deck::Part::html("der Tisch, die Tische")])
    );
    assert_eq!(de.note.tags, vec!["german".to_string()]);
    let ka = s.note("example/kaishi:kaishi-0002-私").unwrap();
    assert_eq!(
        ka.note.tags,
        vec!["jlpt/n5".to_string(), "mine".to_string()]
    );
    // The answered reverse card is archived with its history.
    let rev = s.card(reverse_id).unwrap();
    assert_eq!(rev.status, RecordStatus::Archived);
    assert!(!s.card_history(reverse_id).unwrap().is_empty());
    // The rename moved scheduling and history.
    assert_eq!(
        s.card_history("example/kaishi:wa-topic-v2:c1")
            .unwrap()
            .len(),
        wa_history
    );
    assert_eq!(
        s.note("example/kaishi:wa-topic").unwrap().status,
        RecordStatus::Archived
    );
    // Missing note kept and remembered.
    let rm = s.note("example/kaishi:rust-move").unwrap();
    assert_eq!(rm.status, RecordStatus::Live);
    assert!(rm.keep);
    // Deleted note skipped.
    assert_eq!(
        s.note("example/kaishi:rust-borrow-scope").unwrap().status,
        RecordStatus::Deleted
    );
    // New note added after; scheduling of kept cards unchanged.
    assert_eq!(
        s.card("example/kaishi:water:").unwrap().status,
        RecordStatus::Live
    );
    let ox_after = s
        .search(&inza_core::SearchQuery {
            text: Some("oxygen".into()),
            ..Default::default()
        })
        .unwrap()
        .rows;
    assert_eq!(
        (ox_after[0].phase, ox_after[0].due, ox_after[0].reps),
        (oxygen_before.phase, oxygen_before.due, oxygen_before.reps)
    );
    assert_eq!(s.note(&own_key).unwrap().status, RecordStatus::Live);

    // ---- a third import: the package became the new base; Remove archives ----
    let pv3 = s.preview_import(&p2, &ImportChoices::default()).unwrap();
    assert!(pv3.renames.is_empty());
    // The kept edit is still a learner edit, but the package did not change
    // the field since: no conflict, and no update.
    assert!(
        pv3.updated.iter().all(|u| u.conflicts.is_empty()),
        "{pv3:#?}"
    );
    assert!(
        pv3.updated.iter().all(|u| u.note_id != "oxygen"),
        "{pv3:#?}"
    );
    // A third version changes the answer again: a conflict; take the package.
    let mut f3 = version_two();
    let text = String::from_utf8(f3["notes/0001-0250.yaml"].clone())
        .unwrap()
        .replace("O (element 8)", "O (element 8, a gas)");
    f3.insert("notes/0001-0250.yaml".into(), text.into_bytes());
    let p3 = import::prepare(&f3).unwrap();
    let choices = ImportChoices {
        missing: [("rust-move".to_string(), MissingChoice::Remove)].into(),
        conflicts: [(
            "oxygen".to_string(),
            [("answer".to_string(), Pick::Package)].into(),
        )]
        .into(),
        restore_deleted: ["rust-borrow-scope".to_string()].into(),
        ..Default::default()
    };
    let r3 = s.apply_import(&p3, &choices).unwrap();
    assert_eq!(
        r3.preview
            .updated
            .iter()
            .find(|u| u.note_id == "oxygen")
            .unwrap()
            .conflicts[0]
            .chosen,
        Pick::Package
    );
    assert_eq!(
        s.note("example/kaishi:rust-move").unwrap().status,
        RecordStatus::Archived
    );
    // Answered during study: archived with its history.
    assert_eq!(
        s.card("example/kaishi:rust-move:c1").unwrap().status,
        RecordStatus::Archived
    );
    assert!(
        !s.card_history("example/kaishi:rust-move:c1")
            .unwrap()
            .is_empty()
    );
    let ox = s.note("example/kaishi:oxygen").unwrap();
    let deck::NoteBody::PromptResponse(pr) = &ox.note.body else {
        panic!()
    };
    assert_eq!(pr.answer[0].html.as_deref(), Some("O (element 8, a gas)"));
    assert_eq!(
        s.note("example/kaishi:rust-borrow-scope").unwrap().status,
        RecordStatus::Live
    );
    // The restored note's answered card keeps its schedule and history.
    assert_eq!(
        (
            card_row(&mut s, borrow_card),
            s.card_history(borrow_card).unwrap()
        ),
        borrow_before
    );

    // Stats and the local view invariant of sync.
    let st = s
        .stats(
            &StudyFilter {
                decks: vec![deck_id.into()],
                tags: vec![],
            },
            7,
        )
        .unwrap();
    // Live: oxygen, kaishi (forward), wa-topic-v2, de-tisch,
    // rust-borrow-scope, water, and the learner's own note. Archived: the
    // kaishi reverse card and rust-move's card.
    assert_eq!((st.total_cards, st.archived_cards), (7, 2));
    assert_eq!(s.device().check_local_view().unwrap(), None);
}

/// `(phase, due, reps, interval, lapses)` of a card (archived included).
fn card_row(s: &mut Store, card: &str) -> (Phase, inza_core::sched::Due, u32, u32, u32) {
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
    (r.phase, r.due, r.reps, r.interval_days, r.lapses)
}

/// Undo of an edit that archived an answered cloze card and added a new
/// one: the note text, the cards, and the answered card's schedule and
/// history are as before the edit.
#[test]
fn undo_of_an_edit_restores_text_cards_and_schedule() {
    let clock = Arc::new(AtomicI64::new(T0));
    let mut s = store(&clock);
    let d = s.create_deck(Some("me/chem"), "Chemistry").unwrap();
    let cloze = deck::Note {
        id: "c".into(),
        tags: vec!["chem/basics".into()],
        language: None,
        media: vec![],
        personal: None,
        body: deck::NoteBody::Cloze(deck::Cloze {
            text: vec![deck::Part::html(
                r#"<span data-cloze="c1">H</span> and <span data-cloze="c2">O</span>"#,
            )],
            extra: None,
            typed: false,
        }),
    };
    let key = s
        .create_note(&d, cloze.clone(), &Default::default())
        .unwrap();
    let all = StudyFilter::default();
    s.answer("me/chem:c:c1", Grade::Again, 1_000, &all).unwrap();
    let note_before = s.note(&key).unwrap();
    let c1_before = (
        card_row(&mut s, "me/chem:c:c1"),
        s.card_history("me/chem:c:c1").unwrap(),
    );

    let mut edited = cloze.clone();
    if let deck::NoteBody::Cloze(c) = &mut edited.body {
        c.text = vec![deck::Part::html(
            r#"<span data-cloze="c2">O</span> and <span data-cloze="c3">N</span>"#,
        )];
    }
    let ch = s
        .edit_note(&key, edited, &Default::default(), &Default::default())
        .unwrap();
    assert_eq!(ch.archived, vec!["me/chem:c:c1".to_string()]);
    assert_eq!(ch.new, vec!["me/chem:c:c3".to_string()]);

    assert_eq!(s.undo().unwrap(), "Edit note");
    assert_eq!(s.note(&key).unwrap(), note_before);
    let cards: Vec<String> = s
        .note_cards(&key)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(cards, ["me/chem:c:c1", "me/chem:c:c2"]);
    assert_eq!(
        s.card("me/chem:c:c3").unwrap().status,
        RecordStatus::Deleted
    );
    assert_eq!(s.card("me/chem:c:c1").unwrap().status, RecordStatus::Live);
    assert_eq!(
        (
            card_row(&mut s, "me/chem:c:c1"),
            s.card_history("me/chem:c:c1").unwrap()
        ),
        c1_before
    );
    assert_eq!(s.device().check_local_view().unwrap(), None);
}
