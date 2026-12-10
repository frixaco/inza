//! The JSON operation surface that FFI and WASM use (`api::call_json`):
//! random sequences of operations with arguments built from real IDs and
//! odd values, on a store with the DECK §13 deck. Checks that no call
//! panics, every error maps to error JSON, results are JSON, and the local
//! view always equals confirmed state plus outbox.
#![no_main]

use std::path::Path;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, OnceLock};

use arbitrary::Arbitrary;
use inza_core::sync::sim::TestEnv;
use inza_core::{ImportChoices, Store, api, deck, import};
use libfuzzer_sys::fuzz_target;
use serde_json::{Value, json};

const T0: i64 = 1_767_268_800_000;

const OPS: &[&str] = &[
    "decks", "deck", "create_deck", "edit_deck", "delete_deck", "archive_deck", "restore_deck",
    "deck_notes", "note", "note_cards", "create_note", "edit_note", "delete_note", "archive_note",
    "restore_note", "change_tags", "rename_tag", "tags", "queue", "deck_counts", "next_card",
    "show_card", "preview_answers", "answer", "undo", "undo_label", "suspend", "bury", "unbury",
    "forget", "set_due", "reposition", "delete_review_history", "search", "stats",
    "card_history", "conflicts", "resolve_conflict", "issues", "user_settings",
    "set_user_settings", "preset", "deck_preset", "set_preset", "optimize", "missing_media",
    "compare_typed",
];

const KEYS: &[&str] = &[
    "id", "key", "deck", "note", "card", "cards", "notes", "title", "edit", "add", "remove",
    "from", "to", "grade", "filter", "spec", "query", "back", "confirm", "settings", "preset",
    "typed", "expected", "choices", "restore", "suspended", "days", "include_archived",
    "duration_ms", "reset_counts", "remap", "assets", "open_only",
];

const STRS: &[&str] = &[
    "example/kaishi",
    "example/kaishi:oxygen",
    "example/kaishi:kaishi-0002-私",
    "example/kaishi:oxygen:",
    "example/kaishi:kaishi-0002-私:reverse",
    "example/kaishi:wa-topic:c1",
    "default",
    "jlpt",
    "jlpt/n5",
    "",
    " ",
    "a:b:c:d",
    "\u{0}",
    "\u{200b}",
    "1-7!",
    "99999999",
    "-1",
    "UTC",
    "Mars/Olympus",
];

#[derive(Arbitrary, Debug)]
enum V {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(u8),
    Raw(String),
    List(Vec<V>),
    Obj(Vec<(u8, V)>),
    /// A copy of a value that a call returned, such as a note or settings.
    Echo(u8),
}

fn val(v: &V, depth: u32, echo: &[Value]) -> Value {
    if depth > 6 {
        return Value::Null;
    }
    match v {
        V::Null => Value::Null,
        V::Bool(b) => json!(b),
        V::Int(i) => json!(i),
        V::Float(f) => json!(f),
        V::Str(i) => json!(STRS[*i as usize % STRS.len()]),
        V::Raw(s) => json!(s),
        V::List(l) => Value::Array(l.iter().take(8).map(|x| val(x, depth + 1, echo)).collect()),
        V::Obj(o) => Value::Object(
            o.iter()
                .take(8)
                .map(|(k, x)| (KEYS[*k as usize % KEYS.len()].to_string(), val(x, depth + 1, echo)))
                .collect(),
        ),
        V::Echo(i) => echo
            .get(*i as usize % echo.len().max(1))
            .cloned()
            .unwrap_or(Value::Null),
    }
}

#[derive(Arbitrary, Debug)]
struct Call {
    op: u8,
    args: Vec<(u8, V)>,
    /// Raw argument text instead (malformed JSON included).
    raw: Option<String>,
    /// Advance the clock, in minutes.
    minutes: u16,
}

fn store() -> Store {
    static DB: OnceLock<Vec<u8>> = OnceLock::new();
    let db = DB.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/deck/tests/fixtures/kaishi");
        let mut s = Store::open_in_memory(TestEnv::new(Arc::new(AtomicI64::new(T0)), 1)).unwrap();
        let p = import::prepare(&deck::load_dir(dir).unwrap()).unwrap();
        s.apply_import(&p, &ImportChoices::default()).unwrap();
        s.device_mut().export_db().unwrap()
    });
    let conn = inza_core::sync::device::import_db(db).unwrap();
    Store::open(conn, TestEnv::new(CLOCK.with(|c| c.clone()), 1)).unwrap()
}

thread_local! {
    static CLOCK: Arc<AtomicI64> = Arc::new(AtomicI64::new(T0));
}

fuzz_target!(|calls: Vec<Call>| {
    if calls.len() > 24 {
        return;
    }
    CLOCK.with(|c| c.store(T0, std::sync::atomic::Ordering::Relaxed));
    let mut s = store();
    // Values that calls returned, to feed back as arguments.
    let mut echo: Vec<Value> = Vec::new();
    for c in &calls {
        CLOCK.with(|k| {
            k.fetch_add(i64::from(c.minutes) * 60_000, std::sync::atomic::Ordering::Relaxed)
        });
        let op = OPS[c.op as usize % OPS.len()];
        if op == "optimize" {
            // Slow by design (FSRS training); covered by sched tests.
            continue;
        }
        let args = match &c.raw {
            Some(r) => r.clone(),
            None => Value::Object(
                c.args
                    .iter()
                    .take(8)
                    .map(|(k, v)| (KEYS[*k as usize % KEYS.len()].to_string(), val(v, 0, &echo)))
                    .collect(),
            )
            .to_string(),
        };
        match api::call_json(&mut s, op, &args) {
            Ok(out) => {
                let v: Value = serde_json::from_str(&out).expect("result is JSON");
                if echo.len() < 16 {
                    // Inner objects too: a NoteView's `note`, settings, ...
                    if let Value::Object(m) = &v {
                        echo.extend(m.values().filter(|x| x.is_object()).cloned());
                    }
                    echo.push(v);
                }
            }
            Err(e) => {
                let j = api::error_json(&e);
                assert!(j["kind"].is_string() && j["message"].is_string());
            }
        }
        assert_eq!(s.device().check_local_view().unwrap(), None, "after {op} {args}");
    }
});
