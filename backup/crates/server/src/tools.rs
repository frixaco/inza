//! The account operations that the API and MCP entry points offer, with
//! their descriptions and JSON Schemas. MCP lists them as tools; the API
//! serves them at `POST /v1/api/tools/{name}`. Both call [`call`], so both
//! follow the same rules:
//!
//! - every write takes an `idempotency_key`; a repeated key returns the
//!   stored result and writes nothing;
//! - every write is recorded in the undo log; `undo` reverts the newest,
//!   and stops at an import or a review history deletion;
//! - `delete_review_history` needs a confirmation token from a dry run;
//! - notes are written in the deck format (DECK_DESIGN.md) and checked by
//!   the same validator as `inza deck check`, with the same errors.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use inza_core::deck::{self, Report};
use inza_core::model::{AssetRef, Assets};
use inza_core::render::Side;
use inza_core::{
    DeckEdit, ExportOptions, ImportChoices, PresetView, SearchQuery, Store, StudyFilter,
    UserSettingsView,
};
use inza_sync::event::Body;
use inza_sync::types::{AccountId, RecordId};
use serde_json::{Map, Value, json};

use crate::ops::{CoreOps, OpError, OpResult, Source, invalid};

/// One operation.
pub struct ToolDef {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Writes to the account (needs an `idempotency_key`).
    pub write: bool,
    /// Removes data (MCP `destructiveHint`).
    pub destructive: bool,
    /// The JSON Schema of the arguments (without `idempotency_key`, which
    /// [`tools`] adds to writes).
    pub schema: Value,
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

const NOTE_DOC: &str = "A note in the Open Deck format: a JSON object, or the same note as a YAML string. Every note: `id` (optional on create; keep IDs stable, they keep the review history), `type`, `tags` (hierarchical: `jlpt/n5`), `language`, `media`. `prompt_response`: `prompt`, `answer`, optional `reverse` (the front of a second, reverse card), `hint`, `typed` (the expected typed answer). `cloze`: `text` with `<span data-cloze=\"c1\" title=\"hint\">answer</span>` (one card per cloze ID), optional `extra`, `typed: true`. `occlusion`: `image` {src, alt}, `masks` [{id, answer, shapes: [{kind: rect|ellipse, x, y, w, h} or {kind: polygon, points: [[x, y], ...]}]}], optional `hide` (all|one), `prompt`, `extra`. A content field is safe HTML or a list of parts {html, label, language, media}. A media item is {kind: image|audio|video, src: \"assets/...\", alt (images), side: front|back|both}; send files the account does not have in `assets`. Color only as `<span style=\"color: blue\">` (red, orange, yellow, green, blue, purple, gray); no class, img, or script. Every rule: the resource inza://format-rules or the tool format_help.";

/// Every operation, in a stable order.
pub fn tools() -> Vec<ToolDef> {
    let deck = json!({"type": "string", "description": "Deck ID, such as `example/kaishi`."});
    let note_key = json!({"type": "string", "description": "Note key `<deck id>:<note id>`, such as `example/kaishi:oxygen`."});
    let strs = |d: &str| json!({"type": "array", "items": {"type": "string"}, "description": d});
    let assets = json!({"type": "object", "additionalProperties": {"type": "string"},
        "description": "Media files the note names that the account does not have yet: asset path → base64 bytes, such as {\"assets/images/knee.png\": \"iVBORw0...\"}."});
    let mut v = vec![
        ToolDef {
            name: "list_decks",
            title: "List decks",
            description: "Lists every deck of the account (live and archived) with its note count.\n\nExample: {} → [{\"id\": \"example/kaishi\", \"title\": \"Kaishi 1.5k\", \"notes\": 6, ...}]",
            write: false,
            destructive: false,
            schema: obj(json!({}), &[]),
        },
        ToolDef {
            name: "get_deck",
            title: "Get a deck",
            description: "One deck with its study settings (preset) and stats.\n\nExample: {\"deck\": \"example/kaishi\"}",
            write: false,
            destructive: false,
            schema: obj(json!({"deck": deck}), &["deck"]),
        },
        ToolDef {
            name: "list_notes",
            title: "List notes",
            description: "Notes of a deck in new-card order, in the deck format. Filter by tag (hierarchical: `jlpt` includes `jlpt/n5`) or text.\n\nExample: {\"deck\": \"example/kaishi\", \"tag\": \"jlpt/n5\", \"limit\": 20}",
            write: false,
            destructive: false,
            schema: obj(
                json!({"deck": deck, "tag": {"type": "string"}, "text": {"type": "string", "description": "Case-insensitive text anywhere in the note."},
                       "include_archived": {"type": "boolean"}, "limit": {"type": "integer", "minimum": 1, "default": 100}, "offset": {"type": "integer", "minimum": 0, "default": 0}}),
                &["deck"],
            ),
        },
        ToolDef {
            name: "get_note",
            title: "Get a note",
            description: "One note in the deck format with its cards.\n\nExample: {\"key\": \"example/kaishi:oxygen\"}",
            write: false,
            destructive: false,
            schema: obj(json!({"key": note_key}), &["key"]),
        },
        ToolDef {
            name: "search_cards",
            title: "Search cards",
            description: "Cards that match every given criterion, with their state, due date, interval, and lapses, one page at a time: `rows` after `offset`, at most `limit` (0: all), with `total` matches and `counts` of matches per state. `state`: new, learning, review, due, suspended, buried, archived.\n\nExample: {\"deck\": \"example/kaishi\", \"state\": \"due\", \"limit\": 50}",
            write: false,
            destructive: false,
            schema: obj(
                json!({"deck": deck, "tags": strs("Tags; a tag includes its children."), "text": {"type": "string"},
                       "state": {"type": "string", "enum": ["new", "learning", "review", "due", "suspended", "buried", "archived"]},
                       "note_type": {"type": "string", "enum": ["prompt_response", "cloze", "occlusion"]},
                       "include_archived": {"type": "boolean"}, "offset": {"type": "integer", "minimum": 0},
                       "limit": {"type": "integer", "minimum": 0}}),
                &[],
            ),
        },
        ToolDef {
            name: "list_tags",
            title: "List tags",
            description: "Every tag with its number of notes.\n\nExample: {} → [{\"tag\": \"jlpt/n5\", \"notes\": 12}]",
            write: false,
            destructive: false,
            schema: obj(json!({}), &[]),
        },
        ToolDef {
            name: "due_cards",
            title: "Due cards",
            description: "The study queue for today (the account's day boundary): due counts and the next cards in study order, with the text of each card's front.\n\nExample: {\"decks\": [\"example/kaishi\"], \"limit\": 10}",
            write: false,
            destructive: false,
            schema: obj(
                json!({"decks": strs("Deck IDs (default: all)."), "tags": strs("Only cards of notes with these tags."),
                       "limit": {"type": "integer", "minimum": 0, "default": 20}}),
                &[],
            ),
        },
        ToolDef {
            name: "review_history",
            title: "Review history",
            description: "Review events of a card, or of every card of a note, oldest first: time (Unix ms), grade (1 Again … 4 Easy), the schedule after the review, and whether the review is live (not undone).\n\nExample: {\"note\": \"example/kaishi:oxygen\"}",
            write: false,
            destructive: false,
            schema: obj(
                json!({"card": {"type": "string", "description": "Card ID `<deck>:<note>:<variant>` (forward card: trailing `:`)."}, "note": note_key}),
                &[],
            ),
        },
        ToolDef {
            name: "stats",
            title: "Stats",
            description: "Counts by card state, due counts, reviews today, a due forecast, and true retention over 30 days.\n\nExample: {\"decks\": [\"example/kaishi\"], \"days\": 14}",
            write: false,
            destructive: false,
            schema: obj(
                json!({"decks": strs("Deck IDs (default: all)."), "tags": strs("Tags."), "days": {"type": "integer", "minimum": 1, "default": 30}}),
                &[],
            ),
        },
        ToolDef {
            name: "list_conflicts",
            title: "List conflicts",
            description: "Sync conflicts side by side: the value the server kept and the value that came second (SYNC_DESIGN §6.2). The learner resolves them in the apps or with `inza conflicts`.\n\nExample: {\"all\": false}",
            write: false,
            destructive: false,
            schema: obj(
                json!({"all": {"type": "boolean", "description": "Include resolved conflicts."}}),
                &[],
            ),
        },
        ToolDef {
            name: "export_deck",
            title: "Export a deck",
            description: "Exports a stored deck as a package with every ID kept. `format`: `files` (path → text, or {base64} for media) or `zip` (base64). `personal` is included only with include_personal.\n\nExample: {\"deck\": \"example/kaishi\", \"format\": \"files\"}",
            write: false,
            destructive: false,
            schema: obj(
                json!({"deck": deck, "format": {"type": "string", "enum": ["files", "zip"], "default": "files"}, "include_personal": {"type": "boolean"}}),
                &["deck"],
            ),
        },
        ToolDef {
            name: "format_help",
            title: "Deck format help",
            description: "The deck format rules with examples (the same text as `inza help <topic>`). Without a topic: the topic list.\n\nExample: {\"topic\": \"cloze\"}",
            write: false,
            destructive: false,
            schema: obj(json!({"topic": {"type": "string"}}), &[]),
        },
        ToolDef {
            name: "create_deck",
            title: "Create a deck",
            description: "Creates an empty deck. Use `author/name` IDs.\n\nExample: {\"id\": \"me/spanish\", \"title\": \"Spanish verbs\", \"language\": \"es\", \"idempotency_key\": \"create-spanish-1\"}",
            write: true,
            destructive: false,
            schema: obj(
                json!({"id": deck, "title": {"type": "string"}, "description": {"type": "string"}, "language": {"type": "string"}, "license": {"type": "string"}}),
                &["title"],
            ),
        },
        ToolDef {
            name: "edit_deck",
            title: "Edit a deck",
            description: "Changes a deck's title, description, language, or license. `null` clears an optional field.\n\nExample: {\"deck\": \"me/spanish\", \"title\": \"Spanish verbs B1\", \"idempotency_key\": \"rename-spanish-1\"}",
            write: true,
            destructive: false,
            schema: obj(
                json!({"deck": deck, "title": {"type": "string"}, "description": {"type": ["string", "null"]}, "language": {"type": ["string", "null"]}, "license": {"type": ["string", "null"]}}),
                &["deck"],
            ),
        },
        ToolDef {
            name: "delete_deck",
            title: "Delete a deck",
            description: "Deletes a deck and its notes. Answered cards are archived with their history; unanswered cards are deleted. `undo` brings it back.\n\nExample: {\"deck\": \"me/spanish\", \"idempotency_key\": \"delete-spanish-1\"}",
            write: true,
            destructive: true,
            schema: obj(json!({"deck": deck}), &["deck"]),
        },
        ToolDef {
            name: "create_note",
            title: "Create a note",
            description: "Adds a note to a deck. Its cards go after the deck's existing new cards. Invalid notes return the validator's problems with the fix, as `inza deck check` does.\n\nExamples:\n{\"deck\": \"me/chem\", \"note\": {\"id\": \"oxygen\", \"type\": \"prompt_response\", \"prompt\": \"Symbol for oxygen?\", \"answer\": \"O\", \"tags\": [\"elements\"]}, \"idempotency_key\": \"chem-oxygen-1\"}\n{\"deck\": \"me/rust\", \"note\": {\"id\": \"ownership\", \"type\": \"cloze\", \"text\": \"Each value has <span data-cloze=\\\"c1\\\">one owner</span>.\"}, \"idempotency_key\": \"rust-own-1\"}\n{\"deck\": \"me/jp\", \"note\": {\"id\": \"jp-watashi\", \"type\": \"prompt_response\", \"prompt\": [{\"html\": \"私\", \"language\": \"ja\", \"media\": [{\"kind\": \"audio\", \"src\": \"assets/audio/watashi.mp3\", \"side\": \"back\"}]}], \"answer\": \"I (polite)\", \"reverse\": \"I (polite)\"}, \"assets\": {\"assets/audio/watashi.mp3\": \"SUQzBAAAAAAA...\"}, \"idempotency_key\": \"jp-watashi-1\"}\n{\"deck\": \"me/anatomy\", \"note\": {\"id\": \"knee\", \"type\": \"occlusion\", \"image\": {\"src\": \"assets/images/knee.png\", \"alt\": \"Knee ligaments\"}, \"masks\": [{\"id\": \"acl\", \"answer\": \"Anterior cruciate ligament\", \"shapes\": [{\"kind\": \"rect\", \"x\": 510, \"y\": 320, \"w\": 180, \"h\": 70}]}]}, \"assets\": {\"assets/images/knee.png\": \"iVBORw0KGgo...\"}, \"idempotency_key\": \"knee-1\"}",
            write: true,
            destructive: false,
            schema: obj(
                json!({"deck": deck, "note": {"type": ["object", "string"], "description": NOTE_DOC}, "assets": assets}),
                &["deck", "note"],
            ),
        },
        ToolDef {
            name: "edit_note",
            title: "Edit a note",
            description: "Changes a note. Pass the whole note as `note`, or only the fields to replace as `set`. IDs of clozes and masks keep their cards and history; removing a reviewed cloze archives its card.\n\nExamples:\n{\"key\": \"me/chem:oxygen\", \"set\": {\"answer\": \"O (atomic number 8)\"}, \"idempotency_key\": \"chem-oxygen-2\"}\n{\"key\": \"me/chem:oxygen\", \"set\": {\"tags\": [\"elements\", \"gases\"]}, \"idempotency_key\": \"chem-oxygen-3\"}",
            write: true,
            destructive: false,
            schema: obj(
                json!({"key": note_key, "note": {"type": ["object", "string"], "description": NOTE_DOC},
                       "set": {"type": "object", "description": "Top-level note fields to replace, such as {\"answer\": \"...\"}."}, "assets": assets}),
                &["key"],
            ),
        },
        ToolDef {
            name: "delete_note",
            title: "Delete a note",
            description: "Deletes a note. Answered cards are archived with their history. A later import does not add the note back without asking.\n\nExample: {\"key\": \"me/chem:oxygen\", \"idempotency_key\": \"chem-del-1\"}",
            write: true,
            destructive: true,
            schema: obj(json!({"key": note_key}), &["key"]),
        },
        ToolDef {
            name: "change_tags",
            title: "Add or remove tags",
            description: "Adds and removes tags on notes. Tags are hierarchical (`jlpt/n5`), without whitespace or empty levels.\n\nExample: {\"notes\": [\"me/chem:oxygen\"], \"add\": [\"elements/gases\"], \"remove\": [\"todo\"], \"idempotency_key\": \"tags-1\"}",
            write: true,
            destructive: false,
            schema: obj(
                json!({"notes": strs("Note keys."), "add": strs("Tags to add."), "remove": strs("Tags to remove.")}),
                &["notes"],
            ),
        },
        ToolDef {
            name: "rename_tag",
            title: "Rename a tag",
            description: "Renames a tag and its children on every note (`jlpt` → `jp/jlpt` also renames `jlpt/n5`).\n\nExample: {\"from\": \"jlpt\", \"to\": \"jp/jlpt\", \"idempotency_key\": \"rename-jlpt-1\"}",
            write: true,
            destructive: false,
            schema: obj(
                json!({"from": {"type": "string"}, "to": {"type": "string"}}),
                &["from", "to"],
            ),
        },
        ToolDef {
            name: "set_deck_settings",
            title: "Change deck settings",
            description: "Changes the study settings of a deck's preset: new_per_day, reviews_per_day, learning_steps_mins, relearning_steps_mins, maximum_interval_days, desired_retention (0.70–0.99), leech_threshold, leech_action, bury_new, bury_reviews, bury_interday_learning, autoplay, name, and the order settings. A preset can be shared by several decks; pass `preset` to move this deck to its own preset first.\n\nExample: {\"deck\": \"example/kaishi\", \"settings\": {\"new_per_day\": 10, \"bury_new\": true}, \"idempotency_key\": \"kaishi-settings-1\"}",
            write: true,
            destructive: false,
            schema: obj(
                json!({"deck": deck, "settings": {"type": "object", "description": "Settings to change; see get_deck for the current values."},
                       "preset": {"type": "string", "description": "Preset ID to use for this deck (created from the current settings if new)."}}),
                &["deck"],
            ),
        },
        ToolDef {
            name: "set_user_settings",
            title: "Change account settings",
            description: "Changes account-wide study settings: timezone, day_start_hour (the day boundary used by every device), learn_ahead_mins, new_per_day, reviews_per_day, typed_answers, and similar.\n\nExample: {\"settings\": {\"timezone\": \"Europe/Berlin\", \"day_start_hour\": 4}, \"idempotency_key\": \"user-settings-1\"}",
            write: true,
            destructive: false,
            schema: obj(json!({"settings": {"type": "object"}}), &["settings"]),
        },
        ToolDef {
            name: "import_package",
            title: "Import a deck package",
            description: "Imports or updates a deck from a package (DECK_DESIGN §11): new notes are added, changed notes merge per field, learner edits are kept, and scheduling and history never change. Pass the package as `zip_base64`, or as `files` (path → text, or {\"base64\": ...} for media). A package is `deck.yaml` (format: open-deck, id: author/name, title), note files `notes/*.yaml` (a `notes:` list), and the media under `assets/`. Run with `preview: true` first to see what changes: an import cannot be undone. Invalid packages return every validator problem with its fix. `choices` sets conflicts, missing notes (keep/remove), and the target deck.\n\nExample: {\"files\": {\"deck.yaml\": \"format: open-deck\\nid: me/chem\\ntitle: Chemistry\\n\", \"notes/a.yaml\": \"notes:\\n  - {id: oxygen, type: prompt_response, prompt: Symbol for oxygen?, answer: O}\\n\"}, \"preview\": true, \"idempotency_key\": \"import-chem-1\"}",
            write: true,
            destructive: false,
            schema: obj(
                json!({"zip_base64": {"type": "string"}, "files": {"type": "object"}, "preview": {"type": "boolean"},
                       "choices": {"type": "object", "description": "ImportChoices: {target: {mode: auto|update|separate, deck_id?}, all_conflicts?: learner|package, all_missing?: keep|remove, missing?: {note: keep|remove}, conflicts?: {note: {field: learner|package}}, restore_deleted?: [note], rejected_renames?: [note]}"}}),
                &[],
            ),
        },
        ToolDef {
            name: "delete_review_history",
            title: "Delete review history",
            description: "Permanently deletes the review history of cards (of a card, a note, or a whole deck). This cannot be undone. Call it first without `confirm`: the dry run lists what would be deleted and returns a `confirm_token`; then call it again with the same arguments and `confirm` set to that token (valid 10 minutes).\n\nExample: {\"note\": \"me/chem:oxygen\", \"idempotency_key\": \"hist-1\"} → {\"dry_run\": true, \"confirm_token\": \"confirm-…\"}; then {\"note\": \"me/chem:oxygen\", \"confirm\": \"confirm-…\", \"idempotency_key\": \"hist-1\"}",
            write: true,
            destructive: true,
            schema: obj(
                json!({"card": {"type": "string"}, "note": note_key, "deck": deck, "confirm": {"type": "string", "description": "The confirm_token of the dry run."}}),
                &[],
            ),
        },
        ToolDef {
            name: "undo",
            title: "Undo",
            description: "Reverts the newest change made through MCP or the API that is not undone yet (the undo log), against the current state; call it again for the change before. An import and a review history deletion cannot be undone: when one is the newest change, undo fails and changes nothing.\n\nExample: {\"idempotency_key\": \"undo-1\"}",
            write: true,
            destructive: false,
            schema: obj(json!({}), &[]),
        },
    ];
    for t in &mut v {
        if t.write {
            t.schema["properties"]["idempotency_key"] = json!({"type": "string", "minLength": 1,
                "maxLength": crate::ops::MAX_IDEMPOTENCY_KEY_BYTES,
                "description": "A unique key for this change. Retrying with the same key returns the first result and changes nothing."});
            if let Some(r) = t.schema["required"].as_array_mut() {
                r.push(json!("idempotency_key"));
            }
        }
    }
    v
}

// ---- argument helpers ----

fn req_str(a: &Value, name: &str) -> OpResult<String> {
    match a.get(name) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        _ => Err(invalid(format!(
            "argument `{name}` is required (a non-empty string)"
        ))),
    }
}

fn opt_str(a: &Value, name: &str) -> OpResult<Option<String>> {
    match a.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(invalid(format!("argument `{name}` must be a string"))),
    }
}

fn strs(a: &Value, name: &str) -> OpResult<Vec<String>> {
    match a.get(name) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| invalid(format!("argument `{name}` must be a list of strings"))),
    }
}

fn opt_bool(a: &Value, name: &str) -> bool {
    a.get(name).and_then(Value::as_bool).unwrap_or(false)
}

fn opt_u64(a: &Value, name: &str, default: u64) -> u64 {
    a.get(name).and_then(Value::as_u64).unwrap_or(default)
}

fn to_json<T: serde::Serialize>(v: T) -> OpResult<Value> {
    serde_json::to_value(v).map_err(|e| OpError::Core(inza_core::Error::Decode(e.to_string())))
}

fn new_note_id() -> String {
    format!("n-{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// A note from the `note` argument: a JSON object or a YAML string in the
/// deck format. It is read with the package parser, so the problems are
/// those of `inza deck check`.
pub fn parse_note(v: &Value, default_id: Option<&str>) -> OpResult<deck::Note> {
    let text = match v {
        Value::String(s) => s.clone(),
        Value::Object(m) => {
            let mut m = m.clone();
            if !m.contains_key("id") {
                m.insert(
                    "id".into(),
                    Value::String(default_id.map_or_else(new_note_id, str::to_string)),
                );
            }
            Value::Object(m).to_string()
        }
        _ => return Err(invalid(format!("`note`: {NOTE_DOC}"))),
    };
    let file = if text.trim_start().starts_with("notes:") {
        text
    } else {
        // One note as the only item of a note file.
        let mut f = String::from("notes:\n");
        for (i, line) in text.trim_end().lines().enumerate() {
            f.push_str(if i == 0 { "  - " } else { "    " });
            f.push_str(line);
            f.push('\n');
        }
        f
    };
    let mut nf = deck::parse_note_file("note.yaml", &file)
        .map_err(|problems| OpError::Core(inza_core::Error::Deck(Report { problems })))?;
    match nf.notes.len() {
        1 => Ok(nf.notes.remove(0)),
        n => Err(invalid(format!(
            "`note` must hold exactly one note, not {n}"
        ))),
    }
}

/// Decodes the `assets` argument: path → `(bytes, asset ref)`.
fn decode_assets(a: &Value) -> OpResult<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    if let Some(m) = a.get("assets").and_then(Value::as_object) {
        for (p, v) in m {
            let s = v
                .as_str()
                .ok_or_else(|| invalid(format!("asset {p}: base64 string expected")))?;
            out.insert(
                p.clone(),
                B64.decode(s.trim())
                    .map_err(|e| invalid(format!("asset {p}: bad base64: {e}")))?,
            );
        }
    }
    Ok(out)
}

fn asset_refs(files: &BTreeMap<String, Vec<u8>>) -> Assets {
    files
        .iter()
        .map(|(p, b)| {
            let info = deck::image_info(b);
            (
                p.clone(),
                AssetRef {
                    sha256: deck::asset_hash(b),
                    width: info.map(|i| i.width),
                    height: info.map(|i| i.height),
                },
            )
        })
        .collect()
}

/// A package as a call passes it.
enum PackageArg {
    /// `zip_base64`, decoded.
    Zip(Vec<u8>),
    /// `files`.
    Files(deck::Files),
}

/// The package of a call: `zip_base64` or `files`.
fn package_arg(a: &Value) -> OpResult<PackageArg> {
    if let Some(z) = a.get("zip_base64").and_then(Value::as_str) {
        let bytes = B64
            .decode(z.trim())
            .map_err(|e| invalid(format!("zip_base64: {e}")))?;
        return Ok(PackageArg::Zip(bytes));
    }
    let Some(m) = a.get("files").and_then(Value::as_object) else {
        return Err(invalid("pass the package as `zip_base64` or `files`"));
    };
    let mut files = deck::Files::new();
    for (p, v) in m {
        let bytes = match v {
            Value::String(s) => s.as_bytes().to_vec(),
            Value::Object(o) => match o.get("base64").and_then(Value::as_str) {
                Some(b) => B64
                    .decode(b.trim())
                    .map_err(|e| invalid(format!("{p}: bad base64: {e}")))?,
                None => return Err(invalid(format!("{p}: text, or {{\"base64\": ...}}"))),
            },
            _ => return Err(invalid(format!("{p}: text, or {{\"base64\": ...}}"))),
        };
        files.insert(p.clone(), bytes);
    }
    Ok(PackageArg::Files(files))
}

/// The bytes that the entries of a ZIP unpack to, read through and not
/// held. `None`: more than `max`. A ZIP or entry that cannot be read counts
/// what was read of it; the import then reports it as the validator does.
fn unpacked_size(zip: &[u8], max: u64) -> Option<u64> {
    use std::io::Read;
    let Ok(mut archive) = zip::ZipArchive::new(std::io::Cursor::new(zip)) else {
        return Some(0);
    };
    let mut total = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else {
            continue;
        };
        let mut r = entry.take(max - total + 1);
        while let Ok(n) = r.read(&mut buf)
            && n > 0
        {
            total += n as u64;
        }
        if total > max {
            return None;
        }
    }
    Some(total)
}

/// Applies a flat or nested patch to a settings object: each key replaces
/// the field of that name at the top level or one level down.
fn patch_settings(target: &mut Value, patch: &Map<String, Value>) -> OpResult<()> {
    for (k, v) in patch {
        let t = target.as_object_mut().ok_or_else(|| invalid("settings"))?;
        if let Some(slot) = t.get_mut(k) {
            merge(slot, v);
            continue;
        }
        let mut done = false;
        for sub in t.values_mut() {
            if let Some(o) = sub.as_object_mut() {
                if let Some(slot) = o.get_mut(k) {
                    merge(slot, v);
                    done = true;
                    break;
                }
                for sub2 in o.values_mut() {
                    if let Some(slot) = sub2.as_object_mut().and_then(|o2| o2.get_mut(k)) {
                        merge(slot, v);
                        done = true;
                        break;
                    }
                }
                if done {
                    break;
                }
            }
        }
        if !done {
            return Err(invalid(format!(
                "unknown setting `{k}`; the current settings are: {target}"
            )));
        }
    }
    Ok(())
}

fn merge(slot: &mut Value, v: &Value) {
    match (slot.as_object_mut(), v.as_object()) {
        (Some(s), Some(p)) => {
            for (k, x) in p {
                merge(s.entry(k.clone()).or_insert(Value::Null), x);
            }
        }
        _ => *slot = v.clone(),
    }
}

fn args_hash(a: &Value) -> String {
    let mut a = a.clone();
    if let Some(o) = a.as_object_mut() {
        o.remove("confirm");
        o.remove("idempotency_key");
    }
    inza_sync::types::hex(&inza_sync::types::sha256(a.to_string().as_bytes()))
}

// ---- card text ----

/// The text of a card side for a terminal or an agent: the card tree's
/// text, with `[…]` for hidden clozes and `[image: alt]` for media.
pub fn card_text(card: &inza_core::render::Card) -> String {
    let v = serde_json::to_value(card).unwrap_or_default();
    let mut out = String::new();
    for area in ["front", "note_media", "answer", "personal"] {
        if let Some(a) = v.get(area) {
            walk(a, &mut out);
        }
    }
    let mut clean = String::new();
    for line in out.lines() {
        let l = line.trim_end();
        if l.is_empty() && (clean.is_empty() || clean.ends_with("\n\n")) {
            continue;
        }
        clean.push_str(l);
        clean.push('\n');
    }
    clean.trim().to_string()
}

fn walk(v: &Value, out: &mut String) {
    match v {
        Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
        Value::Object(m) => {
            let ty = m.get("type").and_then(Value::as_str).unwrap_or("");
            match ty {
                "text" => out.push_str(m.get("text").and_then(Value::as_str).unwrap_or("")),
                "line_break" => out.push('\n'),
                "ruby" => {
                    if let Some(b) = m.get("base") {
                        walk(b, out);
                    }
                    out.push('(');
                    if let Some(a) = m.get("annotation") {
                        walk(a, out);
                    }
                    out.push(')');
                }
                "math" => out.push_str("[math]"),
                "cloze_hole" => {
                    out.push_str(m.get("text").and_then(Value::as_str).unwrap_or("[…]"))
                }
                "input" => out.push_str("[type the answer]"),
                "typed_input" => out.push_str("[type the answer]\n"),
                "typed_results" => {}
                "occlusion" => out.push_str("[image with masks]\n"),
                "content" if m.get("collapsed").and_then(Value::as_bool) == Some(true) => {
                    out.push_str("(hint hidden)\n")
                }
                _ if m.contains_key("src") && m.contains_key("kind") => {
                    let kind = m.get("kind").and_then(Value::as_str).unwrap_or("media");
                    let name = m
                        .get("alt")
                        .or_else(|| m.get("label"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    out.push_str(&format!(
                        "[{kind}{}{name}]\n",
                        if name.is_empty() { "" } else { ": " }
                    ));
                }
                _ => {
                    if let Some(l) = m.get("label").and_then(Value::as_str) {
                        out.push_str(&format!("{l}: "));
                    }
                    for k in [
                        "blocks", "inlines", "items", "entries", "caption", "head", "body", "foot",
                        "cells", "parts", "media", "term", "details",
                    ] {
                        if let Some(x) = m.get(k) {
                            walk(x, out);
                            if k == "inlines" {
                                out.push('\n');
                            }
                        }
                    }
                    if m.contains_key("parts") || m.contains_key("cells") {
                        out.push('\n');
                    }
                }
            }
        }
        _ => {}
    }
}

/// The topic list or one topic of the format rules.
pub fn format_help(topic: Option<&str>) -> OpResult<String> {
    match topic {
        None => {
            let mut s =
                String::from("Deck format topics (DECK_DESIGN.md). Ask for one by name:\n\n");
            for t in deck::help_topics() {
                s.push_str(&format!("  {:<16} {}\n", t.name, t.summary));
            }
            Ok(s)
        }
        Some(t) => deck::help_topic(t)
            .map(|t| t.text.to_string())
            .ok_or_else(|| {
                let names: Vec<&str> = deck::help_topics().iter().map(|t| t.name).collect();
                invalid(format!("unknown topic `{t}`; topics: {}", names.join(", ")))
            }),
    }
}

/// Every topic, for the format rules resource.
pub fn format_rules() -> String {
    let mut s = String::from(
        "# Open Deck format rules\n\nThe rules of the deck format (DECK_DESIGN.md), by topic. Notes that the write tools take use the same format.\n",
    );
    for t in deck::help_topics() {
        s.push_str(&format!(
            "\n## {} — {}\n\n{}\n",
            t.name,
            t.summary,
            t.text.trim_end()
        ));
    }
    s
}

// ---- dispatch ----

/// Runs one operation for an account. Writes check and store the
/// idempotency key; the result of a write has `changes`.
pub async fn call(
    ops: &CoreOps,
    account: &AccountId,
    source: Source,
    name: &str,
    args: Value,
) -> OpResult<Value> {
    let defs = tools();
    let def = defs
        .iter()
        .find(|t| t.name == name)
        .ok_or_else(|| invalid(format!("unknown tool `{name}`")))?;
    ops.state().check_rate(account)?;
    let args = if args.is_null() { json!({}) } else { args };
    if !args.is_object() {
        return Err(invalid("arguments must be a JSON object"));
    }
    if !def.write {
        return read(ops, account, name, args).await;
    }
    let key = req_str(&args, "idempotency_key")?;
    let (o, a, n) = (ops.clone(), account.clone(), name.to_string());
    ops.once(account, Some(&key), name, async move {
        write(&o, &a, source, &n, args).await
    })
    .await
}

fn with_changes(result: Value, changes: Option<crate::ops::WriteInfo>) -> OpResult<Value> {
    Ok(json!({"result": result, "changes": to_json(changes)?}))
}

async fn read(ops: &CoreOps, account: &AccountId, name: &str, a: Value) -> OpResult<Value> {
    match name {
        "format_help" => Ok(json!({"text": format_help(opt_str(&a, "topic")?.as_deref())?})),
        "export_deck" => export(ops, account, a).await,
        _ => {
            let name = name.to_string();
            ops.read(account, move |s| read_sync(s, &name, &a)).await
        }
    }
}

fn read_sync(s: &mut Store, name: &str, a: &Value) -> OpResult<Value> {
    match name {
        "list_decks" => {
            let mut out = Vec::new();
            for d in s.decks()? {
                let n = s.deck_notes(&d.id, false)?.len();
                let mut v = to_json(&d)?;
                v["notes"] = json!(n);
                out.push(v);
            }
            Ok(Value::Array(out))
        }
        "get_deck" => {
            let id = req_str(a, "deck")?;
            let d = s.deck(&id)?;
            let preset = s.deck_preset(&id)?;
            let stats = s.stats(
                &StudyFilter {
                    decks: vec![id.clone()],
                    tags: Vec::new(),
                },
                7,
            )?;
            Ok(json!({"deck": d, "settings": preset, "stats": stats}))
        }
        "list_notes" => {
            let id = req_str(a, "deck")?;
            let tag = opt_str(a, "tag")?;
            let text = opt_str(a, "text")?.map(|t| t.to_lowercase());
            let notes: Vec<_> = s
                .deck_notes(&id, opt_bool(a, "include_archived"))?
                .into_iter()
                .filter(|n| {
                    tag.as_ref().is_none_or(|t| {
                        n.note
                            .tags
                            .iter()
                            .any(|x| x == t || x.starts_with(&format!("{t}/")))
                    })
                })
                .filter(|n| {
                    text.as_ref().is_none_or(|t| {
                        serde_json::to_string(&n.note)
                            .unwrap_or_default()
                            .to_lowercase()
                            .contains(t)
                    })
                })
                .collect();
            let total = notes.len();
            let offset = opt_u64(a, "offset", 0) as usize;
            let limit = opt_u64(a, "limit", 100) as usize;
            let page: Vec<_> = notes.into_iter().skip(offset).take(limit).collect();
            Ok(json!({"total": total, "offset": offset, "notes": page}))
        }
        "get_note" => {
            let key = req_str(a, "key")?;
            Ok(json!({"note": s.note(&key)?, "cards": s.note_cards(&key)?}))
        }
        "search_cards" => {
            let q: SearchQuery =
                serde_json::from_value(a.clone()).map_err(|e| invalid(format!("search: {e}")))?;
            to_json(s.search(&q)?)
        }
        "list_tags" => Ok(Value::Array(
            s.tags()?
                .into_iter()
                .map(|(t, n)| json!({"tag": t, "notes": n}))
                .collect(),
        )),
        "due_cards" => {
            let filter = StudyFilter {
                decks: strs(a, "decks")?,
                tags: strs(a, "tags")?,
            };
            let q = s.queue(&filter)?;
            let limit = opt_u64(a, "limit", 20) as usize;
            let mut cards = Vec::new();
            for e in q.learning.iter().chain(q.main.iter()).take(limit) {
                let shown = s.show_card(&e.card_id, Side::Front)?;
                cards.push(json!({"card_id": e.card_id, "note_key": shown.note_key, "deck_id": e.deck_id, "kind": e.kind,
                                  "due_ms": e.due_ms, "front": card_text(&shown.card)}));
            }
            Ok(json!({"counts": q.counts, "cards": cards}))
        }
        "review_history" => {
            let cards = match (opt_str(a, "card")?, opt_str(a, "note")?) {
                (Some(c), _) => vec![c],
                (None, Some(n)) => s.note_cards(&n)?.into_iter().map(|c| c.id).collect(),
                (None, None) => return Err(invalid("pass `card` or `note`")),
            };
            let mut out = Vec::new();
            for c in cards {
                let reviews: Vec<Value> = s
                    .card_history(&c)?
                    .into_iter()
                    .map(|(time, grade, schedule, live)| json!({"time_ms": time, "grade": grade, "schedule": schedule, "live": live}))
                    .collect();
                out.push(json!({"card_id": c, "reviews": reviews}));
            }
            Ok(json!({"cards": out}))
        }
        "stats" => {
            let filter = StudyFilter {
                decks: strs(a, "decks")?,
                tags: strs(a, "tags")?,
            };
            to_json(s.stats(&filter, opt_u64(a, "days", 30) as u32)?)
        }
        "list_conflicts" => to_json(s.conflicts(!opt_bool(a, "all"))?),
        other => Err(invalid(format!("unknown tool `{other}`"))),
    }
}

async fn export(ops: &CoreOps, account: &AccountId, a: Value) -> OpResult<Value> {
    let deck_id = req_str(&a, "deck")?;
    let format = opt_str(&a, "format")?.unwrap_or_else(|| "files".into());
    if format != "files" && format != "zip" {
        return Err(invalid("format is `files` or `zip`"));
    }
    let opts = ExportOptions {
        include_personal: opt_bool(&a, "include_personal"),
    };
    let d2 = deck_id.clone();
    let shas = ops
        .read(account, move |s| {
            let mut v: Vec<String> = s
                .deck_notes(&d2, false)?
                .into_iter()
                .flat_map(|n| n.assets.into_values().map(|a| a.sha256))
                .collect();
            v.sort();
            v.dedup();
            Ok(v)
        })
        .await?;
    let blobs = ops.get_blobs(account, shas).await?;
    ops.read(account, move |s| {
        for b in &blobs {
            s.put_media(b)?;
        }
        // put_media writes only the local media table, no events.
        let files = s.export_files(&deck_id, &opts)?;
        if format == "zip" {
            return Ok(
                json!({"deck": deck_id, "zip_base64": B64.encode(deck::files_to_zip(&files))}),
            );
        }
        let mut m = Map::new();
        for (p, b) in files {
            let v = match String::from_utf8(b) {
                Ok(t) if !p.starts_with("assets/") => Value::String(t),
                Ok(t) => json!({"base64": B64.encode(t.as_bytes())}),
                Err(e) => json!({"base64": B64.encode(e.into_bytes())}),
            };
            m.insert(p, v);
        }
        Ok(json!({"deck": deck_id, "files": m}))
    })
    .await
}

async fn write(
    ops: &CoreOps,
    account: &AccountId,
    source: Source,
    name: &str,
    a: Value,
) -> OpResult<Value> {
    match name {
        "undo" => ops.undo(account, source).await,
        "import_package" => import(ops, account, source, a).await,
        "delete_review_history" => delete_history(ops, account, source, a).await,
        "create_note" | "edit_note" => {
            let files = decode_assets(&a)?;
            ops.put_blobs(account, files.values().cloned().collect())
                .await?;
            let assets = asset_refs(&files);
            let n = name.to_string();
            ops.write(account, source, name, move |s| {
                if n == "create_note" {
                    let deck_id = req_str(&a, "deck")?;
                    let note = parse_note(a.get("note").unwrap_or(&Value::Null), None)?;
                    let key = s.create_note(&deck_id, note, &assets)?;
                    Ok(json!({"key": key, "cards": s.note_cards(&key)?}))
                } else {
                    let key = req_str(&a, "key")?;
                    let current = s.note(&key)?;
                    let note = match (a.get("note"), a.get("set").and_then(Value::as_object)) {
                        (Some(n), None) => parse_note(n, Some(&current.note_id))?,
                        (None, Some(set)) => {
                            let mut v = to_json(&current.note)?;
                            for (k, x) in set {
                                if k == "id" || k == "type" {
                                    return Err(invalid(format!(
                                        "`set` cannot change `{k}`; pass the whole note as `note`"
                                    )));
                                }
                                v[k] = x.clone();
                            }
                            parse_note(&v, None)?
                        }
                        _ => {
                            return Err(invalid(
                                "pass either `note` (the whole note) or `set` (fields to replace)",
                            ));
                        }
                    };
                    if note.id != current.note_id {
                        return Err(invalid(format!(
                            "the note ID is `{}`; a different ID is a new note",
                            current.note_id
                        )));
                    }
                    let changes = s.edit_note(&key, note, &assets, &BTreeMap::new())?;
                    Ok(json!({"key": key, "cards": changes}))
                }
            })
            .await
        }
        _ => {
            let n = name.to_string();
            ops.write(account, source, name, move |s| write_sync(s, &n, &a))
                .await
        }
    }
}

fn write_sync(s: &mut Store, name: &str, a: &Value) -> OpResult<Value> {
    let opt_opt = |k: &str| -> OpResult<Option<Option<String>>> {
        match a.get(k) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(Value::String(x)) if x.is_empty() => Ok(Some(None)),
            Some(Value::String(x)) => Ok(Some(Some(x.clone()))),
            Some(_) => Err(invalid(format!("`{k}` must be a string or null"))),
        }
    };
    match name {
        "create_deck" => {
            let id = s.create_deck(opt_str(a, "id")?.as_deref(), &req_str(a, "title")?)?;
            let e = DeckEdit {
                description: opt_opt("description")?,
                language: opt_opt("language")?,
                license: opt_opt("license")?,
                ..DeckEdit::default()
            };
            s.edit_deck(&id, &e)?;
            Ok(json!({"deck": s.deck(&id)?}))
        }
        "edit_deck" => {
            let id = req_str(a, "deck")?;
            let e = DeckEdit {
                title: opt_str(a, "title")?,
                description: opt_opt("description")?,
                language: opt_opt("language")?,
                license: opt_opt("license")?,
                preset: None,
            };
            s.edit_deck(&id, &e)?;
            Ok(json!({"deck": s.deck(&id)?}))
        }
        "delete_deck" => {
            let id = req_str(a, "deck")?;
            s.delete_deck(&id)?;
            Ok(json!({"deleted": id}))
        }
        "delete_note" => to_json(s.delete_note(&req_str(a, "key")?)?),
        "change_tags" => {
            s.change_tags(&strs(a, "notes")?, &strs(a, "add")?, &strs(a, "remove")?)?;
            Ok(json!({"ok": true}))
        }
        "rename_tag" => {
            Ok(json!({"notes_changed": s.rename_tag(&req_str(a, "from")?, &req_str(a, "to")?)?}))
        }
        "set_deck_settings" => {
            let id = req_str(a, "deck")?;
            if let Some(p) = opt_str(a, "preset")?
                && s.deck(&id)?.preset != p
            {
                let mut cur = s.deck_preset(&id)?;
                if s.preset(&p)?.id != cur.id {
                    // Start the new preset from the deck's current settings.
                    cur.id = p.clone();
                    cur.name = p.clone();
                    s.set_preset(&cur)?;
                }
                s.edit_deck(
                    &id,
                    &DeckEdit {
                        preset: Some(p),
                        ..DeckEdit::default()
                    },
                )?;
            }
            if let Some(patch) = a.get("settings").and_then(Value::as_object) {
                let cur = s.deck_preset(&id)?;
                let mut v = to_json(&cur)?;
                patch_settings(&mut v, patch)?;
                let mut p: PresetView =
                    serde_json::from_value(v).map_err(|e| invalid(format!("settings: {e}")))?;
                p.id = cur.id;
                s.set_preset(&p)?;
            }
            Ok(json!({"deck": id, "settings": s.deck_preset(&id)?}))
        }
        "set_user_settings" => {
            let patch = a
                .get("settings")
                .and_then(Value::as_object)
                .ok_or_else(|| invalid("`settings` is an object"))?;
            let mut v = to_json(s.user_settings()?)?;
            patch_settings(&mut v, patch)?;
            let u: UserSettingsView =
                serde_json::from_value(v).map_err(|e| invalid(format!("settings: {e}")))?;
            s.set_user_settings(&u)?;
            Ok(json!({"settings": s.user_settings()?}))
        }
        other => Err(invalid(format!("unknown tool `{other}`"))),
    }
}

/// `import_package`. A ZIP unpacks to at most the server's unpacked
/// package budget ([`AppState::unpacked`](crate::app::AppState)), and holds
/// its unpacked size of the budget until the import ends: the body limit
/// and its budget count the compressed body, and a body of a few KiB can
/// unpack to the deck format's 1 GiB.
async fn import(ops: &CoreOps, account: &AccountId, source: Source, a: Value) -> OpResult<Value> {
    let package = package_arg(&a)?;
    let budget = ops.state().unpacked();
    let unpacked = match &package {
        PackageArg::Zip(z) => unpacked_size(z, budget.bytes() as u64).ok_or_else(|| {
            OpError::TooLarge(format!(
                "the package unpacks to more than {} MiB, the most that this server imports at once; import it with the app or the CLI, or split the deck",
                budget.bytes() / crate::api::MIB
            ))
        })?,
        PackageArg::Files(_) => 0,
    };
    let _share = budget.share(unpacked as usize).await;
    let prepared = crate::ops::blocking(move || {
        Ok(match package {
            PackageArg::Zip(z) => inza_core::import::prepare_zip_bytes(z)?,
            PackageArg::Files(f) => inza_core::import::prepare_files(f)?,
        })
    })
    .await?;
    let choices: ImportChoices = match a.get("choices") {
        None | Some(Value::Null) => ImportChoices::default(),
        Some(c) => {
            serde_json::from_value(c.clone()).map_err(|e| invalid(format!("choices: {e}")))?
        }
    };
    if opt_bool(&a, "preview") {
        let v = ops
            .read(account, move |s| Ok(s.preview_import(&prepared, &choices)?))
            .await?;
        return Ok(json!({"preview": v}));
    }
    let (prepared, blobs) = crate::ops::blocking(move || {
        let mut blobs = Vec::with_capacity(prepared.assets.len());
        for x in prepared.assets.values() {
            let mut bytes = Vec::with_capacity(x.size as usize);
            if let Some(src) = &x.source {
                src.read(&mut |chunk| {
                    bytes.extend_from_slice(chunk);
                    Ok(())
                })
                .map_err(|e| invalid(format!("asset {}: {e}", x.sha256)))?;
            }
            blobs.push(bytes);
        }
        Ok((prepared, blobs))
    })
    .await?;
    ops.put_blobs(account, blobs).await?;
    ops.write(account, source, "import_package", move |s| {
        Ok(s.apply_import(&prepared, &choices)?)
    })
    .await
}

async fn delete_history(
    ops: &CoreOps,
    account: &AccountId,
    source: Source,
    a: Value,
) -> OpResult<Value> {
    let a2 = a.clone();
    let cards: Vec<(String, usize)> = ops
        .read(account, move |s| {
            let ids: Vec<String> = match (
                opt_str(&a2, "card")?,
                opt_str(&a2, "note")?,
                opt_str(&a2, "deck")?,
            ) {
                (Some(c), None, None) => vec![c],
                (None, Some(n), None) => s.note_cards(&n)?.into_iter().map(|c| c.id).collect(),
                (None, None, Some(d)) => {
                    let mut v = Vec::new();
                    for n in s.deck_notes(&d, true)? {
                        v.extend(s.note_cards(&n.key)?.into_iter().map(|c| c.id));
                    }
                    v
                }
                _ => return Err(invalid("pass exactly one of `card`, `note`, `deck`")),
            };
            let mut out = Vec::new();
            for c in ids {
                let n = s.card_history(&c)?.len();
                out.push((c, n));
            }
            Ok(out)
        })
        .await?;
    let reviews: usize = cards.iter().map(|(_, n)| n).sum();
    // The token confirms what the dry run listed: the arguments and the
    // reviews of each card. A review added since then makes it fail, so
    // nothing is deleted that the learner was not shown.
    let hash = inza_sync::types::hex(&inza_sync::types::sha256(
        format!("{}{}", args_hash(&a), json!(cards)).as_bytes(),
    ));
    let Some(token) = opt_str(&a, "confirm")? else {
        let token = ops
            .new_confirm_token(account, "delete_review_history", &hash)
            .await?;
        return Ok(json!({
            "dry_run": true,
            "cards": cards.iter().map(|(c, n)| json!({"card_id": c, "reviews": n})).collect::<Vec<_>>(),
            "reviews": reviews,
            "confirm_token": token,
            "message": format!("This permanently deletes {reviews} reviews of {} cards and cannot be undone. To confirm, call again with the same arguments and \"confirm\": \"{token}\".", cards.len()),
        }));
    };
    ops.use_confirm_token(account, &token, "delete_review_history", &hash)
        .await?;
    let ids: Vec<RecordId> = cards
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(c, _)| RecordId::from(c.as_str()))
        .collect();
    let value = json!({"deleted_reviews": reviews, "cards": cards.len()});
    if ids.is_empty() {
        // Nothing to delete, but the call still counts as a write for its
        // idempotency key.
        return with_changes(value, Some(crate::ops::WriteInfo::default()));
    }
    let ran = crate::ops::Ran {
        value,
        bodies: vec![Body::ReviewHistoryDelete { cards: ids }],
        // A history deletion has no undo record.
        undo: None,
    };
    ops.commit(account, source, "delete_review_history", ran)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The notes in the examples of the note tools are valid: an agent
    /// that copies one gets no validator error.
    #[test]
    fn note_examples_are_valid_notes() {
        let mut n = 0;
        for t in tools().iter().filter(|t| t.name.ends_with("_note")) {
            for line in t.description.lines().filter(|l| l.starts_with('{')) {
                let v: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
                if let Some(note) = v.get("note") {
                    parse_note(note, None).unwrap_or_else(|e| panic!("{line}: {}", e.to_json()));
                    n += 1;
                }
            }
        }
        assert!(n >= 4, "{n} examples");
    }
}
