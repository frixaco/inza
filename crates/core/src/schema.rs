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

/// Declares field ID constants and `NAMES`, the table of their names.
macro_rules! fields {
    ($($(#[$doc:meta])* $name:ident = $id:expr, $text:literal;)*) => {
        $($(#[$doc])* pub const $name: FieldId = $id;)*
        /// Every named field and its name.
        pub const NAMES: &[(FieldId, &str)] = &[$(($name, $text)),*];
    };
}

/// Deck fields.
pub mod deck {
    use super::FieldId;
    fields! {
        TITLE = 1, "title";
        DESCRIPTION = 2, "description";
        LANGUAGE = 3, "language";
        LICENSE = 4, "license";
        PACKAGE_ID = 5, "package_id";
        PRESET = 6, "preset";
        BASE_MANIFEST = 7, "base_manifest";
    }
}

/// Note fields.
pub mod note {
    use super::FieldId;
    fields! {
        TYPE = 1, "type";
        LANGUAGE = 10, "language";
        MEDIA = 11, "media";
        PROMPT = 12, "prompt";
        ANSWER = 13, "answer";
        HINT = 14, "hint";
        TYPED = 15, "typed";
        REVERSE = 16, "reverse";
        TEXT = 17, "text";
        EXTRA = 18, "extra";
        IMAGE = 19, "image";
        HIDE = 20, "hide";
        PERSONAL = 21, "personal";
        MASK_ORDER = 22, "mask_order";
        BASE = 30, "base";
        BASE_TAGS = 31, "base_tags";
        BASE_TYPE = 32, "base_type";
        KEEP = 33, "keep";
        ASSETS = 34, "assets";
        /// `true` on the tombstone of a note that a deck delete removed
        /// (not the learner one by one): the deck's re-import or restore
        /// brings it back.
        DELETED_WITH_DECK = 35, "deleted_with_deck";
    }
    /// Mask fields have IDs at or above this value.
    pub const MASK_START: FieldId = 1 << 31;

    /// The fields that an import merges one by one, besides masks: the
    /// field names of `inza_deck::note_field_hashes`.
    pub const MERGED: [FieldId; 11] = [
        LANGUAGE, MEDIA, PROMPT, ANSWER, HINT, TYPED, REVERSE, TEXT, EXTRA, IMAGE, HIDE,
    ];
}

/// Card fields.
pub mod card {
    use super::FieldId;
    fields! {
        DECK = 1, "deck";
        NOTE = 2, "note";
        VARIANT = 3, "variant";
        SUSPENDED = 4, "suspended";
        BURIED_UNTIL = 5, "buried_until";
        POSITION = 6, "position";
    }
}

/// Preset fields.
pub mod preset {
    use super::FieldId;
    fields! {
        NAME = 1, "name";
        NEW_PER_DAY = 2, "new_per_day";
        REVIEWS_PER_DAY = 3, "reviews_per_day";
        LEARNING_STEPS = 4, "learning_steps_mins";
        RELEARNING_STEPS = 5, "relearning_steps_mins";
        MAXIMUM_INTERVAL = 6, "maximum_interval_days";
        DESIRED_RETENTION = 7, "desired_retention";
        LEECH_THRESHOLD = 8, "leech_threshold";
        LEECH_ACTION = 9, "leech_action";
        BURY_NEW = 10, "bury_new";
        BURY_REVIEWS = 11, "bury_reviews";
        BURY_INTERDAY = 12, "bury_interday_learning";
        NEW_GATHER = 13, "new_gather";
        REVIEW_ORDER = 14, "review_order";
        NEW_REVIEW_MIX = 15, "new_review_mix";
        INTERDAY_MIX = 16, "interday_learning_mix";
        AUTOPLAY = 17, "autoplay";
    }
}

/// User settings fields.
pub mod user {
    use super::FieldId;
    fields! {
        TIMEZONE = 1, "timezone";
        DAY_START_HOUR = 2, "day_start_hour";
        LEARN_AHEAD_MINS = 3, "learn_ahead_mins";
        NEW_PER_DAY = 4, "new_per_day";
        REVIEWS_PER_DAY = 5, "reviews_per_day";
        NEW_IGNORE_REVIEW_LIMIT = 6, "new_cards_ignore_review_limit";
        LOAD_BALANCING = 7, "load_balancing";
        TYPED_ANSWERS = 8, "typed_answers";
    }
}

/// Note type fields.
pub mod note_type {
    use super::FieldId;
    fields! {
        NAME = 1, "name";
        FIELD_NAMES = 2, "field_names";
    }
}

/// The name of a field with a fixed ID (mask fields have none).
pub fn field_name(rtype: RecordType, f: FieldId) -> Option<&'static str> {
    let names = match rtype {
        DECK => deck::NAMES,
        NOTE => note::NAMES,
        CARD => card::NAMES,
        PRESET => preset::NAMES,
        USER => user::NAMES,
        NOTE_TYPE => note_type::NAMES,
        _ => return None,
    };
    names.iter().find(|(x, _)| *x == f).map(|(_, n)| *n)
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
    note::NAMES
        .iter()
        .find(|(f, n)| *n == name && note::MERGED.contains(f))
        .map(|(f, _)| *f)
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
