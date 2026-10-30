//! Re-import (DECK §11 Import and update): a stored deck with learner edits
//! and reviews, then a mutated package with fuzzed choices. Checks that
//! preview and apply never panic and keep the guarantees of §11:
//!
//! - an import never changes scheduling or review history;
//! - a field that only the learner changed keeps the learner version;
//! - with default choices, a conflicting field keeps the learner version;
//! - a field that only the package changed takes the package version;
//! - preview and apply agree, and importing the same package again
//!   changes nothing.
#![no_main]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, OnceLock};

use arbitrary::Arbitrary;
use inza_core::deck::{self, Files, Note, NoteBody, Part};
use inza_core::import::{self, DeckTarget, MissingChoice, Pick};
use inza_core::sched::Grade;
use inza_core::sync::sim::TestEnv;
use inza_core::{ImportChoices, SearchQuery, Store, StudyFilter};
use libfuzzer_sys::fuzz_target;

const T0: i64 = 1_767_268_800_000;

fn kaishi() -> &'static deck::Package {
    static P: OnceLock<deck::Package> = OnceLock::new();
    P.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/deck/tests/fixtures/kaishi");
        deck::read_package(&deck::load_dir(dir).unwrap()).unwrap()
    })
}

/// HTML pieces that are valid in most fields, plus fuzzed text.
const HTML: &[&str] = &[
    "a",
    "b",
    "<b>bold</b>",
    "x <span data-cloze=\"c1\">one</span>",
    "<span data-cloze=\"c2\" title=\"h\">two</span> y",
    "<ruby>私<rt>わたし</rt></ruby>",
    "<math><mi>x</mi></math>",
    "<span style=\"color: blue\">der</span>",
    "<img src=x>",
    "",
    " ",
    "\u{200b}",
];

#[derive(Arbitrary, Debug)]
enum Html {
    Pick(u8),
    Text(String),
}

impl Html {
    fn get(&self) -> String {
        match self {
            Html::Pick(i) => HTML[*i as usize % HTML.len()].to_string(),
            Html::Text(s) => s.clone(),
        }
    }
}

#[derive(Arbitrary, Debug)]
enum Edit {
    /// Replaces the first part of a content field.
    Field { which: u8, html: Html },
    Tag { add: bool, tag: u8 },
    Reverse(Option<Html>),
    /// prompt_response ↔ cloze.
    ChangeType,
    Remove,
}

#[derive(Arbitrary, Debug)]
struct NoteEdit {
    note: u8,
    edit: Edit,
}

#[derive(Arbitrary, Debug)]
enum Learner {
    Edit(NoteEdit),
    Review { card: u8, grade: u8 },
    Delete { note: u8 },
    Create { id: String, html: Html },
}

#[derive(Arbitrary, Debug)]
struct Choices {
    target: u8,
    conflicts: Vec<(u8, u8, bool)>,
    all_conflicts: Option<bool>,
    missing: Vec<(u8, bool)>,
    all_missing: Option<bool>,
    restore_deleted: Vec<u8>,
    reject_renames: Vec<u8>,
}

#[derive(Arbitrary, Debug)]
struct Input {
    learner: Vec<Learner>,
    package: Vec<NoteEdit>,
    added: Vec<(String, Html)>,
    choices: Option<Choices>,
}

const CARDS: &[&str] = &[
    "example/kaishi:oxygen:",
    "example/kaishi:kaishi-0002-私:",
    "example/kaishi:kaishi-0002-私:reverse",
    "example/kaishi:wa-topic:c1",
    "example/kaishi:rust-move:c1",
];
const FIELDS: &[&str] = &["prompt", "answer", "hint", "text", "extra", "personal"];
const TAGS: &[&str] = &["jlpt/n5", "a", "b/c", "pronoun"];

fn content_mut<'a>(n: &'a mut Note, field: &str) -> Option<&'a mut Option<Vec<Part>>> {
    match (&mut n.body, field) {
        (_, "personal") => Some(&mut n.personal),
        (NoteBody::PromptResponse(p), "hint") => Some(&mut p.hint),
        (NoteBody::PromptResponse(p), "reverse") => Some(&mut p.reverse),
        (NoteBody::Cloze(c), "extra") => Some(&mut c.extra),
        _ => None,
    }
}

fn set_field(n: &mut Note, field: &str, html: String) {
    let part = vec![Part::html(&html)];
    match (&mut n.body, field) {
        (NoteBody::PromptResponse(p), "prompt") => p.prompt = part,
        (NoteBody::PromptResponse(p), "answer") => p.answer = part,
        (NoteBody::Cloze(c), "text") => c.text = part,
        _ => {
            if let Some(c) = content_mut(n, field) {
                *c = Some(part);
            }
        }
    }
}

fn apply_edit(n: &mut Note, e: &Edit) {
    match e {
        Edit::Field { which, html } => {
            set_field(n, FIELDS[*which as usize % FIELDS.len()], html.get())
        }
        Edit::Tag { add, tag } => {
            let t = TAGS[*tag as usize % TAGS.len()].to_string();
            n.tags.retain(|x| *x != t);
            if *add {
                n.tags.push(t);
            }
        }
        Edit::Reverse(r) => {
            if let NoteBody::PromptResponse(p) = &mut n.body {
                p.reverse = r.as_ref().map(|h| vec![Part::html(&h.get())]);
            }
        }
        Edit::ChangeType => {
            n.body = match &n.body {
                NoteBody::PromptResponse(p) => NoteBody::Cloze(deck::Cloze {
                    text: vec![Part::html(&format!(
                        "{} <span data-cloze=\"c1\">x</span>",
                        p.prompt.first().and_then(|x| x.html.clone()).unwrap_or_default()
                    ))],
                    extra: None,
                    typed: false,
                }),
                _ => NoteBody::PromptResponse(deck::PromptResponse {
                    prompt: vec![Part::html("p")],
                    answer: vec![Part::html("a")],
                    hint: None,
                    typed: None,
                    reverse: None,
                }),
            }
        }
        Edit::Remove => {}
    }
}

fn new_note(id: &str, html: &Html) -> Note {
    Note {
        id: id.to_string(),
        tags: vec![],
        language: None,
        media: vec![],
        personal: None,
        body: NoteBody::PromptResponse(deck::PromptResponse {
            prompt: vec![Part::html(&html.get())],
            answer: vec![Part::html("a")],
            hint: None,
            typed: None,
            reverse: None,
        }),
    }
}

/// A store with the base package imported, opened from a cached database.
fn imported_store() -> Store {
    static DB: OnceLock<Vec<u8>> = OnceLock::new();
    let db = DB.get_or_init(|| {
        let mut s = Store::open_in_memory(TestEnv::new(Arc::new(AtomicI64::new(T0)), 1)).unwrap();
        s.apply_import(&import::prepare(&files(kaishi())).unwrap(), &ImportChoices::default())
            .unwrap();
        s.device_mut().export_db().unwrap()
    });
    let conn = inza_core::sync::device::import_db(db).unwrap();
    Store::open(conn, TestEnv::new(Arc::new(AtomicI64::new(T0)), 1)).unwrap()
}

fn files(p: &deck::Package) -> Files {
    deck::write_package(p, &Default::default())
}

/// Field hashes of a note (DECK §11 "a field"), as the merge compares them.
fn hashes(n: &Note) -> BTreeMap<String, String> {
    deck::note_field_hashes(n)
}

fn all_cards(s: &mut Store) -> Vec<inza_core::CardRow> {
    s.search(&SearchQuery {
        include_archived: true,
        ..Default::default()
    })
    .unwrap().rows
}

fuzz_target!(|input: Input| {
    if input.learner.len() > 12 || input.package.len() > 12 || input.added.len() > 4 {
        return;
    }
    let base = kaishi();
    let mut s = imported_store();
    let deck_id = base.manifest.id.clone();
    let note_ids: Vec<String> = base
        .note_files
        .iter()
        .flat_map(|f| f.notes.iter().map(|n| n.id.clone()))
        .collect();
    let key = |i: u8| format!("{deck_id}:{}", note_ids[i as usize % note_ids.len()]);

    // The learner edits, reviews, deletes and creates notes.
    for l in &input.learner {
        match l {
            Learner::Edit(e) => {
                let k = key(e.note);
                let Ok(v) = s.note(&k) else { continue };
                let mut n = v.note;
                if matches!(e.edit, Edit::Remove) {
                    let _ = s.delete_note(&k);
                    continue;
                }
                apply_edit(&mut n, &e.edit);
                let _ = s.edit_note(&k, n, &Default::default(), &Default::default());
            }
            Learner::Review { card, grade } => {
                let c = &CARDS[*card as usize % CARDS.len()];
                let g = Grade::from_number(1 + *grade as u32 % 4).unwrap();
                let _ = s.answer(c, g, 1000, &StudyFilter::default());
            }
            Learner::Delete { note } => {
                let _ = s.delete_note(&key(*note));
            }
            Learner::Create { id, html } => {
                let _ = s.create_note(&deck_id, new_note(id, html), &Default::default());
            }
        }
    }

    // The new package version.
    let mut pkg = base.clone();
    for e in &input.package {
        let id = &note_ids[e.note as usize % note_ids.len()];
        for f in &mut pkg.note_files {
            if matches!(e.edit, Edit::Remove) {
                f.notes.retain(|n| &n.id != id);
            } else if let Some(n) = f.notes.iter_mut().find(|n| &n.id == id) {
                apply_edit(n, &e.edit);
            }
        }
    }
    for (id, html) in &input.added {
        pkg.note_files[0].notes.push(new_note(id, html));
    }
    let Ok(prepared) = import::prepare(&files(&pkg)) else {
        return;
    };

    let mut choices = ImportChoices::default();
    let defaults = input.choices.is_none();
    if let Some(c) = &input.choices {
        choices.target = match c.target % 4 {
            0 => DeckTarget::Auto,
            1 => DeckTarget::Update { deck_id: None },
            2 => DeckTarget::Update {
                deck_id: Some(deck_id.clone()),
            },
            _ => DeckTarget::Separate { deck_id: None },
        };
        let pick = |b: bool| if b { Pick::Package } else { Pick::Learner };
        for (n, f, b) in &c.conflicts {
            choices
                .conflicts
                .entry(note_ids[*n as usize % note_ids.len()].clone())
                .or_default()
                .insert(FIELDS[*f as usize % FIELDS.len()].to_string(), pick(*b));
        }
        choices.all_conflicts = c.all_conflicts.map(pick);
        let miss = |b: bool| if b { MissingChoice::Remove } else { MissingChoice::Keep };
        for (n, b) in &c.missing {
            choices
                .missing
                .insert(note_ids[*n as usize % note_ids.len()].clone(), miss(*b));
        }
        choices.all_missing = c.all_missing.map(miss);
        for n in &c.restore_deleted {
            choices
                .restore_deleted
                .insert(note_ids[*n as usize % note_ids.len()].clone());
        }
        for n in &c.reject_renames {
            if let Some((id, _)) = input.added.get(*n as usize % input.added.len().max(1)) {
                choices.rejected_renames.insert(id.clone());
            }
        }
    }

    // State before the import.
    let before_cards = all_cards(&mut s);
    let history: BTreeMap<String, _> = before_cards
        .iter()
        .map(|c| (c.card_id.clone(), s.card_history(&c.card_id).unwrap()))
        .collect();
    let schedules: BTreeMap<String, _> = before_cards
        .iter()
        .map(|c| (c.card_id.clone(), (c.phase, c.due.clone(), c.interval_days, c.reps, c.lapses)))
        .collect();
    let stored: BTreeMap<String, inza_core::NoteView> = s
        .deck_notes(&deck_id, true)
        .unwrap()
        .into_iter()
        .map(|n| (n.note_id.clone(), n))
        .collect();
    let base_notes: BTreeMap<String, &Note> = base
        .note_files
        .iter()
        .flat_map(|f| f.notes.iter().map(|n| (n.id.clone(), n)))
        .collect();
    let pkg_notes: BTreeMap<String, Note> = pkg
        .note_files
        .iter()
        .flat_map(|f| f.notes.iter().map(|n| (n.id.clone(), n.clone())))
        .collect();

    let preview = match s.preview_import(&prepared, &choices) {
        Ok(p) => p,
        Err(_) => {
            // Only a fuzzed target can be refused.
            assert!(!defaults, "the default import of a valid package failed");
            return;
        }
    };
    let report = s.apply_import(&prepared, &choices).unwrap();
    assert_eq!(report.preview, preview, "apply differs from its preview");
    let target = report.deck_id.clone();

    // §11: an import never changes scheduling or review history.
    let after = all_cards(&mut s);
    for c in &after {
        if let Some(h) = history.get(&c.card_id) {
            assert_eq!(&s.card_history(&c.card_id).unwrap(), h, "history of {}", c.card_id);
            let (phase, due, ivl, reps, lapses) = &schedules[&c.card_id];
            // An unanswered new card follows the package order (§11).
            if *phase == inza_core::sched::Phase::New && h.is_empty() {
                assert_eq!(c.phase, *phase, "phase of {}", c.card_id);
                continue;
            }
            assert_eq!(
                (&c.phase, &c.due, &c.interval_days, &c.reps, &c.lapses),
                (phase, due, ivl, reps, lapses),
                "schedule of {}",
                c.card_id
            );
        }
    }
    // Reviewed history is never deleted by an import.
    for (id, h) in &history {
        if !h.is_empty() {
            assert!(
                after.iter().any(|c| &c.card_id == id) || target != deck_id,
                "answered card {id} disappeared"
            );
        }
    }

    // §11 Learner edits, for notes updated in place with default picks.
    if target == deck_id && choices.conflicts.is_empty() && choices.all_conflicts.is_none() {
        for (id, st) in &stored {
            if st.status != inza_core::RecordStatus::Live || !st.imported {
                continue;
            }
            let (Some(b), Some(p)) = (base_notes.get(id), pkg_notes.get(id)) else {
                continue;
            };
            if b.note_type() != p.note_type() || st.note.note_type() != b.note_type() {
                continue;
            }
            if preview.updated.iter().any(|u| &u.note_id == id && u.merge_invalid) {
                continue;
            }
            let Ok(now) = s.note(&format!("{deck_id}:{id}")) else {
                continue;
            };
            let (hb, hs, hp, hn) = (hashes(b), hashes(&st.note), hashes(p), hashes(&now.note));
            for f in hb.keys().chain(hs.keys()).chain(hp.keys()) {
                if f == "tags" || f == "personal" {
                    continue;
                }
                let (vb, vs, vp, vn) = (hb.get(f), hs.get(f), hp.get(f), hn.get(f));
                if vs != vb {
                    assert_eq!(vn, vs, "{id}.{f}: a learner edit was lost");
                } else if vp != vb {
                    assert_eq!(vn, vp, "{id}.{f}: the package change was not taken");
                }
            }
        }
    }

    // The same package again changes nothing.
    let again = s
        .preview_import(&prepared, &ImportChoices {
            target: DeckTarget::Update {
                deck_id: Some(target.clone()),
            },
            ..choices.clone()
        })
        .unwrap();
    assert!(again.added.is_empty(), "{again:?}");
    assert!(again.cards.new.is_empty(), "{again:?}");
    assert_eq!(again.events, 0, "the same package again writes events: {again:?}");
    assert_eq!(s.device().check_local_view().unwrap(), None);
});
