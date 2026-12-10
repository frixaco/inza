//! Browse and search, stats, conflicts, and the FSRS optimizer.

use std::collections::{BTreeMap, HashMap};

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
use crate::index::IndexedCard;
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
    /// Rows to skip, for paging.
    #[serde(default)]
    pub offset: u32,
    /// Rows to return at most. 0: no limit.
    #[serde(default)]
    pub limit: u32,
}

/// One page of a search, in card ID order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchPage {
    /// Cards that match, before `offset` and `limit`.
    pub total: u32,
    /// Cards that match with each `state` in place of the query's, so a
    /// browser shows a count on each state tab from one search.
    pub counts: SearchCounts,
    pub rows: Vec<CardRow>,
}

/// [`SearchPage::total`] for each value of [`SearchQuery::state`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchCounts {
    /// No state filter.
    pub all: u32,
    pub new: u32,
    pub learning: u32,
    pub review: u32,
    pub due: u32,
    pub suspended: u32,
    pub buried: u32,
    pub archived: u32,
}

impl SearchCounts {
    fn get_mut(&mut self, state: Option<StateFilter>) -> &mut u32 {
        match state {
            None => &mut self.all,
            Some(StateFilter::New) => &mut self.new,
            Some(StateFilter::Learning) => &mut self.learning,
            Some(StateFilter::Review) => &mut self.review,
            Some(StateFilter::Due) => &mut self.due,
            Some(StateFilter::Suspended) => &mut self.suspended,
            Some(StateFilter::Buried) => &mut self.buried,
            Some(StateFilter::Archived) => &mut self.archived,
        }
    }
}

const STATES: [Option<StateFilter>; 8] = [
    None,
    Some(StateFilter::New),
    Some(StateFilter::Learning),
    Some(StateFilter::Review),
    Some(StateFilter::Due),
    Some(StateFilter::Suspended),
    Some(StateFilter::Buried),
    Some(StateFilter::Archived),
];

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
    /// Live reviews (not undone) of every day: [`REVIEW_HISTORY_DAYS`]
    /// days, oldest first, the last one today (the ReviewHeatmap of the
    /// design system, B.9). Days follow the user's day boundary.
    pub reviews_per_day: Vec<DayReviews>,
    /// The current streak: the days in a row, back from today, with at
    /// least one review. Today counts once it has a review; until then the
    /// streak ends yesterday.
    pub streak_days: u32,
    /// All live reviews.
    pub total_reviews: u32,
}

/// The days of [`Stats::reviews_per_day`]: one year.
pub const REVIEW_HISTORY_DAYS: u32 = 365;

/// Live reviews on one day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayReviews {
    /// The day number (days since 1970-01-01, at the user's day boundary).
    pub day: i32,
    pub reviews: u32,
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

/// A rejected event in the sync issues list (SYNC §9.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RejectedEntry {
    pub event_device: String,
    pub event_seq: u64,
    pub seq: u64,
    pub kind: u16,
    pub reason: String,
    /// The change the rejection lost. Only this device has it, while the
    /// outbox keeps the event.
    pub lost: Option<LostChange>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LostChange {
    pub record_type: String,
    pub record_id: String,
    /// The field values of a create, edit, or conflict resolve.
    pub fields: Vec<LostField>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LostField {
    pub field_id: u32,
    pub name: String,
    pub value: serde_json::Value,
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

/// What a search's state filter looks at of one card.
struct CardSearchState {
    phase: Phase,
    archived: bool,
    suspended: bool,
    buried: bool,
    /// Due today or earlier (learning or review).
    due: bool,
}

impl CardSearchState {
    fn of(c: &IndexedCard, day: &sched::DayContext) -> CardSearchState {
        let s = &c.queue.schedule;
        CardSearchState {
            phase: s.phase,
            archived: c.status == Status::Archived,
            suspended: c.queue.flags.suspended,
            buried: sched::is_buried(c.queue.flags, day.today),
            due: match (s.phase, s.due) {
                (Phase::New, _) => false,
                (_, Due::Day { day: d }) => d <= day.today,
                (_, Due::At { ms }) => ms < day.next_day_start_ms,
                _ => false,
            },
        }
    }

    /// True when a search with this state filter shows the card. Archived
    /// cards show only with `include_archived` or the archived filter.
    fn shown(&self, state: Option<StateFilter>, include_archived: bool) -> bool {
        if self.archived && !include_archived && state != Some(StateFilter::Archived) {
            return false;
        }
        match state {
            None => true,
            Some(StateFilter::New) => self.phase == Phase::New,
            Some(StateFilter::Learning) => {
                matches!(self.phase, Phase::Learning | Phase::Relearning)
            }
            Some(StateFilter::Review) => self.phase == Phase::Review,
            Some(StateFilter::Due) => self.due && !self.suspended && !self.archived,
            Some(StateFilter::Suspended) => self.suspended,
            Some(StateFilter::Buried) => self.buried,
            Some(StateFilter::Archived) => self.archived,
        }
    }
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
    /// Searches cards: one page of rows, the number of matches, and the
    /// number of matches per state. Cards come from the study index; a
    /// note is read only for a text or note type criterion and for the
    /// rows of the page.
    pub fn search(&mut self, q: &SearchQuery) -> Result<SearchPage> {
        let day = self.today()?;
        let ix = self.index()?;
        self.reading(|| {
            let text = q.text.as_ref().map(|t| t.to_lowercase());
            let cards: Box<dyn Iterator<Item = &IndexedCard>> = match &q.deck {
                Some(d) => Box::new(ix.deck_cards(d)),
                None => Box::new(ix.cards()),
            };
            // Whether each note matches the text and note type.
            let mut note_matches: HashMap<&str, bool> = HashMap::new();
            let mut page = SearchPage {
                total: 0,
                counts: SearchCounts::default(),
                rows: Vec::new(),
            };
            let limit = if q.limit == 0 {
                usize::MAX
            } else {
                q.limit as usize
            };
            let mut last_note: Option<(&str, Option<NoteView>)> = None;
            for c in cards {
                let card = &c.queue;
                if ix
                    .note_status(&card.note_id)
                    .is_none_or(|s| s == Status::Deleted)
                    || !sched::matches_tag_filter(&card.tags, &q.tags)
                {
                    continue;
                }
                if (text.is_some() || q.note_type.is_some())
                    && !*note_matches.entry(&card.note_id).or_insert_with(|| {
                        self.note(&card.note_id).is_ok_and(|n| {
                            q.note_type
                                .as_ref()
                                .is_none_or(|t| t == n.note.note_type().as_str())
                                && text.as_ref().is_none_or(|t| {
                                    note_text(&n.note).to_lowercase().contains(t.as_str())
                                })
                        })
                    })
                {
                    continue;
                }
                let state = CardSearchState::of(c, &day);
                for f in STATES {
                    if state.shown(f, q.include_archived) {
                        *page.counts.get_mut(f) += 1;
                    }
                }
                if !state.shown(q.state, q.include_archived) {
                    continue;
                }
                page.total += 1;
                if page.total <= q.offset || page.rows.len() >= limit {
                    continue;
                }
                if last_note.as_ref().is_none_or(|(k, _)| *k != &*card.note_id) {
                    last_note = Some((&card.note_id, self.note(&card.note_id).ok()));
                }
                let note = last_note.as_ref().and_then(|(_, n)| n.as_ref());
                let s = &card.schedule;
                page.rows.push(CardRow {
                    card_id: card.card_id.to_string(),
                    deck_id: card.deck_id.to_string(),
                    note_key: card.note_id.to_string(),
                    variant: card.card_id[card.note_id.len() + 1..].to_string(),
                    note_type: note.map_or("", |n| n.note.note_type().as_str()).to_string(),
                    sort_field: note.map(|n| sort_field(&n.note)).unwrap_or_default(),
                    tags: card.tags.to_vec(),
                    phase: s.phase,
                    due: s.due,
                    interval_days: s.interval_days,
                    reps: s.reps,
                    lapses: s.lapses,
                    suspended: card.flags.suspended,
                    buried: state.buried,
                    status: c.status.into(),
                    position: c.position,
                });
            }
            Ok(page)
        })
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
                reviews_per_day: Vec::new(),
                streak_days: 0,
                total_reviews: 0,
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
        // A card ID starts with `<deck>:`.
        let in_decks = |card: &[u8]| {
            decks.iter().any(|d| {
                card.len() > d.len() && card.starts_with(d.as_bytes()) && card[d.len()] == b':'
            })
        };
        let month_ago = day.now_ms - 30 * 86_400_000;
        let mut rr = Vec::new();
        // The time of every live review, for the days and the streak.
        let mut times = Vec::new();
        let mut c = self.device.connection().prepare_cached(
            "SELECT card, time, grade, duration, CASE WHEN time>=?1 THEN state_before END
             FROM l_card_events WHERE live=1 AND kind=0",
        )?;
        let mut rows = c.query(rusqlite::params![month_ago])?;
        while let Some(r) = rows.next()? {
            if !in_decks(r.get_ref(0)?.as_blob().map_err(rusqlite::Error::from)?) {
                continue;
            }
            let time: i64 = r.get(1)?;
            times.push(time);
            if time < month_ago {
                continue;
            }
            let (grade, dur, before): (u8, u32, Vec<u8>) = (r.get(2)?, r.get(3)?, r.get(4)?);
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
            let last = match b.interval() {
                sched::Interval::Days { days } => days,
                sched::Interval::Seconds { .. } => 0,
            };
            rr.push(sched::RetentionReview {
                time_ms: time,
                grade: g,
                kind: sched::ReviewKind::from_phase(b.phase),
                last_interval_days: last,
            });
        }
        drop(rows);
        drop(c);
        s.retention = sched::true_retention(&rr, month_ago, day.now_ms + 1);
        s.total_reviews = times.len() as u32;
        self.review_days(&day, times, &mut s)?;
        Ok(s)
    }

    /// [`Stats::reviews_per_day`] and [`Stats::streak_days`] from the
    /// times of the live reviews. Days are walked back from today, each
    /// from its start at the user's day boundary; a review after now
    /// (another device's clock) counts today.
    fn review_days(
        &self,
        day: &sched::DayContext,
        mut times: Vec<i64>,
        s: &mut Stats,
    ) -> Result<()> {
        let boundary = self.user_settings()?.settings.day_boundary();
        times.sort_unstable_by(|a, b| b.cmp(a));
        let mut at = 0;
        let mut per_day = Vec::new();
        let mut streak_open = true;
        let mut d = day.today;
        loop {
            let start = if d == day.today {
                day.day_start_ms
            } else {
                sched::day_start_ms(&boundary, d)?
            };
            let first = at;
            while at < times.len() && times[at] >= start {
                at += 1;
            }
            let n = (at - first) as u32;
            if (per_day.len() as u32) < REVIEW_HISTORY_DAYS {
                per_day.push(DayReviews { day: d, reviews: n });
            }
            if streak_open {
                if n > 0 {
                    s.streak_days += 1;
                } else if d != day.today {
                    streak_open = false;
                }
            }
            let history_done = per_day.len() as u32 >= REVIEW_HISTORY_DAYS;
            if history_done && (!streak_open || at == times.len()) {
                break;
            }
            d -= 1;
        }
        per_day.reverse();
        s.reviews_per_day = per_day;
        Ok(())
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

    /// The rejected events of the sync issues list, with the change that
    /// each lost when it was this device's (SYNC §9.5).
    pub fn rejected(&self) -> Result<Vec<RejectedEntry>> {
        use inza_sync::device::Issue;
        use inza_sync::event::{Body, Event};
        let mut out = Vec::new();
        for issue in self.device.issues()? {
            let Issue::Rejected {
                rejection: r,
                own_event,
            } = issue
            else {
                continue;
            };
            let lost = match own_event.map(|b| Event::decode(&b)).transpose()? {
                None => None,
                Some(ev) => {
                    let (key, fields): (_, Vec<(u32, &[u8])>) = match &ev.body {
                        Body::RecordCreate { key, fields, .. } => (
                            Some(key.clone()),
                            fields.iter().map(|(f, v)| (*f, v.as_slice())).collect(),
                        ),
                        Body::RecordEdit { key, fields, .. } => (
                            Some(key.clone()),
                            fields
                                .iter()
                                .map(|c| (c.field, c.value.as_slice()))
                                .collect(),
                        ),
                        Body::RecordDelete { key, .. }
                        | Body::RecordArchive { key, .. }
                        | Body::RecordRestore { key, .. }
                        | Body::TagsChange { key, .. } => (Some(key.clone()), Vec::new()),
                        Body::ConflictResolve {
                            conflict, fields, ..
                        } => (
                            self.device
                                .conflicts(false)?
                                .into_iter()
                                .find(|c| &c.id == conflict)
                                .map(|c| c.target),
                            fields
                                .iter()
                                .map(|c| (c.field, c.value.as_slice()))
                                .collect(),
                        ),
                        _ => (None, Vec::new()),
                    };
                    key.map(|key| LostChange {
                        record_type: type_name(key.rtype),
                        record_id: schema::id_str(&key.id),
                        fields: fields
                            .into_iter()
                            .map(|(f, v)| LostField {
                                field_id: f,
                                name: model::field_name(key.rtype, f, Some(v)),
                                value: model::value_json(v),
                            })
                            .collect(),
                    })
                }
            };
            out.push(RejectedEntry {
                event_device: r.event.device.to_string(),
                event_seq: r.event.seq,
                seq: r.seq,
                kind: r.kind,
                reason: r.reason,
                lost,
            });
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
        self.atomically(|store| {
            let id = RecordId(unhex_vec(conflict_id).ok_or_else(|| invalid("conflict ID is hex"))?);
            let view = store
                .device
                .conflicts(false)?
                .into_iter()
                .find(|c| c.id == id)
                .ok_or_else(|| not_found(format!("conflict {conflict_id}")))?;
            let mut vals = Vec::new();
            for f in &view.fields {
                let v = match choices.get(&f.field).unwrap_or(&FieldChoice::Current) {
                    FieldChoice::Current => {
                        f.current.clone().unwrap_or_else(|| codec::NULL.to_vec())
                    }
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
            let mut bodies = vec![store.device.resolve_body(&id, vals.clone(), restore)?];
            let rec = store.record(&view.target)?;
            let live = rec.as_ref().is_some_and(|r| r.status != Status::Deleted);
            match (view.target.rtype, rec) {
                (NOTE, Some(rec)) => {
                    let Some((deck_id, note_id)) = schema::parse_note_id(&view.target.id) else {
                        return Err(invalid("note key"));
                    };
                    if keep_delete && live {
                        // Keep the delete: the server did not apply the stale one.
                        store.plan_removed_cards(&deck_id, &note_id, &mut bodies)?;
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
                            bodies.extend(store.clear_deleted_with_deck(&view.target, &rec)?);
                        }
                        store.plan_note_cards(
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
                        bodies.extend(store.delete_deck_bodies(&deck_id)?);
                    } else if restore {
                        // The notes that the deck's delete removed come back.
                        store.restore_deck_notes(&deck_id, &mut bodies)?;
                    }
                }
                (_, Some(rec)) if keep_delete && live => {
                    bodies.push(inza_sync::builder::delete(&view.target, &rec));
                }
                _ => {}
            }
            let group = bodies.len() > 1;
            store.commit(bodies, group)?;
            Ok(())
        })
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
