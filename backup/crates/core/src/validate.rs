//! Validation of record events (SYNC §9.5).
//!
//! The server stores an event that this validator refuses with outcome
//! `rejected`, so no replica ever holds a value that breaks reading,
//! rendering, or scheduling. Each check looks at the whole record as it
//! would be after the event: notes follow the deck format rules
//! (`inza_deck::validate_note`), study options and user settings the
//! scheduler's ranges, and every field must have the type of its field ID
//! ([`crate::schema`]). Field IDs that this version does not know are
//! accepted, so a newer client can add fields.

use std::collections::{BTreeMap, BTreeSet};

use inza_deck as deck;
use inza_sync::event::{Body, Event, FieldChange};
use inza_sync::hooks::Validator;
use inza_sync::record::Record;
use inza_sync::state::StateRead;
use inza_sync::types::{CONFLICT_TYPE, FieldId, RecordKey, Status};

use crate::codec;
use crate::model::{
    self, BaseManifest, CardRecordView, DeckView, FieldSource, Overlay, PresetView, Reader,
    UserSettingsView,
};
use crate::schema::{self, card as cf, deck as df, note as nf, note_type as tf};

/// The validator of every replica.
#[derive(Clone, Copy, Debug, Default)]
pub struct CoreValidator;

impl Validator for CoreValidator {
    fn validate(&self, event: &Event, state: &mut dyn StateRead) -> Result<(), String> {
        match &event.body {
            Body::RecordCreate { key, fields, tags } => {
                tags.iter().try_for_each(|t| check_tag(t))?;
                let changes = fields.iter().map(|(f, v)| (*f, v.as_slice())).collect();
                check_record(key, None, changes, &tags.iter().cloned().collect())
            }
            Body::RecordEdit { key, fields, .. } => {
                let before = read(state, key)?;
                check_edit(key, before.as_ref(), fields)
            }
            Body::ConflictResolve {
                conflict, fields, ..
            } => {
                let ckey = RecordKey {
                    rtype: CONFLICT_TYPE,
                    id: conflict.clone(),
                };
                // The sync crate refuses a resolve of an unknown conflict.
                let Some(c) = read(state, &ckey)? else {
                    return Ok(());
                };
                let target = inza_sync::outcome::parse_conflict(conflict, &c)
                    .map_err(|e| e.to_string())?
                    .target;
                let before = read(state, &target)?;
                check_edit(&target, before.as_ref(), fields)
            }
            Body::TagsChange { add, .. } => add.iter().try_for_each(|t| check_tag(t)),
            // The card that receives the history must be a well-formed card
            // ID other than the old one (a remap is not a review, so it can
            // be rejected, §9.5).
            Body::CardRemap { old, new } => {
                if old == new {
                    return Err("a card cannot be remapped to itself".into());
                }
                check_card_id(&schema::id_str(new)).map(|_| ())
            }
            // A schedule change must hold a valid schedule (a review is
            // never rejected, §7; the queue reads an invalid one anyway).
            Body::ScheduleSet { state, .. } => codec::decode_schedule(state)
                .map_err(|e| e.to_string())?
                .validate()
                .map_err(|e| e.to_string()),
            Body::FsrsParamsSet { params, .. } => {
                let p: Vec<f32> = codec::dec(params).map_err(|e| e.to_string())?;
                inza_sched::check_parameters(&p).map_err(|e| e.to_string())
            }
            _ => Ok(()),
        }
    }
}

fn read(state: &mut dyn StateRead, key: &RecordKey) -> Result<Option<Record>, String> {
    state.record(key).map_err(|e| e.to_string())
}

fn check_tag(t: &str) -> Result<(), String> {
    deck::check_tag(t).map_err(|e| format!("tag `{t}`: {e}"))
}

/// `(deck, note, variant)` of a card ID whose parts are IDs (DECK §5; the
/// forward card's variant is empty).
fn check_card_id(id: &str) -> Result<(String, String, String), String> {
    let (d, n, v) = schema::parse_card_id(id)
        .ok_or("a card ID is `<deck>:<note>:<variant>` with no other `:`")?;
    deck::check_id(&d)?;
    deck::check_id(&n)?;
    if !v.is_empty() {
        deck::check_id(&v)?;
    }
    Ok((d, n, v))
}

fn check_edit(
    key: &RecordKey,
    before: Option<&Record>,
    fields: &[FieldChange],
) -> Result<(), String> {
    let changes = fields
        .iter()
        .map(|c| (c.field, c.value.as_slice()))
        .collect();
    let tags = before.map(|r| r.tags.clone()).unwrap_or_default();
    check_record(key, before, changes, &tags)
}

/// Checks the record `key` as it is after `changes` on top of `before`.
fn check_record(
    key: &RecordKey,
    before: Option<&Record>,
    changes: BTreeMap<FieldId, &[u8]>,
    tags: &BTreeSet<String>,
) -> Result<(), String> {
    let created = before.is_none();
    let touches_content = changes.keys().any(|f| model::is_content_field(*f));
    let src = Overlay {
        base: before,
        changes,
    };
    let r = Reader::new(&src);
    let id = schema::id_str(&key.id);
    match key.rtype {
        schema::DECK => {
            deck::check_id(&id)?;
            let d = DeckView::read(&key.id, &r, Status::Live);
            if d.title.is_empty() {
                return Err("a deck needs a title".into());
            }
            if let Some(l) = &d.language {
                deck::check_language(l)?;
            }
            if let Some(p) = &d.package_id {
                deck::check_id(p)?;
            }
            deck::check_id(&d.preset)?;
            r.get::<BaseManifest>(df::BASE_MANIFEST);
        }
        schema::NOTE => {
            let (deck_id, note_id) = schema::parse_note_id(&key.id)
                .ok_or("a note ID is `<deck>:<note>` with no other `:`")?;
            deck::check_id(&deck_id)?;
            deck::check_id(&note_id)?;
            if created || touches_content {
                let note =
                    model::note_from_fields(&note_id, &src, tags).map_err(|e| e.to_string())?;
                if let Some(p) = deck::validate_note(&note, None).first() {
                    return Err(p.to_string());
                }
            }
            r.get::<BTreeMap<String, String>>(nf::BASE);
            r.get::<Vec<String>>(nf::BASE_TAGS);
            r.get::<BTreeMap<String, ciborium::Value>>(nf::BASE_CONTENT);
            if let Some(t) = r.get::<String>(nf::BASE_TYPE) {
                deck::NoteType::parse(&t).ok_or(format!("unknown note type `{t}`"))?;
            }
            r.get::<bool>(nf::KEEP);
            r.get::<bool>(nf::DELETED_WITH_DECK);
            if let Some(v) = src.get(nf::ASSETS).filter(|v| !codec::is_null(v)) {
                let assets = model::parse_assets(v)
                    .ok_or("`assets` is a map of path → [SHA-256, width, height]")?;
                // An export writes these paths into a folder.
                if let Some(p) = assets.keys().find(|p| !deck::is_asset_path(p)) {
                    return Err(format!(
                        "`assets` has the path `{p}`, which is not under `assets/`"
                    ));
                }
            }
        }
        schema::CARD => {
            let (d, n, v) = check_card_id(&id)?;
            let c = CardRecordView::read(&key.id, &r, Status::Live);
            if (c.deck_id, c.note_id, c.variant) != (d, n, v) {
                return Err("a card's deck, note, and variant are the parts of its ID".into());
            }
        }
        schema::PRESET => {
            deck::check_id(&id)?;
            PresetView::read(&id, &r, Vec::new())
                .preset
                .validate()
                .map_err(|e| e.to_string())?;
        }
        schema::USER => {
            if id != schema::USER_ID {
                return Err(format!("the user settings record is `{}`", schema::USER_ID));
            }
            UserSettingsView::read(&r)
                .settings
                .validate()
                .map_err(|e| e.to_string())?;
        }
        schema::NOTE_TYPE => {
            deck::NoteType::parse(&id).ok_or(format!("unknown note type `{id}`"))?;
            r.text(tf::NAME);
            r.get::<BTreeMap<String, String>>(tf::FIELD_NAMES);
        }
        t => return Err(format!("unknown record type {t}")),
    }
    r.check().map_err(|f| {
        let name = model::field_name(key.rtype, f, src.get(f));
        format!("field `{name}` has a value of the wrong type")
    })?;
    // A card field never changes after create.
    if key.rtype == schema::CARD && !created {
        for f in [cf::DECK, cf::NOTE, cf::VARIANT] {
            if src
                .changes
                .get(&f)
                .is_some_and(|v| Some(*v) != before.and_then(|b| b.value(f)))
            {
                return Err("a card's identity cannot change".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{NULL, enc};
    use crate::schema::{preset as pf, user as uf};

    fn create(rtype: u16, id: &str, fields: Vec<(FieldId, Vec<u8>)>) -> Result<(), String> {
        let changes = fields.iter().map(|(f, v)| (*f, v.as_slice())).collect();
        check_record(&RecordKey::new(rtype, id), None, changes, &BTreeSet::new())
    }

    #[test]
    fn user_settings_need_a_known_time_zone() {
        let ok = vec![(uf::TIMEZONE, enc("Asia/Tashkent"))];
        assert_eq!(create(schema::USER, "user", ok.clone()), Ok(()));
        let bad = create(schema::USER, "user", vec![(uf::TIMEZONE, enc("Mars/Base"))]);
        assert!(bad.is_err());
        let hour = create(schema::USER, "user", vec![(uf::DAY_START_HOUR, enc(&24))]);
        assert!(hour.is_err());
        assert!(create(schema::USER, "other", ok).is_err());
    }

    #[test]
    fn presets_follow_the_scheduler_ranges() {
        assert_eq!(create(schema::PRESET, "default", Vec::new()), Ok(()));
        let r = create(
            schema::PRESET,
            "p",
            vec![(pf::DESIRED_RETENTION, enc(&1.5f32))],
        );
        assert!(r.is_err());
        let r = create(
            schema::PRESET,
            "p",
            vec![(pf::LEARNING_STEPS, enc(&[1.0f32, -5.0]))],
        );
        assert!(r.is_err());
        // A value of the wrong type is named.
        let r = create(schema::PRESET, "p", vec![(pf::BURY_NEW, enc("yes"))]);
        assert!(r.unwrap_err().contains("bury_new"), "names the field");
    }

    #[test]
    fn card_identity_is_its_id() {
        let fields = |deck: &str| model::card_fields(deck, "n1", "", 3);
        assert_eq!(create(schema::CARD, "me/d:n1:", fields("me/d")), Ok(()));
        assert!(create(schema::CARD, "me/d:n1:", fields("me/other")).is_err());
        let mut before = Record::new();
        for (f, v) in fields("me/d") {
            before.fields.insert(
                f,
                inza_sync::record::Field {
                    value: v,
                    version: inza_sync::types::Version::ZERO,
                    last_event: None,
                },
            );
        }
        let key = RecordKey::new(schema::CARD, "me/d:n1:");
        let edit = |f: FieldId, v: Vec<u8>| {
            check_record(
                &key,
                Some(&before),
                BTreeMap::from([(f, v.as_slice())]),
                &BTreeSet::new(),
            )
        };
        assert_eq!(edit(cf::SUSPENDED, enc(&true)), Ok(()));
        assert!(edit(cf::POSITION, enc(&-1)).is_err());
        assert!(edit(cf::VARIANT, enc("reverse")).is_err());
        assert_eq!(edit(cf::BURIED_UNTIL, NULL.to_vec()), Ok(()));
    }

    #[test]
    fn decks_need_a_title_and_a_language_tag() {
        let title = (df::TITLE, enc("Kana"));
        assert_eq!(create(schema::DECK, "me/kana", vec![title.clone()]), Ok(()));
        assert!(create(schema::DECK, "me/kana", Vec::new()).is_err());
        assert!(create(schema::DECK, "me kana", vec![title.clone()]).is_err());
        let lang = (df::LANGUAGE, enc("english"));
        assert!(create(schema::DECK, "me/kana", vec![title, lang]).is_err());
    }
}
