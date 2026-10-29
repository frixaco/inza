//! The `inza-sync` hooks of the Inza domain: validation with the deck
//! format rules, FSRS memory replay, media references, and the schema.

use std::collections::{BTreeMap, BTreeSet};

use inza_sched::{DayBoundary, Grade, ReplayReview as SchedReview, replay_memory};
use inza_sync::event::{Body, Event};
use inza_sync::hooks::{Hooks, MediaRefs, MemoryReplay, ReplayReview, Validator};
use inza_sync::state::StateRead;
use inza_sync::types::{FieldId, Hash, RecordId, RecordKey, RecordType};

use crate::codec::{self, dec_opt, is_null};
use crate::model::{self, Overlay};
use crate::schema::{self, card as cf, deck as df, note as nf};

/// The hooks every replica (devices and the server) uses.
pub fn core_hooks() -> Hooks {
    Hooks::new(schema::schema())
        .with_validator(CoreValidator)
        .with_replay(CoreReplay)
        .with_media(CoreMedia)
}

/// Validates record events with the deck format rules (§9.5). Notes are
/// rebuilt as they would be after the event and checked with
/// `inza_deck::validate_note` (safe HTML, clozes, media sides, IDs, ...).
#[derive(Clone, Copy, Debug, Default)]
pub struct CoreValidator;

fn text_ok(v: &[u8], what: &str) -> Result<(), String> {
    match dec_opt::<String>(Some(v)) {
        Ok(Some(s)) if !s.trim().is_empty() => Ok(()),
        _ => Err(format!("{what} must be non-empty text")),
    }
}

fn check_tags(tags: &[String]) -> Result<(), String> {
    for t in tags {
        if t.chars().any(char::is_whitespace) || t.split('/').any(str::is_empty) {
            return Err(format!("invalid tag `{t}`: no whitespace, no empty level"));
        }
    }
    Ok(())
}

fn check_note(
    key: &RecordKey,
    base: Option<&inza_sync::record::Record>,
    changes: BTreeMap<FieldId, &[u8]>,
) -> Result<(), String> {
    let (_, note_id) = schema::parse_note_id(&key.id).ok_or("a note ID is `<deck>:<note>`")?;
    let tags: BTreeSet<String> = base.map(|b| b.tags.clone()).unwrap_or_default();
    let src = Overlay { base, changes };
    let note = model::note_from_fields(&note_id, &src, &tags).map_err(|e| e.to_string())?;
    let problems = inza_deck::validate_note(&note, None);
    if let Some(p) = problems.first() {
        return Err(format!("{p}"));
    }
    Ok(())
}

impl Validator for CoreValidator {
    fn validate(&self, event: &Event, state: &mut dyn StateRead) -> Result<(), String> {
        match &event.body {
            Body::RecordCreate { key, fields, tags } => {
                check_tags(tags)?;
                let changes: BTreeMap<FieldId, &[u8]> =
                    fields.iter().map(|(f, v)| (*f, v.as_slice())).collect();
                match key.rtype {
                    schema::NOTE => {
                        let existing = state.record(key).map_err(|e| e.to_string())?;
                        check_note(key, existing.as_ref(), changes)
                    }
                    schema::DECK => {
                        let t = changes.get(&df::TITLE).ok_or("a deck needs a title")?;
                        text_ok(t, "deck title")
                    }
                    schema::CARD => {
                        let id = schema::id_str(&key.id);
                        schema::parse_card_id(&id)
                            .ok_or("a card ID is `<deck>:<note>:<variant>`")?;
                        for f in [cf::DECK, cf::NOTE] {
                            let v = changes.get(&f).ok_or("a card names its deck and note")?;
                            text_ok(v, "card identity")?;
                        }
                        Ok(())
                    }
                    t if t <= schema::NOTE_TYPE => Ok(()),
                    t => Err(format!("unknown record type {t}")),
                }
            }
            Body::RecordEdit { key, fields, .. } => {
                let changes: BTreeMap<FieldId, &[u8]> = fields
                    .iter()
                    .map(|c| (c.field, c.value.as_slice()))
                    .collect();
                match key.rtype {
                    schema::NOTE => {
                        if !changes.keys().any(|f| model::is_content_field(*f)) {
                            return Ok(());
                        }
                        let existing = state.record(key).map_err(|e| e.to_string())?;
                        check_note(key, existing.as_ref(), changes)
                    }
                    schema::DECK => match changes.get(&df::TITLE) {
                        Some(t) => text_ok(t, "deck title"),
                        None => Ok(()),
                    },
                    schema::CARD => {
                        if [cf::DECK, cf::NOTE, cf::VARIANT]
                            .iter()
                            .any(|f| changes.contains_key(f))
                        {
                            Err("a card's identity cannot change".into())
                        } else {
                            Ok(())
                        }
                    }
                    t if t <= schema::NOTE_TYPE => Ok(()),
                    t => Err(format!("unknown record type {t}")),
                }
            }
            Body::TagsChange { add, .. } => check_tags(add),
            Body::ConflictResolve {
                conflict, fields, ..
            } => {
                let ckey = RecordKey {
                    rtype: inza_sync::types::CONFLICT_TYPE,
                    id: conflict.clone(),
                };
                let Some(crec) = state.record(&ckey).map_err(|e| e.to_string())? else {
                    return Ok(());
                };
                let view = inza_sync::outcome::parse_conflict(conflict, &crec)
                    .map_err(|e| e.to_string())?;
                if view.target.rtype == schema::NOTE
                    && fields.iter().any(|c| model::is_content_field(c.field))
                {
                    let existing = state.record(&view.target).map_err(|e| e.to_string())?;
                    let changes = fields
                        .iter()
                        .map(|c| (c.field, c.value.as_slice()))
                        .collect();
                    check_note(&view.target, existing.as_ref(), changes)?;
                }
                Ok(())
            }
            Body::FsrsParamsSet { params, .. } => {
                let p: Vec<f32> = codec::dec(params).map_err(|e| e.to_string())?;
                if p.iter().any(|x| !x.is_finite())
                    || !(p.is_empty() || (17..=21).contains(&p.len()))
                {
                    return Err("FSRS parameters: 17 to 21 finite numbers".into());
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// FSRS memory replay (§7). The schedule state of each review holds the day
/// of the answer (`last_review_day`, computed with the learner's day
/// boundary when the review was made), so the replay needs no settings and
/// is the same on every replica. It uses the default FSRS parameters; the
/// core replays again with a preset's own parameters when they differ
/// ([`crate::Store::memory_state`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct CoreReplay;

/// Reviews for `inza_sched::replay_memory` from the day numbers stored in
/// the schedule states: day `d` becomes UTC midnight of day `d`.
pub(crate) fn sched_reviews<'a>(
    reviews: impl Iterator<Item = (u8, &'a [u8], i64)>,
) -> Vec<SchedReview> {
    const DAY_MS: i64 = 86_400_000;
    reviews
        .filter_map(|(grade, after, time)| {
            let grade = Grade::from_number(grade as u32)?;
            let day = codec::decode_schedule(after)
                .ok()
                .and_then(|s| s.last_review_day);
            let time_ms = day.map_or(time.div_euclid(DAY_MS) * DAY_MS, |d| d as i64 * DAY_MS);
            Some(SchedReview { time_ms, grade })
        })
        .collect()
}

pub(crate) fn utc_boundary() -> DayBoundary {
    DayBoundary {
        timezone: "UTC".into(),
        day_start_hour: 0,
    }
}

impl MemoryReplay for CoreReplay {
    fn replay(&self, _card: &RecordId, reviews: &[ReplayReview<'_>]) -> Option<Vec<u8>> {
        let r = sched_reviews(reviews.iter().map(|r| (r.grade, r.state_after, r.time)));
        let m = replay_memory(&r, &utc_boundary(), &[]).ok()??;
        Some(codec::encode_memory(&m))
    }
}

/// Media references: the `assets` field of notes (§10).
#[derive(Clone, Copy, Debug, Default)]
pub struct CoreMedia;

impl MediaRefs for CoreMedia {
    fn refs(&self, rtype: RecordType, field: FieldId, value: &[u8]) -> Vec<Hash> {
        if rtype == schema::NOTE && field == nf::ASSETS && !is_null(value) {
            model::asset_hashes(value)
        } else {
            Vec::new()
        }
    }
}
