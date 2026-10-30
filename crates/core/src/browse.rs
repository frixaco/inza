//! Browse and search, stats, conflicts, and the FSRS optimizer.

use std::collections::BTreeMap;

use inza_sched::{
    self as sched, CardHistory, Due, ForecastDay, Grade, OptimizeInput, OptimizeResult, Phase,
    TrueRetention,
};
use inza_sync::outcome::{ConflictKind, ConflictView};
use inza_sync::record::CardEventKind;
use inza_sync::types::{RecordId, Status};
use serde::{Deserialize, Serialize};

use crate::codec;
use crate::error::{Result, invalid, not_found};
use crate::model::{self, CardRecordView, DeckView, NoteView, RecordStatus};
use crate::render_map::{note_text, sort_field};
use crate::schema::{self, CARD, DECK, NOTE};
use crate::store::Store;
use crate::study::StudyFilter;

/// Card states for search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateFilter {
    New,
    Learning,
    Review,
    /// Due today or earlier (learning or review).
    Due,
    Suspended,
    Buried,
    Archived,
}

/// A browser search. Every set criterion must match.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub deck: Option<String>,
    /// Hierarchical: `jlpt` matches `jlpt/n5`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Case-insensitive text in any content field (HTML removed).
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub state: Option<StateFilter>,
    #[serde(default)]
    pub note_type: Option<String>,
    /// Include archived cards (always with `state: archived`).
    #[serde(default)]
    pub include_archived: bool,
    /// 0: no limit.
    #[serde(default)]
    pub limit: u32,
}

/// One card in the browser.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CardRow {
    pub card_id: String,
    pub deck_id: String,
    pub note_key: String,
    pub variant: String,
    pub note_type: String,
    pub sort_field: String,
    pub tags: Vec<String>,
    pub phase: Phase,
    pub due: Due,
    pub interval_days: u32,
    pub reps: u32,
    pub lapses: u32,
    pub suspended: bool,
    pub buried: bool,
    pub status: RecordStatus,
    pub position: u32,
}

/// Counts and history for the stats screen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub due: sched::DueCounts,
    pub total_cards: u32,
    pub new_cards: u32,
    pub learning_cards: u32,
    pub review_cards: u32,
    pub suspended_cards: u32,
    pub archived_cards: u32,
    pub reviews_today: u32,
    pub time_today_ms: u64,
    /// Due cards per day from today.
    pub forecast: Vec<ForecastDay>,
    /// True retention over the last 30 days.
    pub retention: TrueRetention,
}

/// A conflict, decoded for side-by-side display (§6.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConflictEntry {
    /// Hex conflict record ID.
    pub id: String,
    pub record_type: String,
    pub record_id: String,
    /// `field`, `whole_record`, `edit_on_deleted`, `stale_delete`.
    pub kind: String,
    pub fields: Vec<ConflictFieldEntry>,
    pub open: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConflictFieldEntry {
    pub field_id: u32,
    pub name: String,
    /// The value the server kept (null: no value).
    pub current: serde_json::Value,
    /// The value that came second.
    pub proposed: serde_json::Value,
}

/// The learner's choice for one conflict field.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "choice", rename_all = "snake_case")]
pub enum FieldChoice {
    Current,
    Proposed,
    /// A new value written by the learner, as JSON in the field's shape.
    Value {
        value: serde_json::Value,
    },
}

fn kind_name(k: ConflictKind) -> &'static str {
    match k {
        ConflictKind::Field => "field",
        ConflictKind::WholeRecord => "whole_record",
        ConflictKind::EditOnDeleted => "edit_on_deleted",
        ConflictKind::StaleDelete => "stale_delete",
    }
}

fn type_name(t: u16) -> String {
    match t {
        schema::DECK => "deck",
        schema::NOTE => "note",
        schema::CARD => "card",
        schema::PRESET => "preset",
        schema::USER => "user_settings",
        schema::NOTE_TYPE => "note_type",
        _ => return format!("type {t}"),
    }
    .to_string()
}

/// Encodes a learner-written JSON value with the field's own type, so the
/// bytes equal what the editor writes for the same value.
fn typed_value(rtype: u16, f: u32, j: &serde_json::Value) -> Result<Vec<u8>> {
    use crate::schema::note as nf;
    let bad = |e: serde_json::Error| invalid(format!("value for field {f}: {e}"));
    if rtype != schema::NOTE {
        return Ok(model::json_value(j));
    }
    Ok(match f {
        nf::PROMPT | nf::ANSWER | nf::HINT | nf::REVERSE | nf::TEXT | nf::EXTRA | nf::PERSONAL => {
            codec::enc_opt(
                serde_json::from_value::<Option<inza_deck::Content>>(j.clone())
                    .map_err(bad)?
                    .as_ref(),
            )
        }
        nf::MEDIA => {
            codec::enc(&serde_json::from_value::<Vec<inza_deck::Media>>(j.clone()).map_err(bad)?)
        }
        nf::IMAGE => codec::enc(
            &serde_json::from_value::<inza_deck::OcclusionImage>(j.clone()).map_err(bad)?,
        ),
        f if f >= nf::MASK_START => codec::enc(
            &serde_json::from_value::<(String, Option<inza_deck::Mask>)>(j.clone()).map_err(bad)?,
        ),
        _ => model::json_value(j),
    })
}

impl Store {
    /// Searches cards.
    pub fn search(&mut self, q: &SearchQuery) -> Result<Vec<CardRow>> {
        let day = self.today()?;
        let notes = self.records(NOTE)?;
        let states = self.card_states()?;
        let text = q.text.as_ref().map(|t| t.to_lowercase());
        let mut note_cache: BTreeMap<RecordId, Option<(NoteView, String)>> = BTreeMap::new();
        let mut out = Vec::new();
        for (id, rec) in self.records(CARD)? {
            if rec.status == Status::Deleted {
                continue;
            }
            let archived = rec.status == Status::Archived;
            if archived && !q.include_archived && q.state != Some(StateFilter::Archived) {
                continue;
            }
            let c = CardRecordView::from_record(&id, &rec);
            if q.deck.as_ref().is_some_and(|d| *d != c.deck_id) {
                continue;
            }
            let nkey = schema::note_key(&c.deck_id, &c.note_id);
            let entry = note_cache.entry(nkey.id.clone()).or_insert_with(|| {
                let r = notes.get(&nkey.id)?;
                if r.status == Status::Deleted {
                    return None;
                }
                let v = NoteView::from_record(&nkey.id, r).ok()?;
                let t = note_text(&v.note).to_lowercase();
                Some((v, t))
            });
            let Some((note, ntext)) = entry else { continue };
            if !sched::matches_tag_filter(&note.note.tags, &q.tags) {
                continue;
            }
            if q.note_type
                .as_ref()
                .is_some_and(|t| t != note.note.note_type().as_str())
            {
                continue;
            }
            if let Some(t) = &text
                && !ntext.contains(t.as_str())
            {
                continue;
            }
            let s = self.schedule_of(&c, states.get(&id));
            let buried = sched::is_buried(c.flags(), day.today);
            let is_due = match (s.phase, s.due) {
                (Phase::New, _) => false,
                (_, Due::Day { day: d }) => d <= day.today,
                (_, Due::At { ms }) => ms < day.next_day_start_ms,
                _ => false,
            };
            let ok = match q.state {
                None => true,
                Some(StateFilter::New) => s.phase == Phase::New,
                Some(StateFilter::Learning) => {
                    matches!(s.phase, Phase::Learning | Phase::Relearning)
                }
                Some(StateFilter::Review) => s.phase == Phase::Review,
                Some(StateFilter::Due) => is_due && !c.suspended && !archived,
                Some(StateFilter::Suspended) => c.suspended,
                Some(StateFilter::Buried) => buried,
                Some(StateFilter::Archived) => archived,
            };
            if !ok {
                continue;
            }
            out.push(CardRow {
                card_id: c.id.clone(),
                deck_id: c.deck_id.clone(),
                note_key: note.key.clone(),
                variant: c.variant.clone(),
                note_type: note.note.note_type().as_str().to_string(),
                sort_field: sort_field(&note.note),
                tags: note.note.tags.clone(),
                phase: s.phase,
                due: s.due,
                interval_days: s.interval_days,
                reps: s.reps,
                lapses: s.lapses,
                suspended: c.suspended,
                buried,
                status: c.status,
                position: c.position,
            });
            if q.limit > 0 && out.len() >= q.limit as usize {
                break;
            }
        }
        Ok(out)
    }

    /// Stats for some decks (empty filter: all live decks).
    pub fn stats(&mut self, filter: &StudyFilter, forecast_days: u32) -> Result<Stats> {
        let req = self.queue_request(filter)?;
        let day = req.day;
        let decks: Vec<String> = req.decks.iter().map(|d| d.deck_id.clone()).collect();
        let mut s = {
            let ix = self.index()?;
            let cards = crate::study::queue_cards(&ix, &req);
            let mut s = Stats {
                due: sched::build_queue(&req, cards.iter().copied()).counts,
                total_cards: 0,
                new_cards: 0,
                learning_cards: 0,
                review_cards: 0,
                suspended_cards: 0,
                archived_cards: 0,
                reviews_today: 0,
                time_today_ms: 0,
                forecast: sched::forecast(cards.iter().copied(), &day, forecast_days),
                retention: TrueRetention::default(),
            };
            for c in &cards {
                s.total_cards += 1;
                match c.schedule.phase {
                    Phase::New => s.new_cards += 1,
                    Phase::Learning | Phase::Relearning => s.learning_cards += 1,
                    Phase::Review => s.review_cards += 1,
                }
                if c.flags.suspended {
                    s.suspended_cards += 1;
                }
            }
            s.archived_cards = decks
                .iter()
                .flat_map(|d| ix.deck_cards(d))
                .filter(|c| c.status == Status::Archived)
                .count() as u32;
            s
        };
        let in_decks = |card: &RecordId| {
            schema::parse_card_id(&schema::id_str(card)).is_some_and(|(d, _, _)| decks.contains(&d))
        };
        let month_ago = day.now_ms - 30 * 86_400_000;
        let mut rr = Vec::new();
        let mut c = self.device.connection().prepare_cached(
            "SELECT card, time, grade, duration, state_before FROM l_card_events WHERE live=1 AND kind=0 AND time>=?1",
        )?;
        let rows = c.query_map(rusqlite::params![month_ago], |r| {
            Ok((
                RecordId(r.get(0)?),
                r.get::<_, i64>(1)?,
                r.get::<_, u8>(2)?,
                r.get::<_, u32>(3)?,
                r.get::<_, Vec<u8>>(4)?,
            ))
        })?;
        for row in rows {
            let (card, time, grade, dur, before) = row?;
            if !in_decks(&card) {
                continue;
            }
            if time >= day.day_start_ms {
                s.reviews_today += 1;
                s.time_today_ms += dur as u64;
            }
            let (Some(g), Ok(b)) = (
                Grade::from_number(grade as u32),
                codec::decode_schedule(&before),
            ) else {
                continue;
            };
            let kind = match b.phase {
                Phase::New | Phase::Learning => sched::ReviewKind::Learning,
                Phase::Review => sched::ReviewKind::Review,
                Phase::Relearning => sched::ReviewKind::Relearning,
            };
            let last = match b.interval() {
                sched::Interval::Days { days } => days,
                sched::Interval::Seconds { .. } => 0,
            };
            rr.push(sched::RetentionReview {
                time_ms: time,
                grade: g,
                kind,
                last_interval_days: last,
            });
        }
        s.retention = sched::true_retention(&rr, month_ago, day.now_ms + 1);
        Ok(s)
    }

    /// Review history of a card, oldest first: `(time, grade, schedule
    /// after, live)`.
    pub fn card_history(
        &self,
        card_id: &str,
    ) -> Result<Vec<(i64, u8, inza_sched::Schedule, bool)>> {
        let mut ev = self.card_events(&RecordId::from(card_id))?;
        ev.sort_by_key(|e| e.order_key());
        Ok(ev
            .into_iter()
            .filter(|e| e.kind == CardEventKind::Review)
            .filter_map(|e| {
                Some((
                    e.time,
                    e.grade,
                    codec::decode_schedule(&e.state).ok()?,
                    e.live,
                ))
            })
            .collect())
    }

    // ---- conflicts (§6.2) ----

    /// Conflicts of the local view (open ones only by default).
    pub fn conflicts(&self, open_only: bool) -> Result<Vec<ConflictEntry>> {
        let mut out = Vec::new();
        for c in self.device.conflicts(open_only)? {
            out.push(conflict_entry(&c));
        }
        Ok(out)
    }

    /// Resolves a conflict: per field, keep the current value, take the
    /// proposed one, or write a new value. Fields without a choice keep the
    /// current value. `restore` brings back a deleted record with the edit.
    pub fn resolve_conflict(
        &mut self,
        conflict_id: &str,
        choices: &BTreeMap<u32, FieldChoice>,
        restore: bool,
    ) -> Result<()> {
        let id = RecordId(unhex_vec(conflict_id).ok_or_else(|| invalid("conflict ID is hex"))?);
        let view = self
            .device
            .conflicts(false)?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| not_found(format!("conflict {conflict_id}")))?;
        let mut vals = Vec::new();
        for f in &view.fields {
            let v = match choices.get(&f.field).unwrap_or(&FieldChoice::Current) {
                FieldChoice::Current => f.current.clone().unwrap_or_else(|| codec::NULL.to_vec()),
                FieldChoice::Proposed => f.proposed.clone(),
                FieldChoice::Value { value } => typed_value(view.target.rtype, f.field, value)?,
            };
            vals.push((f.field, v));
        }
        let keep_delete = !restore
            && matches!(
                view.kind,
                ConflictKind::EditOnDeleted | ConflictKind::StaleDelete
            );
        if keep_delete {
            // The edit is discarded; a value for a deleted record would be
            // a new "edited while deleted" conflict (SYNC §6.1).
            vals.clear();
        }
        let mut bodies = vec![self.device.resolve_body(&id, vals.clone(), restore)?];
        let rec = self.record(&view.target)?;
        let live = rec.as_ref().is_some_and(|r| r.status != Status::Deleted);
        match (view.target.rtype, rec) {
            (NOTE, Some(rec)) => {
                let Some((deck_id, note_id)) = schema::parse_note_id(&view.target.id) else {
                    return Err(invalid("note key"));
                };
                if keep_delete && live {
                    // Keep the delete: the server did not apply the stale one.
                    self.plan_removed_cards(&deck_id, &note_id, &mut bodies)?;
                    bodies.push(inza_sync::builder::delete(&view.target, &rec));
                } else if (restore || live) && rec.status != Status::Archived {
                    // The note is live after the resolve: its cards follow
                    // the chosen content (DECK §11 Cards), so a restored note
                    // comes back with its cards and their history.
                    let changes = vals.iter().map(|(f, v)| (*f, v.as_slice())).collect();
                    let src = model::Overlay {
                        base: Some(&rec),
                        changes,
                    };
                    let n = model::note_from_fields(&note_id, &src, &rec.tags)?;
                    if !live {
                        bodies.extend(self.clear_deleted_with_deck(&view.target, &rec)?);
                    }
                    self.plan_note_cards(
                        &deck_id,
                        &note_id,
                        n.variant_ids(),
                        BTreeMap::new(),
                        &mut bodies,
                    )?;
                }
            }
            (DECK, Some(_)) => {
                let deck_id = schema::id_str(&view.target.id);
                if keep_delete && live {
                    bodies.extend(self.delete_deck_bodies(&deck_id)?);
                } else if restore {
                    // The notes that the deck's delete removed come back.
                    self.restore_deck_notes(&deck_id, &mut bodies)?;
                }
            }
            (_, Some(rec)) if keep_delete && live => {
                bodies.push(inza_sync::builder::delete(&view.target, &rec));
            }
            _ => {}
        }
        let group = bodies.len() > 1;
        self.commit(bodies, group)?;
        Ok(())
    }

    // ---- FSRS optimizer ----

    /// Trains FSRS parameters on the review history of the decks that use a
    /// preset, on this device. When they improve the log loss, they are
    /// stored (`fsrs_params_set`) and sync to every device.
    pub fn optimize(&mut self, preset: &str) -> Result<OptimizeResult> {
        let p = self.preset(preset)?;
        let decks: Vec<String> = self
            .records(DECK)?
            .iter()
            .map(|(id, r)| DeckView::from_record(id, r))
            .filter(|d| d.preset == preset)
            .map(|d| d.id)
            .collect();
        let mut histories = Vec::new();
        for (id, rec) in self.records(CARD)? {
            if rec.status == Status::Deleted {
                continue;
            }
            let c = CardRecordView::from_record(&id, &rec);
            if !decks.contains(&c.deck_id) {
                continue;
            }
            let mut ev: Vec<_> = self
                .card_events(&id)?
                .into_iter()
                .filter(|e| e.live)
                .collect();
            ev.sort_by_key(|e| e.order_key());
            let start = ev
                .iter()
                .rposition(|e| matches!(e.kind, CardEventKind::Schedule(op) if op.resets_memory()))
                .map_or(0, |i| i + 1);
            // The same days as memory replay, not the current timezone.
            let reviews = crate::hooks::sched_reviews(
                ev[start..]
                    .iter()
                    .filter(|e| e.kind == CardEventKind::Review)
                    .map(|e| (e.grade, e.state.as_slice(), e.time)),
            );
            if !reviews.is_empty() {
                histories.push(CardHistory {
                    card_id: c.id,
                    reviews,
                });
            }
        }
        let input = OptimizeInput {
            histories,
            current_parameters: p.preset.fsrs_parameters.clone(),
            num_relearning_steps: p.preset.relearning_steps_mins.len() as u32,
        };
        let r = sched::optimize_parameters(&input)?;
        if r.improved {
            self.set_fsrs_params(preset, &r.parameters)?;
        }
        Ok(r)
    }
}

fn unhex_vec(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

pub(crate) fn conflict_entry(c: &ConflictView) -> ConflictEntry {
    ConflictEntry {
        id: codec::hex(&c.id.0),
        record_type: type_name(c.target.rtype),
        record_id: schema::id_str(&c.target.id),
        kind: kind_name(c.kind).into(),
        fields: c
            .fields
            .iter()
            .map(|f| ConflictFieldEntry {
                field_id: f.field,
                name: model::field_name(
                    c.target.rtype,
                    f.field,
                    f.current.as_deref().or(Some(&f.proposed)),
                ),
                current: f
                    .current
                    .as_deref()
                    .map_or(serde_json::Value::Null, model::value_json),
                proposed: model::value_json(&f.proposed),
            })
            .collect(),
        open: c.is_open(),
    }
}
