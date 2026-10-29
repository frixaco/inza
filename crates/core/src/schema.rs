//! Record types, stable field IDs, and record IDs of the Inza domain on top
//! of `inza-sync` records (SYNC_DESIGN §5.2, §6).
//!
//! Field IDs are stable forever: a field is never renumbered and an ID is
//! never reused for another meaning. Every value is CBOR. "Absent" is CBOR
//! `null`: sync has no field removal, so clearing an optional field writes
//! `null`, and a missing field reads as `null`.
//!
//! # Record IDs
//!
//! Deck, note, and mask IDs cannot contain `:` (DECK_DESIGN §5), so `:`
//! separates the parts:
//!
//! | Record | ID |
//! |---|---|
//! | deck | `<deck id>` (the account deck ID; the package ID on first import) |
//! | note | `<deck id>:<note id>` |
//! | card | `<deck id>:<note id>:<variant id>` (forward card: trailing `:`) |
//! | preset | preset name, `default` for the default preset |
//! | user settings | `user` |
//! | note type | `prompt_response`, `cloze`, `occlusion` |
//!
//! # Field IDs
//!
//! **Deck** (record type 1)
//!
//! | ID | Field | Value |
//! |---|---|---|
//! | 1 | `title` | text |
//! | 2 | `description` | text or null |
//! | 3 | `language` | text or null |
//! | 4 | `license` | text or null |
//! | 5 | `package_id` | text: the package deck ID this deck imports (a separate deck remembers it, DECK §11 Deck matching) |
//! | 6 | `preset` | text: preset record ID |
//! | 7 | `base_manifest` | map: manifest fields of the last import (three-way merge of deck metadata) |
//!
//! **Note** (record type 2). Tags are the record's sync tag set (§4 Sets).
//!
//! | ID | Field | Value |
//! |---|---|---|
//! | 1 | `type` | text note type. The [`Schema`](inza_sync::hooks::Schema) type field (§6.1) |
//! | 10 | `language` | text or null |
//! | 11 | `media` | note-level media list or null |
//! | 12 | `prompt` | content (prompt_response, occlusion) |
//! | 13 | `answer` | content |
//! | 14 | `hint` | content or null |
//! | 15 | `typed` | text (prompt_response) or `true` (cloze) or null |
//! | 16 | `reverse` | content or null |
//! | 17 | `text` | content (cloze) |
//! | 18 | `extra` | content or null |
//! | 19 | `image` | occlusion image `{src, alt}` |
//! | 20 | `hide` | text `all` / `one` |
//! | 21 | `personal` | content or null. Never overwritten by an import |
//! | 22 | `mask_order` | list of mask IDs (card order) |
//! | 30 | `base` | map field name → hash of the last imported package version (DECK §11 Learner edits). Absent: created by the learner |
//! | 31 | `base_tags` | list: tags of the last import (per-tag merge) |
//! | 32 | `base_type` | text: note type of the last import |
//! | 33 | `keep` | `true`: the learner chose Keep for this missing note; not asked again |
//! | 34 | `assets` | map asset path → `[sha256 bytes, width or null, height or null]`: the blobs the note's media name (§10) |
//! | 2³¹ + h | `masks/<id>` | `[mask id, mask or null]`; `h` = 31 bits of BLAKE3(`masks/<id>`) |
//!
//! **Card** (record type 3). The schedule is derived from card events (§7).
//! Status `archived` is an archived card (DECK §11 Cards).
//!
//! | ID | Field | Value |
//! |---|---|---|
//! | 1 | `deck` | text |
//! | 2 | `note` | text note ID |
//! | 3 | `variant` | text variant ID |
//! | 4 | `suspended` | bool |
//! | 5 | `buried_until` | day number or null (manual bury) |
//! | 6 | `position` | new-card position (package load order) |
//!
//! **Preset** (record type 4): deck study options, one field per option of
//! [`inza_sched::DeckPreset`]. FSRS parameters live in the sync crate's
//! `fsrs_params_set` records keyed by preset ID.
//!
//! | ID | Field | ID | Field |
//! |---|---|---|---|
//! | 1 | `name` | 10 | `bury_new` |
//! | 2 | `new_per_day` | 11 | `bury_reviews` |
//! | 3 | `reviews_per_day` | 12 | `bury_interday_learning` |
//! | 4 | `learning_steps_mins` | 13 | `new_gather` |
//! | 5 | `relearning_steps_mins` | 14 | `review_order` |
//! | 6 | `maximum_interval_days` | 15 | `new_review_mix` |
//! | 7 | `desired_retention` | 16 | `interday_learning_mix` |
//! | 8 | `leech_threshold` | 17 | `autoplay` |
//! | 9 | `leech_action` | | |
//!
//! **User settings** (record type 5, ID `user`): one per account (ABOUT
//! "day boundary and timezone are one setting per user").
//!
//! | ID | Field | ID | Field |
//! |---|---|---|---|
//! | 1 | `timezone` | 5 | `reviews_per_day` |
//! | 2 | `day_start_hour` | 6 | `new_cards_ignore_review_limit` |
//! | 3 | `learn_ahead_mins` | 7 | `load_balancing` |
//! | 4 | `new_per_day` | 8 | `typed_answers` |
//!
//! **Note type** (record type 6): the learner's display names of the three
//! built-in note types and their fields. A field rename is a `record_edit`
//! here, never a schema change.
//!
//! | ID | Field | Value |
//! |---|---|---|
//! | 1 | `name` | text |
//! | 2 | `field_names` | map field name → display name |

use inza_sync::hooks::Schema;
use inza_sync::types::{FieldId, RecordId, RecordKey, RecordType, blake3_hash};

pub const DECK: RecordType = 1;
pub const NOTE: RecordType = 2;
pub const CARD: RecordType = 3;
pub const PRESET: RecordType = 4;
pub const USER: RecordType = 5;
pub const NOTE_TYPE: RecordType = 6;

/// The user settings record ID.
pub const USER_ID: &str = "user";
/// The default preset ID.
pub const DEFAULT_PRESET: &str = "default";

/// Deck fields.
pub mod deck {
    use super::FieldId;
    pub const TITLE: FieldId = 1;
    pub const DESCRIPTION: FieldId = 2;
    pub const LANGUAGE: FieldId = 3;
    pub const LICENSE: FieldId = 4;
    pub const PACKAGE_ID: FieldId = 5;
    pub const PRESET: FieldId = 6;
    pub const BASE_MANIFEST: FieldId = 7;
}

/// Note fields.
pub mod note {
    use super::FieldId;
    pub const TYPE: FieldId = 1;
    pub const LANGUAGE: FieldId = 10;
    pub const MEDIA: FieldId = 11;
    pub const PROMPT: FieldId = 12;
    pub const ANSWER: FieldId = 13;
    pub const HINT: FieldId = 14;
    pub const TYPED: FieldId = 15;
    pub const REVERSE: FieldId = 16;
    pub const TEXT: FieldId = 17;
    pub const EXTRA: FieldId = 18;
    pub const IMAGE: FieldId = 19;
    pub const HIDE: FieldId = 20;
    pub const PERSONAL: FieldId = 21;
    pub const MASK_ORDER: FieldId = 22;
    pub const BASE: FieldId = 30;
    pub const BASE_TAGS: FieldId = 31;
    pub const BASE_TYPE: FieldId = 32;
    pub const KEEP: FieldId = 33;
    pub const ASSETS: FieldId = 34;
    /// Mask fields have IDs at or above this value.
    pub const MASK_START: FieldId = 1 << 31;

    /// The content fields with fixed IDs, by the field names of
    /// `inza_deck::note_field_hashes`.
    pub const NAMED: [(&str, FieldId); 11] = [
        ("language", LANGUAGE),
        ("media", MEDIA),
        ("prompt", PROMPT),
        ("answer", ANSWER),
        ("hint", HINT),
        ("typed", TYPED),
        ("reverse", REVERSE),
        ("text", TEXT),
        ("extra", EXTRA),
        ("image", IMAGE),
        ("hide", HIDE),
    ];
}

/// Card fields.
pub mod card {
    use super::FieldId;
    pub const DECK: FieldId = 1;
    pub const NOTE: FieldId = 2;
    pub const VARIANT: FieldId = 3;
    pub const SUSPENDED: FieldId = 4;
    pub const BURIED_UNTIL: FieldId = 5;
    pub const POSITION: FieldId = 6;
}

/// Preset fields.
pub mod preset {
    use super::FieldId;
    pub const NAME: FieldId = 1;
    pub const NEW_PER_DAY: FieldId = 2;
    pub const REVIEWS_PER_DAY: FieldId = 3;
    pub const LEARNING_STEPS: FieldId = 4;
    pub const RELEARNING_STEPS: FieldId = 5;
    pub const MAXIMUM_INTERVAL: FieldId = 6;
    pub const DESIRED_RETENTION: FieldId = 7;
    pub const LEECH_THRESHOLD: FieldId = 8;
    pub const LEECH_ACTION: FieldId = 9;
    pub const BURY_NEW: FieldId = 10;
    pub const BURY_REVIEWS: FieldId = 11;
    pub const BURY_INTERDAY: FieldId = 12;
    pub const NEW_GATHER: FieldId = 13;
    pub const REVIEW_ORDER: FieldId = 14;
    pub const NEW_REVIEW_MIX: FieldId = 15;
    pub const INTERDAY_MIX: FieldId = 16;
    pub const AUTOPLAY: FieldId = 17;
}

/// User settings fields.
pub mod user {
    use super::FieldId;
    pub const TIMEZONE: FieldId = 1;
    pub const DAY_START_HOUR: FieldId = 2;
    pub const LEARN_AHEAD_MINS: FieldId = 3;
    pub const NEW_PER_DAY: FieldId = 4;
    pub const REVIEWS_PER_DAY: FieldId = 5;
    pub const NEW_IGNORE_REVIEW_LIMIT: FieldId = 6;
    pub const LOAD_BALANCING: FieldId = 7;
    pub const TYPED_ANSWERS: FieldId = 8;
}

/// Note type fields.
pub mod note_type {
    use super::FieldId;
    pub const NAME: FieldId = 1;
    pub const FIELD_NAMES: FieldId = 2;
}

/// The field ID of `masks/<mask_id>`.
pub fn mask_field(mask_id: &str) -> FieldId {
    let h = blake3_hash(format!("masks/{mask_id}").as_bytes());
    note::MASK_START | (u32::from_be_bytes([h[0], h[1], h[2], h[3]]) & 0x7fff_ffff)
}

/// The field ID of a merge field name (`prompt`, `masks/acl`, ...).
pub fn field_id(name: &str) -> Option<FieldId> {
    if let Some(m) = name.strip_prefix("masks/") {
        return Some(mask_field(m));
    }
    note::NAMED
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, f)| *f)
}

/// The sync schema: cards are record type [`CARD`]; a note's type is field
/// [`note::TYPE`].
pub fn schema() -> Schema {
    Schema::new(CARD).with_type_field(NOTE, note::TYPE)
}

pub fn deck_key(deck: &str) -> RecordKey {
    RecordKey::new(DECK, deck)
}

pub fn note_key(deck: &str, note: &str) -> RecordKey {
    RecordKey::new(NOTE, format!("{deck}:{note}"))
}

pub fn card_key(deck: &str, note: &str, variant: &str) -> RecordKey {
    RecordKey::new(CARD, card_id(deck, note, variant))
}

/// The card ID string, also used as the scheduler's card ID (fuzz seed).
pub fn card_id(deck: &str, note: &str, variant: &str) -> String {
    format!("{deck}:{note}:{variant}")
}

/// `(deck, note)` of a note record ID.
pub fn parse_note_id(id: &RecordId) -> Option<(String, String)> {
    let s = std::str::from_utf8(&id.0).ok()?;
    let (d, n) = s.split_once(':')?;
    (!n.contains(':')).then(|| (d.to_string(), n.to_string()))
}

/// `(deck, note, variant)` of a card ID.
pub fn parse_card_id(id: &str) -> Option<(String, String, String)> {
    let mut it = id.splitn(3, ':');
    let (d, n, v) = (it.next()?, it.next()?, it.next()?);
    (!v.contains(':')).then(|| (d.to_string(), n.to_string(), v.to_string()))
}

pub fn id_str(id: &RecordId) -> String {
    String::from_utf8_lossy(&id.0).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        let c = card_id("me/deck", "n1", "");
        assert_eq!(
            parse_card_id(&c),
            Some(("me/deck".into(), "n1".into(), String::new()))
        );
        let k = note_key("me/deck", "kaishi-0002-私");
        assert_eq!(
            parse_note_id(&k.id),
            Some(("me/deck".into(), "kaishi-0002-私".into()))
        );
        assert!(mask_field("acl") >= note::MASK_START);
        assert_ne!(mask_field("acl"), mask_field("meniscus"));
        assert_eq!(field_id("masks/acl"), Some(mask_field("acl")));
        assert_eq!(field_id("prompt"), Some(note::PROMPT));
    }
}
