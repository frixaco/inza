//! JSON Schemas for `deck.yaml` and note files (for editor autocompletion).
//! The validator still checks what a schema cannot, such as the HTML inside
//! strings.

/// JSON Schema (draft 2020-12) for `deck.yaml`.
pub const DECK_SCHEMA: &str = include_str!("../schema/deck.schema.json");

/// JSON Schema (draft 2020-12) for files under `notes/`.
pub const NOTES_SCHEMA: &str = include_str!("../schema/notes.schema.json");
