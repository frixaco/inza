//! Domain views of records and their field encoding.

use std::collections::{BTreeMap, BTreeSet};

use ciborium::value::Value;
use inza_deck as deck;
use inza_sched::{
    CardFlags, DeckPreset, LeechAction, NewGatherOrder, QueueOrder, ReviewMix, ReviewOrder,
    UserSettings,
};
use inza_sync::record::Record;
use inza_sync::types::{FieldId, RecordId, Status};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::codec::{NULL, dec, dec_opt, enc, enc_opt, hex, is_null};
use crate::error::{Error, Result};
use crate::schema::{self, card as cf, deck as df, note as nf, preset as pf, user as uf};

/// Record status, for views.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordStatus {
    Live,
    Archived,
    Deleted,
}

impl From<Status> for RecordStatus {
    fn from(s: Status) -> Self {
        match s {
            Status::Live => RecordStatus::Live,
            Status::Archived => RecordStatus::Archived,
            Status::Deleted => RecordStatus::Deleted,
        }
    }
}

/// A blob that an asset path of a note names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRef {
    /// SHA-256 of the file, lowercase hex: the media blob ID (§10).
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

pub type Assets = BTreeMap<String, AssetRef>;

pub fn encode_assets(a: &Assets) -> Vec<u8> {
    let m = a
        .iter()
        .map(|(p, r)| {
            let sha = crate::codec::unhex(&r.sha256)
                .map(|h| h.to_vec())
                .unwrap_or_default();
            let n = |x: Option<u32>| x.map_or(Value::Null, |v| Value::Integer(v.into()));
            (
                Value::Text(p.clone()),
                Value::Array(vec![Value::Bytes(sha), n(r.width), n(r.height)]),
            )
        })
        .collect();
    enc(&Value::Map(m))
}

/// The asset map of an `assets` field value: missing or malformed is empty.
pub fn decode_assets(b: Option<&[u8]>) -> Assets {
    b.and_then(parse_assets).unwrap_or_default()
}

/// The asset map of an `assets` field value, or `None` if it is not a map
/// of path → `[32-byte SHA-256, width or null, height or null]`.
pub(crate) fn parse_assets(b: &[u8]) -> Option<Assets> {
    let Value::Map(m) = dec::<Value>(b).ok()? else {
        return None;
    };
    let size = |v: &Value| match v {
        Value::Null => Some(None),
        Value::Integer(x) => u32::try_from(*x).ok().map(Some),
        _ => None,
    };
    let mut out = Assets::new();
    for (k, v) in m {
        let (Value::Text(path), Value::Array(a)) = (k, v) else {
            return None;
        };
        let [Value::Bytes(sha), w, h] = a.as_slice() else {
            return None;
        };
        if sha.len() != 32 {
            return None;
        }
        out.insert(
            path,
            AssetRef {
                sha256: hex(sha),
                width: size(w)?,
                height: size(h)?,
            },
        );
    }
    Some(out)
}

/// The blob IDs of an `assets` field value.
pub fn asset_hashes(b: &[u8]) -> Vec<[u8; 32]> {
    decode_assets(Some(b))
        .values()
        .filter_map(|r| crate::codec::unhex(&r.sha256))
        .collect()
}

/// Reads typed fields of a record. A missing or `null` field is `None`.
/// A value of the wrong type is `None` too, so a value that a newer
/// version wrote never stops this version from reading the record, but
/// [`Reader::check`] reports it: validation is strict (§9.5).
pub(crate) struct Reader<'a> {
    src: &'a dyn FieldSource,
    bad: std::cell::Cell<Option<FieldId>>,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(src: &'a dyn FieldSource) -> Self {
        Reader {
            src,
            bad: std::cell::Cell::new(None),
        }
    }

    pub(crate) fn get<T: DeserializeOwned>(&self, f: FieldId) -> Option<T> {
        dec_opt(self.src.get(f)).unwrap_or_else(|_| {
            self.bad.set(Some(f));
            None
        })
    }

    pub(crate) fn or<T: DeserializeOwned>(&self, f: FieldId, default: T) -> T {
        self.get(f).unwrap_or(default)
    }

    /// Text that is not empty or whitespace.
    pub(crate) fn text(&self, f: FieldId) -> Option<String> {
        let t: String = self.get(f)?;
        if t.trim().is_empty() {
            self.bad.set(Some(f));
            return None;
        }
        Some(t)
    }

    /// The first field that had a value of the wrong type.
    pub(crate) fn check(&self) -> std::result::Result<(), FieldId> {
        self.bad.get().map_or(Ok(()), Err)
    }
}

/// A deck.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeckView {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// The package deck ID this deck imports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_id: Option<String>,
    pub preset: String,
    pub status: RecordStatus,
}

impl DeckView {
    pub fn from_record(id: &RecordId, rec: &Record) -> DeckView {
        DeckView::read(id, &Reader::new(rec), rec.status)
    }

    pub(crate) fn read(id: &RecordId, r: &Reader<'_>, status: Status) -> DeckView {
        DeckView {
            id: schema::id_str(id),
            title: r.text(df::TITLE).unwrap_or_default(),
            description: r.text(df::DESCRIPTION),
            language: r.text(df::LANGUAGE),
            license: r.text(df::LICENSE),
            package_id: r.text(df::PACKAGE_ID),
            preset: r
                .text(df::PRESET)
                .unwrap_or_else(|| schema::DEFAULT_PRESET.to_string()),
            status: status.into(),
        }
    }
}

/// Manifest fields of a deck record.
pub fn deck_fields(
    m: &deck::Manifest,
    package_id: Option<&str>,
    preset: &str,
) -> Vec<(FieldId, Vec<u8>)> {
    let mut f = vec![
        (df::TITLE, enc(&m.title)),
        (df::DESCRIPTION, enc_opt(m.description.as_ref())),
        (df::LANGUAGE, enc_opt(m.language.as_ref())),
        (df::LICENSE, enc_opt(m.license.as_ref())),
        (df::PRESET, enc(preset)),
    ];
    if let Some(p) = package_id {
        f.push((df::PACKAGE_ID, enc(p)));
    }
    f
}

/// The `base_manifest` field of a deck: title, description, language, and
/// license of the last import.
pub(crate) type BaseManifest = (String, Option<String>, Option<String>, Option<String>);

/// The manifest of a stored deck (for export and for the deck metadata
/// merge).
pub fn deck_manifest(d: &DeckView) -> deck::Manifest {
    deck::Manifest {
        format_version: deck::FORMAT_VERSION,
        id: d.package_id.clone().unwrap_or_else(|| d.id.clone()),
        title: d.title.clone(),
        description: d.description.clone(),
        language: d.language.clone(),
        license: d.license.clone(),
    }
}

/// A card record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CardRecordView {
    pub id: String,
    pub deck_id: String,
    pub note_id: String,
    pub variant: String,
    pub suspended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buried_until_day: Option<i32>,
    pub position: u32,
    pub status: RecordStatus,
}

impl CardRecordView {
    pub fn from_record(id: &RecordId, rec: &Record) -> CardRecordView {
        CardRecordView::read(id, &Reader::new(rec), rec.status)
    }

    pub(crate) fn read(id: &RecordId, r: &Reader<'_>, status: Status) -> CardRecordView {
        let sid = schema::id_str(id);
        let (d, n, v) = schema::parse_card_id(&sid).unwrap_or_default();
        CardRecordView {
            deck_id: r.get(cf::DECK).unwrap_or(d),
            note_id: r.get(cf::NOTE).unwrap_or(n),
            variant: r.get(cf::VARIANT).unwrap_or(v),
            suspended: r.or(cf::SUSPENDED, false),
            buried_until_day: r.get(cf::BURIED_UNTIL),
            position: r.or(cf::POSITION, 0),
            status: status.into(),
            id: sid,
        }
    }

    pub fn flags(&self) -> CardFlags {
        CardFlags {
            suspended: self.suspended,
            buried_until_day: self.buried_until_day,
        }
    }
}

pub fn card_fields(
    deck: &str,
    note: &str,
    variant: &str,
    position: u32,
) -> Vec<(FieldId, Vec<u8>)> {
    vec![
        (cf::DECK, enc(deck)),
        (cf::NOTE, enc(note)),
        (cf::VARIANT, enc(variant)),
        (cf::SUSPENDED, enc(&false)),
        (cf::BURIED_UNTIL, NULL.to_vec()),
        (cf::POSITION, enc(&position)),
    ]
}

/// The content fields of a note (everything except ID, tags, and the import
/// bookkeeping fields), with `null` for absent optional fields of its type.
pub fn note_content_fields(n: &deck::Note) -> BTreeMap<FieldId, Vec<u8>> {
    let mut f = BTreeMap::new();
    f.insert(nf::TYPE, enc(n.note_type().as_str()));
    f.insert(nf::LANGUAGE, enc_opt(n.language.as_ref()));
    f.insert(
        nf::MEDIA,
        if n.media.is_empty() {
            NULL.to_vec()
        } else {
            enc(&n.media)
        },
    );
    f.insert(nf::PERSONAL, enc_opt(n.personal.as_ref()));
    match &n.body {
        deck::NoteBody::PromptResponse(p) => {
            f.insert(nf::PROMPT, enc(&p.prompt));
            f.insert(nf::ANSWER, enc(&p.answer));
            f.insert(nf::HINT, enc_opt(p.hint.as_ref()));
            f.insert(nf::TYPED, enc_opt(p.typed.as_ref()));
            f.insert(nf::REVERSE, enc_opt(p.reverse.as_ref()));
        }
        deck::NoteBody::Cloze(c) => {
            f.insert(nf::TEXT, enc(&c.text));
            f.insert(nf::EXTRA, enc_opt(c.extra.as_ref()));
            f.insert(nf::TYPED, if c.typed { enc(&true) } else { NULL.to_vec() });
        }
        deck::NoteBody::Occlusion(o) => {
            f.insert(nf::PROMPT, enc_opt(o.prompt.as_ref()));
            f.insert(nf::IMAGE, enc(&o.image));
            f.insert(nf::HIDE, enc(o.hide.as_str()));
            f.insert(nf::EXTRA, enc_opt(o.extra.as_ref()));
            let order: Vec<&str> = o.masks.iter().map(|m| m.id.as_str()).collect();
            f.insert(nf::MASK_ORDER, enc(&order));
            for m in &o.masks {
                f.insert(schema::mask_field(&m.id), enc(&(m.id.as_str(), m)));
            }
        }
    }
    f
}

/// True for the fields that [`note_content_fields`] writes.
pub fn is_content_field(f: FieldId) -> bool {
    f == nf::TYPE
        || f == nf::PERSONAL
        || f == nf::MASK_ORDER
        || f >= nf::MASK_START
        || nf::MERGED.contains(&f)
}

/// The value that clears field `f` of `rec` (a mask keeps its ID).
pub fn cleared(rec_value: &[u8], f: FieldId) -> Vec<u8> {
    if f >= nf::MASK_START
        && let Ok(Value::Array(a)) = dec::<Value>(rec_value)
        && let Some(Value::Text(id)) = a.into_iter().next()
    {
        return enc(&(id, Value::Null));
    }
    NULL.to_vec()
}

/// The `record_edit` changes that turn the stored content of `rec` into
/// `new` (content fields only). Missing fields count as `null`.
pub fn content_changes(rec: &Record, new: &BTreeMap<FieldId, Vec<u8>>) -> Vec<(FieldId, Vec<u8>)> {
    let mut out = Vec::new();
    for (f, v) in new {
        let cur = rec.value(*f).unwrap_or(&NULL);
        if cur != v.as_slice() && !(is_null(cur) && is_null(v)) {
            out.push((*f, v.clone()));
        }
    }
    for (f, field) in &rec.fields {
        if is_content_field(*f) && !new.contains_key(f) && !is_cleared(&field.value, *f) {
            out.push((*f, cleared(&field.value, *f)));
        }
    }
    out
}

fn is_cleared(v: &[u8], f: FieldId) -> bool {
    if is_null(v) {
        return true;
    }
    if f >= nf::MASK_START
        && let Ok(Value::Array(a)) = dec::<Value>(v)
    {
        return matches!(a.get(1), Some(Value::Null));
    }
    false
}

/// A field getter for note reconstruction.
pub trait FieldSource {
    fn get(&self, f: FieldId) -> Option<&[u8]>;
    fn mask_values(&self) -> Vec<&[u8]>;
}

impl FieldSource for Record {
    fn get(&self, f: FieldId) -> Option<&[u8]> {
        self.value(f)
    }
    fn mask_values(&self) -> Vec<&[u8]> {
        self.fields
            .range(nf::MASK_START..)
            .map(|(_, x)| x.value.as_slice())
            .collect()
    }
}

/// A record that may not exist: every field is missing.
impl FieldSource for Option<&Record> {
    fn get(&self, f: FieldId) -> Option<&[u8]> {
        self.and_then(|r| r.value(f))
    }
    fn mask_values(&self) -> Vec<&[u8]> {
        self.map(FieldSource::mask_values).unwrap_or_default()
    }
}

impl FieldSource for BTreeMap<FieldId, Vec<u8>> {
    fn get(&self, f: FieldId) -> Option<&[u8]> {
        BTreeMap::get(self, &f).map(|v| v.as_slice())
    }
    fn mask_values(&self) -> Vec<&[u8]> {
        self.range(nf::MASK_START..)
            .map(|(_, v)| v.as_slice())
            .collect()
    }
}

/// A source with overrides on top (the state of a record after an edit).
pub struct Overlay<'a> {
    pub base: Option<&'a Record>,
    pub changes: BTreeMap<FieldId, &'a [u8]>,
}

impl FieldSource for Overlay<'_> {
    fn get(&self, f: FieldId) -> Option<&[u8]> {
        self.changes
            .get(&f)
            .copied()
            .or_else(|| self.base.and_then(|b| b.value(f)))
    }
    fn mask_values(&self) -> Vec<&[u8]> {
        let mut m: BTreeMap<FieldId, &[u8]> = BTreeMap::new();
        if let Some(b) = self.base {
            for (f, x) in b.fields.range(nf::MASK_START..) {
                m.insert(*f, x.value.as_slice());
            }
        }
        for (f, v) in self.changes.range(nf::MASK_START..) {
            m.insert(*f, v);
        }
        m.into_values().collect()
    }
}

fn req<T: serde::de::DeserializeOwned>(src: &dyn FieldSource, f: FieldId, name: &str) -> Result<T> {
    dec_opt::<T>(src.get(f))?
        .ok_or_else(|| Error::Decode(format!("note field `{name}` is missing")))
}

/// Rebuilds a deck-format note from its fields and tags.
pub fn note_from_fields(
    id: &str,
    src: &dyn FieldSource,
    tags: &BTreeSet<String>,
) -> Result<deck::Note> {
    let ty: String = req(src, nf::TYPE, "type")?;
    let ty = deck::NoteType::parse(&ty)
        .ok_or_else(|| Error::Decode(format!("unknown note type `{ty}`")))?;
    let opt = |f| dec_opt::<deck::Content>(src.get(f));
    let body = match ty {
        deck::NoteType::PromptResponse => deck::NoteBody::PromptResponse(deck::PromptResponse {
            prompt: req(src, nf::PROMPT, "prompt")?,
            answer: req(src, nf::ANSWER, "answer")?,
            hint: opt(nf::HINT)?,
            typed: dec_opt::<String>(src.get(nf::TYPED))?,
            reverse: opt(nf::REVERSE)?,
        }),
        deck::NoteType::Cloze => deck::NoteBody::Cloze(deck::Cloze {
            text: req(src, nf::TEXT, "text")?,
            extra: opt(nf::EXTRA)?,
            typed: dec_opt::<bool>(src.get(nf::TYPED))?.unwrap_or(false),
        }),
        deck::NoteType::Occlusion => {
            let mut masks: BTreeMap<String, deck::Mask> = BTreeMap::new();
            for v in src.mask_values() {
                let (mid, m): (String, Option<deck::Mask>) = dec(v)?;
                if let Some(m) = m {
                    masks.insert(mid, m);
                }
            }
            let order: Vec<String> = dec_opt(src.get(nf::MASK_ORDER))?.unwrap_or_default();
            let mut list = Vec::new();
            for mid in &order {
                if let Some(m) = masks.remove(mid) {
                    list.push(m);
                }
            }
            list.extend(masks.into_values());
            let hide: String = dec_opt(src.get(nf::HIDE))?.unwrap_or_else(|| "all".into());
            deck::NoteBody::Occlusion(deck::Occlusion {
                prompt: opt(nf::PROMPT)?,
                image: req(src, nf::IMAGE, "image")?,
                masks: list,
                hide: if hide == "one" {
                    deck::Hide::One
                } else {
                    deck::Hide::All
                },
                extra: opt(nf::EXTRA)?,
            })
        }
    };
    Ok(deck::Note {
        id: id.to_string(),
        tags: tags.iter().cloned().collect(),
        language: dec_opt(src.get(nf::LANGUAGE))?,
        media: dec_opt(src.get(nf::MEDIA))?.unwrap_or_default(),
        personal: opt(nf::PERSONAL)?,
        body,
    })
}

/// A note with its bookkeeping.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteView {
    /// `<deck id>:<note id>`.
    pub key: String,
    pub deck_id: String,
    pub note_id: String,
    /// The note in the deck format, with its tags.
    pub note: deck::Note,
    pub status: RecordStatus,
    /// The note came from an import (it has a package base).
    pub imported: bool,
    /// The learner chose Keep when an import no longer contained it.
    pub keep: bool,
    /// Asset path → blob, for the note's media.
    pub assets: Assets,
}

impl NoteView {
    pub fn from_record(id: &RecordId, rec: &Record) -> Result<NoteView> {
        let (deck_id, note_id) =
            schema::parse_note_id(id).ok_or_else(|| Error::Decode(format!("note ID {id:?}")))?;
        Ok(NoteView {
            key: schema::id_str(id),
            note: note_from_fields(&note_id, rec, &rec.tags)?,
            deck_id,
            note_id,
            status: rec.status.into(),
            imported: rec.value(nf::BASE).is_some_and(|v| !is_null(v)),
            keep: dec_opt::<bool>(rec.value(nf::KEEP))
                .ok()
                .flatten()
                .unwrap_or(false),
            assets: decode_assets(rec.value(nf::ASSETS)),
        })
    }
}

// ---- presets and user settings ----

/// A deck preset with its name and the autoplay setting.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresetView {
    pub id: String,
    pub name: String,
    pub preset: DeckPreset,
    /// Autoplay audio and video (on by default, as in Anki).
    pub autoplay: bool,
}

impl PresetView {
    pub(crate) fn read(id: &str, r: &Reader<'_>, fsrs_parameters: Vec<f32>) -> PresetView {
        let d = DeckPreset::default();
        let o = QueueOrder::default();
        PresetView {
            id: id.to_string(),
            name: r.text(pf::NAME).unwrap_or_else(|| id.to_string()),
            autoplay: r.or(pf::AUTOPLAY, true),
            preset: DeckPreset {
                new_per_day: r.or(pf::NEW_PER_DAY, d.new_per_day),
                reviews_per_day: r.or(pf::REVIEWS_PER_DAY, d.reviews_per_day),
                learning_steps_mins: r.or(pf::LEARNING_STEPS, d.learning_steps_mins),
                relearning_steps_mins: r.or(pf::RELEARNING_STEPS, d.relearning_steps_mins),
                maximum_interval_days: r.or(pf::MAXIMUM_INTERVAL, d.maximum_interval_days),
                desired_retention: r.or(pf::DESIRED_RETENTION, d.desired_retention),
                fsrs_parameters,
                leech_threshold: r.or(pf::LEECH_THRESHOLD, d.leech_threshold),
                leech_action: r.or::<LeechAction>(pf::LEECH_ACTION, d.leech_action),
                bury_new: r.or(pf::BURY_NEW, d.bury_new),
                bury_reviews: r.or(pf::BURY_REVIEWS, d.bury_reviews),
                bury_interday_learning: r.or(pf::BURY_INTERDAY, d.bury_interday_learning),
                order: QueueOrder {
                    new_gather: r.or::<NewGatherOrder>(pf::NEW_GATHER, o.new_gather),
                    review_order: r.or::<ReviewOrder>(pf::REVIEW_ORDER, o.review_order),
                    new_review_mix: r.or::<ReviewMix>(pf::NEW_REVIEW_MIX, o.new_review_mix),
                    interday_learning_mix: r
                        .or::<ReviewMix>(pf::INTERDAY_MIX, o.interday_learning_mix),
                },
            },
        }
    }
}

/// The fields of a preset (FSRS parameters excluded: they sync through
/// `fsrs_params_set`).
pub fn preset_fields(p: &PresetView) -> Vec<(FieldId, Vec<u8>)> {
    let s = &p.preset;
    vec![
        (pf::NAME, enc(&p.name)),
        (pf::NEW_PER_DAY, enc(&s.new_per_day)),
        (pf::REVIEWS_PER_DAY, enc(&s.reviews_per_day)),
        (pf::LEARNING_STEPS, enc(&s.learning_steps_mins)),
        (pf::RELEARNING_STEPS, enc(&s.relearning_steps_mins)),
        (pf::MAXIMUM_INTERVAL, enc(&s.maximum_interval_days)),
        (pf::DESIRED_RETENTION, enc(&s.desired_retention)),
        (pf::LEECH_THRESHOLD, enc(&s.leech_threshold)),
        (pf::LEECH_ACTION, enc(&s.leech_action)),
        (pf::BURY_NEW, enc(&s.bury_new)),
        (pf::BURY_REVIEWS, enc(&s.bury_reviews)),
        (pf::BURY_INTERDAY, enc(&s.bury_interday_learning)),
        (pf::NEW_GATHER, enc(&s.order.new_gather)),
        (pf::REVIEW_ORDER, enc(&s.order.review_order)),
        (pf::NEW_REVIEW_MIX, enc(&s.order.new_review_mix)),
        (pf::INTERDAY_MIX, enc(&s.order.interday_learning_mix)),
        (pf::AUTOPLAY, enc(&p.autoplay)),
    ]
}

/// The per-user settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserSettingsView {
    pub settings: UserSettings,
    /// Learner setting: typed answers on (DECK §8 Typed answers).
    pub typed_answers: bool,
}

impl UserSettingsView {
    pub(crate) fn read(r: &Reader<'_>) -> UserSettingsView {
        let d = UserSettings::default();
        UserSettingsView {
            typed_answers: r.or(uf::TYPED_ANSWERS, true),
            settings: UserSettings {
                timezone: r.or(uf::TIMEZONE, d.timezone),
                day_start_hour: r.or(uf::DAY_START_HOUR, d.day_start_hour),
                learn_ahead_mins: r.or(uf::LEARN_AHEAD_MINS, d.learn_ahead_mins),
                new_per_day: r.get(uf::NEW_PER_DAY),
                reviews_per_day: r.get(uf::REVIEWS_PER_DAY),
                new_cards_ignore_review_limit: r
                    .or(uf::NEW_IGNORE_REVIEW_LIMIT, d.new_cards_ignore_review_limit),
                load_balancing: r.or(uf::LOAD_BALANCING, d.load_balancing),
            },
        }
    }
}

pub fn user_fields(u: &UserSettingsView) -> Vec<(FieldId, Vec<u8>)> {
    let s = &u.settings;
    vec![
        (uf::TIMEZONE, enc(&s.timezone)),
        (uf::DAY_START_HOUR, enc(&s.day_start_hour)),
        (uf::LEARN_AHEAD_MINS, enc(&s.learn_ahead_mins)),
        (uf::NEW_PER_DAY, enc_opt(s.new_per_day.as_ref())),
        (uf::REVIEWS_PER_DAY, enc_opt(s.reviews_per_day.as_ref())),
        (
            uf::NEW_IGNORE_REVIEW_LIMIT,
            enc(&s.new_cards_ignore_review_limit),
        ),
        (uf::LOAD_BALANCING, enc(&s.load_balancing)),
        (uf::TYPED_ANSWERS, enc(&u.typed_answers)),
    ]
}

/// The name of a field, for conflicts, previews, and errors: a mask field
/// is `masks/<id>` (its value names the mask).
pub fn field_name(rtype: u16, f: FieldId, value: Option<&[u8]>) -> String {
    if rtype == schema::NOTE
        && f >= nf::MASK_START
        && let Some(v) = value
        && let Ok(Value::Array(a)) = dec::<Value>(v)
        && let Some(Value::Text(id)) = a.first()
    {
        return format!("masks/{id}");
    }
    schema::field_name(rtype, f).map_or_else(|| format!("field {f}"), str::to_string)
}

/// A field value as JSON, for conflict views and previews.
pub fn value_json(b: &[u8]) -> serde_json::Value {
    match dec::<Value>(b) {
        Ok(v) => cbor_to_json(v),
        Err(_) => serde_json::Value::Null,
    }
}

fn cbor_to_json(v: Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => J::Bool(b),
        Value::Integer(i) => i64::try_from(i).map(J::from).unwrap_or(J::Null),
        Value::Float(f) => serde_json::Number::from_f64(f).map_or(J::Null, J::Number),
        Value::Text(s) => J::String(s),
        Value::Bytes(b) => J::String(hex(&b)),
        Value::Array(a) => J::Array(a.into_iter().map(cbor_to_json).collect()),
        Value::Map(m) => J::Object(
            m.into_iter()
                .map(|(k, v)| {
                    let k = match k {
                        Value::Text(s) => s,
                        other => cbor_to_json(other).to_string(),
                    };
                    (k, cbor_to_json(v))
                })
                .collect(),
        ),
        Value::Tag(_, b) => cbor_to_json(*b),
        _ => J::Null,
    }
}

/// A JSON value as field bytes (for a learner's own value in a conflict
/// resolution).
pub fn json_value(j: &serde_json::Value) -> Vec<u8> {
    enc(j)
}
