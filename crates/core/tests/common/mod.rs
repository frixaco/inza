//! Helpers shared by the core integration tests: a store on a test clock,
//! small packages written as YAML, and notes built in code.
#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use inza_core::deck::{self, Files};
use inza_core::import::{self, PreparedImport};
use inza_core::sched::{Grade, Phase, Schedule};
use inza_core::sync::server::{MemServerStore, Server, ServerConfig};
use inza_core::sync::sim::{DirectTransport, TestEnv};
use inza_core::sync::types::{AccountId, Epoch};
use inza_core::{
    CardRow, ImportChoices, ImportReport, SearchQuery, Store, StudyFilter, core_hooks, schema,
};

/// 2026-01-01 12:00 UTC (the default day starts at 04:00 UTC).
pub const T0: i64 = 1_767_268_800_000;
pub const DAY: i64 = 86_400_000;

pub struct Clock(pub Arc<AtomicI64>);

impl Clock {
    pub fn set(&self, ms: i64) {
        self.0.store(ms, Ordering::Relaxed);
    }
    pub fn days(&self, n: i64) {
        self.set(T0 + n * DAY);
    }
}

/// A fresh store at [`T0`].
pub fn new_store() -> (Store, Clock) {
    let clock = Arc::new(AtomicI64::new(T0));
    let s = Store::open_in_memory(TestEnv::new(clock.clone(), 7)).unwrap();
    (s, Clock(clock))
}

/// An in-memory sync server with the core hooks.
pub fn server() -> Server<MemServerStore> {
    Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    )
}

/// Syncs until up to date; the server must reject nothing.
pub fn sync(s: &mut Store, server: &mut Server<MemServerStore>, now: i64) {
    let mut t = DirectTransport {
        server,
        account: AccountId("acct".into()),
        now,
    };
    let rep = s.sync(&mut t).unwrap();
    assert!(rep.done, "{rep:?}");
    let rejected = s.device().rejections().unwrap();
    assert!(rejected.is_empty(), "{rejected:?}");
}

/// A package with one note file. `notes` is the YAML list under `notes:`.
pub fn package(id: &str, title: &str, notes: &str) -> Files {
    let mut f = Files::new();
    f.insert(
        "deck.yaml".into(),
        format!("format: open-deck\nid: {id}\ntitle: {title}\n").into_bytes(),
    );
    f.insert(
        "notes/notes.yaml".into(),
        format!("notes:\n{notes}").into_bytes(),
    );
    f
}

/// A small still image (the WebP of the DECK §13 example fixture).
pub fn image_bytes() -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../deck/tests/fixtures/kaishi/assets/images/jikosyoukai_man.webp"),
    )
    .unwrap()
}

pub fn prepare(f: &Files) -> PreparedImport {
    import::prepare(f).unwrap()
}

pub fn import(s: &mut Store, f: &Files, choices: &ImportChoices) -> ImportReport {
    s.apply_import(&prepare(f), choices).unwrap()
}

fn note(id: &str, body: deck::NoteBody) -> deck::Note {
    deck::Note {
        id: id.into(),
        tags: vec![],
        language: None,
        media: vec![],
        personal: None,
        body,
    }
}

/// A `prompt_response` note.
pub fn basic(id: &str, prompt: &str, answer: &str) -> deck::Note {
    note(
        id,
        deck::NoteBody::PromptResponse(deck::PromptResponse {
            prompt: vec![deck::Part::html(prompt)],
            answer: vec![deck::Part::html(answer)],
            hint: None,
            typed: None,
            reverse: None,
        }),
    )
}

/// A `prompt_response` note with a reverse card.
pub fn with_reverse(id: &str, prompt: &str, answer: &str) -> deck::Note {
    let mut n = basic(id, prompt, answer);
    if let deck::NoteBody::PromptResponse(p) = &mut n.body {
        p.reverse = Some(vec![deck::Part::html(answer)]);
    }
    n
}

/// A `cloze` note.
pub fn cloze(id: &str, html: &str) -> deck::Note {
    note(
        id,
        deck::NoteBody::Cloze(deck::Cloze {
            text: vec![deck::Part::html(html)],
            extra: None,
            typed: false,
        }),
    )
}

pub fn pr(n: &deck::Note) -> &deck::PromptResponse {
    match &n.body {
        deck::NoteBody::PromptResponse(p) => p,
        b => panic!("not prompt_response: {b:?}"),
    }
}

/// The first part's HTML of a note's answer.
pub fn answer_of(s: &Store, key: &str) -> String {
    pr(&s.note(key).unwrap().note).answer[0]
        .html
        .clone()
        .unwrap()
}

/// Replaces the answer of a `prompt_response` note (a learner edit).
pub fn set_answer(s: &mut Store, key: &str, html: &str) {
    let mut n = s.note(key).unwrap().note;
    if let deck::NoteBody::PromptResponse(p) = &mut n.body {
        p.answer = vec![deck::Part::html(html)];
    }
    s.edit_note(key, n, &Default::default(), &Default::default())
        .unwrap();
}

/// The browser row of a card (archived cards included).
pub fn row(s: &mut Store, card: &str) -> CardRow {
    s.search(&SearchQuery {
        include_archived: true,
        ..Default::default()
    })
    .unwrap()
    .rows
    .into_iter()
    .find(|r| r.card_id == card)
    .unwrap_or_else(|| panic!("no card {card}"))
}

pub fn phase(s: &mut Store, card: &str) -> Phase {
    row(s, card).phase
}

/// Review history as `(time, grade, schedule, live)`.
pub fn history(s: &Store, card: &str) -> Vec<(i64, u8, Schedule, bool)> {
    s.card_history(card).unwrap()
}

pub fn answer(s: &mut Store, card: &str, g: Grade) {
    s.answer(card, g, 1_000, &StudyFilter::default()).unwrap();
}

/// Card IDs of the queue, intraday learning first, then the main queue.
pub fn queue_ids(s: &mut Store, f: &StudyFilter) -> Vec<String> {
    let q = s.queue(f).unwrap();
    q.learning
        .iter()
        .chain(q.main.iter())
        .map(|e| e.card_id.clone())
        .collect()
}

pub fn all() -> StudyFilter {
    StudyFilter::default()
}

pub fn deck_filter(d: &str) -> StudyFilter {
    StudyFilter {
        decks: vec![d.into()],
        tags: vec![],
    }
}
