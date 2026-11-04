//! A JSON form of the operations, for the FFI (UniFFI) and WASM surfaces:
//! `call(store, op, args)` with a JSON object of arguments and a JSON
//! result. Both bindings use it, so mobile and web call the same code.
//!
//! | `op` | arguments | result |
//! |---|---|---|
//! | `decks` | | `[DeckView]` |
//! | `deck` | `id` | `DeckView` |
//! | `create_deck` | `id?`, `title` | deck ID |
//! | `edit_deck` | `id`, `edit: DeckEdit` | |
//! | `delete_deck` / `archive_deck` / `restore_deck` | `id` | |
//! | `deck_notes` | `id`, `include_archived?` | `[NoteView]` |
//! | `note_page` | `query: NoteQuery` (`deck`, `tags?`, `include_archived?`, `offset?`, `limit?`) | `NotePage`: `total`, `notes: [NoteView]` |
//! | `note` | `key` | `NoteView` |
//! | `note_cards` | `key` | `[CardRecordView]` |
//! | `create_note` | `deck`, `note`, `assets?` | note key |
//! | `edit_note` | `key`, `note`, `assets?`, `remap?` | `CardChanges` |
//! | `delete_note` / `archive_note` / `restore_note` | `key` | `CardChanges` |
//! | `change_tags` | `notes`, `add?`, `remove?` | |
//! | `rename_tag` | `from`, `to` | notes changed |
//! | `tags` | | `[[tag, count]]` |
//! | `queue` | `filter?` | `StudyQueue` |
//! | `deck_counts` | | `[DeckCounts]`: per live deck, the counts of `queue` for that deck alone, `reviews_today`, and `total_cards` (as `stats` of the deck) |
//! | `next_card` | `filter?` | `QueueEntry` or null |
//! | `study_next` | `filter?` | `StudyNext`: `queue` and its `next` card (one queue build) |
//! | `show_card` | `card`, `back?` | `ShownCard` |
//! | `preview_answers` | `card` | `AllAnswers` |
//! | `answer` | `card`, `grade` (1–4), `duration_ms?`, `filter?` | `AnswerResult` |
//! | `undo` | | label |
//! | `undo_label` | | label or null |
//! | `undo_own` | | label; only this store's own last change (`undo_blocked` when another program changed the store after it) |
//! | `own_undo_label` | | label or null: what `undo_own` would undo |
//! | `suspend` | `cards`, `suspended` | |
//! | `bury` / `unbury` | `cards` | |
//! | `forget` | `cards`, `reset_counts?` | |
//! | `set_due` | `cards`, `spec: DueDateSpec` or a string such as `"0"`, `"1-7"`, `"5!"` | |
//! | `reposition` | `cards`, `spec: RepositionSpec` | |
//! | `delete_review_history` | `cards`, `confirm: true` (required) | |
//! | `search` | `query: SearchQuery` (`offset?`, `limit?`: a page) | `SearchPage`: `total`, `counts` per state, `rows: [CardRow]` |
//! | `stats` | `filter?`, `days?` | `Stats` |
//! | `card_history` | `card` | `[[time, grade, schedule, live]]` |
//! | `conflicts` | `open_only?` | `[ConflictEntry]` |
//! | `resolve_conflict` | `id`, `choices: {field_id: FieldChoice}`, `restore?` | |
//! | `issues` | | rejected events and open conflicts |
//! | `user_settings` / `set_user_settings` | `settings` | `UserSettingsView` |
//! | `preset` / `set_preset` | `id` / `preset` | `PresetView` |
//! | `deck_preset` | `id` | `PresetView` |
//! | `optimize` | `preset` | `OptimizeResult` |
//! | `missing_media` | | `[sha256]` |
//! | `compare_typed` | `typed`, `expected` | `TypedComparison` |

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::{Error, Result, invalid};
use crate::store::Store;
use crate::study::StudyFilter;

fn arg<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T> {
    let v = args.get(name).cloned().unwrap_or(Value::Null);
    serde_json::from_value(v).map_err(|e| invalid(format!("argument `{name}`: {e}")))
}

fn opt<T: DeserializeOwned + Default>(args: &Value, name: &str) -> Result<T> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(T::default()),
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| invalid(format!("argument `{name}`: {e}"))),
    }
}

fn out<T: serde::Serialize>(v: T) -> Result<Value> {
    serde_json::to_value(v).map_err(|e| Error::Decode(e.to_string()))
}

/// Runs one operation.
pub fn call(s: &mut Store, op: &str, a: &Value) -> Result<Value> {
    let filter = || opt::<StudyFilter>(a, "filter");
    match op {
        "decks" => out(s.decks()?),
        "deck" => out(s.deck(&arg::<String>(a, "id")?)?),
        "create_deck" => out(s.create_deck(
            opt::<Option<String>>(a, "id")?.as_deref(),
            &arg::<String>(a, "title")?,
        )?),
        "edit_deck" => out(s.edit_deck(&arg::<String>(a, "id")?, &arg(a, "edit")?)?),
        "delete_deck" => out(s.delete_deck(&arg::<String>(a, "id")?)?),
        "archive_deck" => out(s.archive_deck(&arg::<String>(a, "id")?)?),
        "restore_deck" => out(s.restore_deck(&arg::<String>(a, "id")?)?),
        "deck_notes" => out(s.deck_notes(&arg::<String>(a, "id")?, opt(a, "include_archived")?)?),
        "note_page" => out(s.note_page(&arg(a, "query")?)?),
        "note" => out(s.note(&arg::<String>(a, "key")?)?),
        "note_cards" => out(s.note_cards(&arg::<String>(a, "key")?)?),
        "create_note" => out(s.create_note(
            &arg::<String>(a, "deck")?,
            arg(a, "note")?,
            &opt(a, "assets")?,
        )?),
        "edit_note" => {
            let remap: BTreeMap<String, String> = opt(a, "remap")?;
            out(s.edit_note(
                &arg::<String>(a, "key")?,
                arg(a, "note")?,
                &opt(a, "assets")?,
                &remap,
            )?)
        }
        "delete_note" => out(s.delete_note(&arg::<String>(a, "key")?)?),
        "archive_note" => out(s.archive_note(&arg::<String>(a, "key")?)?),
        "restore_note" => out(s.restore_note(&arg::<String>(a, "key")?)?),
        "change_tags" => out(s.change_tags(
            &arg::<Vec<String>>(a, "notes")?,
            &opt::<Vec<String>>(a, "add")?,
            &opt::<Vec<String>>(a, "remove")?,
        )?),
        "rename_tag" => out(s.rename_tag(&arg::<String>(a, "from")?, &arg::<String>(a, "to")?)?),
        "tags" => out(s.tags()?),
        "queue" => out(s.queue(&filter()?)?),
        "deck_counts" => out(s.deck_counts()?),
        "next_card" => out(s.next_card(&filter()?)?),
        "study_next" => out(s.study_next(&filter()?)?),
        "show_card" => {
            let side = if opt::<bool>(a, "back")? {
                inza_render::Side::Back
            } else {
                inza_render::Side::Front
            };
            out(s.show_card(&arg::<String>(a, "card")?, side)?)
        }
        "preview_answers" => out(s.preview_answers(&arg::<String>(a, "card")?)?),
        "answer" => {
            let g: u32 = arg(a, "grade")?;
            let grade = inza_sched::Grade::from_number(g)
                .ok_or_else(|| invalid(format!("grade must be 1 (Again) to 4 (Easy), not {g}")))?;
            out(s.answer(
                &arg::<String>(a, "card")?,
                grade,
                // A negative duration counts as 0, as in `Store::answer`.
                opt::<i64>(a, "duration_ms")?.clamp(0, i32::MAX.into()) as u32,
                &filter()?,
            )?)
        }
        "undo" => out(s.undo()?),
        "undo_label" => out(s.undo_label()?),
        "undo_own" => out(s.undo_own()?),
        "own_undo_label" => out(s.own_undo_label()?),
        "suspend" => out(s.suspend(&arg::<Vec<String>>(a, "cards")?, arg(a, "suspended")?)?),
        "bury" => out(s.bury(&arg::<Vec<String>>(a, "cards")?)?),
        "unbury" => out(s.unbury(&arg::<Vec<String>>(a, "cards")?)?),
        "forget" => out(s.forget(&arg::<Vec<String>>(a, "cards")?, opt(a, "reset_counts")?)?),
        "set_due" => {
            let spec = match a.get("spec") {
                Some(Value::String(t)) => t.parse().map_err(|e: inza_sched::SchedError| {
                    invalid(format!("argument `spec`: {e}"))
                })?,
                _ => arg(a, "spec")?,
            };
            out(s.set_due(&arg::<Vec<String>>(a, "cards")?, spec)?)
        }
        "reposition" => out(s.reposition(&arg::<Vec<String>>(a, "cards")?, arg(a, "spec")?)?),
        "delete_review_history" => {
            let cards = arg::<Vec<String>>(a, "cards")?;
            // ABOUT: destroying review history needs explicit confirmation.
            if !opt::<bool>(a, "confirm")? {
                return Err(invalid(
                    "delete_review_history deletes review history permanently: pass `confirm: true`",
                ));
            }
            out(s.delete_review_history(&cards)?)
        }
        "search" => out(s.search(&opt(a, "query")?)?),
        "stats" => {
            let days: Option<u32> = opt(a, "days")?;
            out(s.stats(&filter()?, days.unwrap_or(30))?)
        }
        "card_history" => out(s.card_history(&arg::<String>(a, "card")?)?),
        "conflicts" => {
            let open: Option<bool> = opt(a, "open_only")?;
            out(s.conflicts(open.unwrap_or(true))?)
        }
        "resolve_conflict" => {
            let choices: BTreeMap<u32, crate::browse::FieldChoice> = opt(a, "choices")?;
            out(s.resolve_conflict(&arg::<String>(a, "id")?, &choices, opt(a, "restore")?)?)
        }
        "issues" => {
            let rejected: Vec<Value> = s
                .device()
                .rejections()?
                .into_iter()
                .map(|r| json!({"event_device": r.event.device.to_string(), "event_seq": r.event.seq, "seq": r.seq, "kind": r.kind, "reason": r.reason}))
                .collect();
            Ok(json!({"rejected": rejected, "conflicts": out(s.conflicts(true)?)?}))
        }
        "user_settings" => out(s.user_settings()?),
        "set_user_settings" => out(s.set_user_settings(&arg(a, "settings")?)?),
        "preset" => out(s.preset(&arg::<String>(a, "id")?)?),
        "deck_preset" => out(s.deck_preset(&arg::<String>(a, "id")?)?),
        "set_preset" => out(s.set_preset(&arg(a, "preset")?)?),
        "optimize" => out(s.optimize(&arg::<String>(a, "preset")?)?),
        "missing_media" => out(s.missing_media()?),
        "compare_typed" => out(crate::compare_typed(
            &arg::<String>(a, "typed")?,
            &arg::<String>(a, "expected")?,
        )),
        other => Err(invalid(format!("unknown operation `{other}`"))),
    }
}

/// [`call`] with JSON text in and out. Bindings turn an `Err` into
/// [`error_json`].
pub fn call_json(s: &mut Store, op: &str, args: &str) -> Result<String> {
    let a: Value = if args.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        serde_json::from_str(args).map_err(|e| invalid(format!("arguments are not JSON: {e}")))?
    };
    Ok(call(s, op, &a)?.to_string())
}

/// The error as JSON for bindings: `{kind, message, problems?}`.
pub fn error_json(e: &Error) -> Value {
    let kind = match e {
        Error::NotFound(_) => "not_found",
        Error::Invalid(_) => "invalid",
        Error::Deck(_) => "deck",
        Error::Decode(_) => "decode",
        Error::Sync(_) => "sync",
        Error::Sched(_) => "scheduler",
        Error::Render(_) => "render",
        Error::Sqlite(_) => "storage",
        Error::Io(_) => "io",
        Error::NothingToUndo => "nothing_to_undo",
        Error::UndoBlocked => "undo_blocked",
    };
    let mut v = json!({"kind": kind, "message": e.to_string()});
    if let Error::Deck(r) = e {
        v["problems"] = serde_json::to_value(&r.problems).unwrap_or_default();
    }
    v
}
