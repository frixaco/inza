//! Study: the queue, showing a card, answering, and card actions.

use std::collections::{BTreeMap, BTreeSet};

use inza_render::{self as render, RenderOptions, Side};
use inza_sched::{
    self as sched, AllAnswers, AnswerInput, DayContext, DeckToday, DueDateSpec, Grade,
    LoadBalanceInfo, NewPosition, Phase, QueueCard, QueueRequest, RepositionSpec, Schedule,
    StudyQueue,
};
use inza_sync::event::{Body, ScheduleOp};
use inza_sync::record::CardState;
use inza_sync::types::{RecordId, RecordKey, Status};
use serde::{Deserialize, Serialize};

use crate::codec::{self, NULL, enc};
use crate::error::{Result, invalid, not_found};
use crate::index::StudyIndex;
use crate::model::{self, CardRecordView, DeckView, NoteView, PresetView};
use crate::render_map::render_note;
use crate::schema::{self, CARD, DECK, NOTE, card as cf};
use crate::store::Store;

/// What to study: decks (empty: every live deck) and tags (empty: all
/// notes; a tag includes its children).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudyFilter {
    #[serde(default)]
    pub decks: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// A rendered card side with what a client needs to show it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShownCard {
    pub card_id: String,
    pub note_key: String,
    pub deck_id: String,
    pub deck_title: String,
    /// The card tree (DECK §8 order).
    pub card: render::Card,
    /// Asset path → blob, for every media item the tree names. `available`
    /// is false while the blob is not on this device (§10 placeholder).
    pub media: BTreeMap<String, MediaInfo>,
    /// Autoplay the card's audio and video (deck preset setting).
    pub autoplay: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub sha256: String,
    pub available: bool,
}

/// The result of an answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnswerResult {
    pub card_id: String,
    pub schedule: Schedule,
    pub leeched: bool,
    pub suspended: bool,
    /// The next card to show, if any.
    pub next: Option<sched::QueueEntry>,
    pub counts: sched::DueCounts,
}

/// A study queue and the card to show now from it, read together so they
/// agree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StudyNext {
    pub queue: StudyQueue,
    /// The card to show now (`sched::next_card`), if any.
    pub next: Option<sched::QueueEntry>,
}

/// The due counts of one deck, for the deck list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckCounts {
    pub deck_id: String,
    pub counts: sched::DueCounts,
    /// Answers in this deck today (`stats` `reviews_today` of the deck).
    pub reviews_today: u32,
    /// Live cards of live notes in this deck (`stats` `total_cards`).
    pub total_cards: u32,
}

/// Answers today in one deck.
#[derive(Clone, Copy, Debug, Default)]
struct DoneDeck {
    /// New cards answered (each card once).
    new: u32,
    /// Review and interday learning answers.
    review: u32,
    /// Every answer.
    all: u32,
}

/// Answers today per deck, then the new and review totals.
type DoneToday = (BTreeMap<String, DoneDeck>, u32, u32);

/// One loaded card with its note and deck.
pub(crate) struct Loaded {
    pub card: CardRecordView,
    pub note: NoteView,
    pub deck: DeckView,
    pub state: Option<CardState>,
}

impl Store {
    /// Today for the learner's day boundary.
    pub fn today(&mut self) -> Result<DayContext> {
        let u = self.user_settings()?;
        let now = self.now();
        Ok(sched::day_context(&u.settings.day_boundary(), now)?)
    }

    pub(crate) fn load_card(&self, card_id: &str) -> Result<Loaded> {
        let card = self.card(card_id)?;
        let note = self.note(&format!("{}:{}", card.deck_id, card.note_id))?;
        let deck = self.deck(&card.deck_id)?;
        let state = self.card_state(&RecordId::from(card_id))?;
        Ok(Loaded {
            card,
            note,
            deck,
            state,
        })
    }

    /// The study queue of the local view (§7: schedules come from the
    /// winning card events, so every device builds the same queue).
    pub fn queue(&mut self, filter: &StudyFilter) -> Result<StudyQueue> {
        let req = self.queue_request(filter)?;
        let ix = self.index()?;
        Ok(sched::build_queue(&req, queue_cards(&ix, &req)))
    }

    /// The due counts of every live deck, by deck ID: for each deck the
    /// counts of `queue` with a filter of that deck alone (its own limits,
    /// the user limits, and burying), with its answers today and its card
    /// count, as `stats` of that deck gives them.
    pub fn deck_counts(&mut self) -> Result<Vec<DeckCounts>> {
        let (req, done) = self.queue_request_today(&StudyFilter::default())?;
        let ix = self.index()?;
        Ok(req
            .decks
            .iter()
            .map(|d| {
                let one = QueueRequest {
                    decks: vec![d.clone()],
                    tag_filter: Vec::new(),
                    user: req.user.clone(),
                    user_new_done_today: req.user_new_done_today,
                    user_reviews_done_today: req.user_reviews_done_today,
                    day: req.day,
                };
                let cards = queue_cards(&ix, &one);
                DeckCounts {
                    deck_id: d.deck_id.clone(),
                    counts: sched::build_queue(&one, cards.iter().copied()).counts,
                    reviews_today: done.get(&d.deck_id).map_or(0, |t| t.all),
                    total_cards: cards.len() as u32,
                }
            })
            .collect())
    }

    /// Live notes per deck ID, of every deck (also archived ones); a deck
    /// with no live note is left out.
    pub fn deck_note_counts(&self) -> Result<BTreeMap<String, u32>> {
        Ok(self.index()?.live_notes_per_deck())
    }

    /// The next card of a queue.
    pub fn next_card(&mut self, filter: &StudyFilter) -> Result<Option<sched::QueueEntry>> {
        Ok(self.study_next(filter)?.next)
    }

    /// The queue and its next card, with one queue build.
    pub fn study_next(&mut self, filter: &StudyFilter) -> Result<StudyNext> {
        let queue = self.queue(filter)?;
        let next = sched::next_card(&queue, self.now());
        Ok(StudyNext { queue, next })
    }

    /// The queue request of a filter with no cards: the cards come from
    /// the study index ([`queue_cards`]).
    pub(crate) fn queue_request(&mut self, filter: &StudyFilter) -> Result<QueueRequest> {
        Ok(self.queue_request_today(filter)?.0)
    }

    /// [`Store::queue_request`] with the answers today per deck.
    fn queue_request_today(
        &mut self,
        filter: &StudyFilter,
    ) -> Result<(QueueRequest, BTreeMap<String, DoneDeck>)> {
        let day = self.today()?;
        let user = self.user_settings()?;
        let mut decks: Vec<DeckView> = self
            .records(DECK)?
            .iter()
            .filter(|(_, r)| r.status == Status::Live)
            .map(|(id, r)| DeckView::from_record(id, r))
            .filter(|d| filter.decks.is_empty() || filter.decks.contains(&d.id))
            .collect();
        if !filter.decks.is_empty() {
            decks.sort_by_key(|d| filter.decks.iter().position(|x| *x == d.id));
        }
        let (per_deck, user_new, user_rev) = self.done_today(&day)?;
        let mut deck_today = Vec::new();
        for d in &decks {
            let p = self.preset(&d.preset)?;
            let t = per_deck.get(&d.id).copied().unwrap_or_default();
            deck_today.push(DeckToday {
                deck_id: d.id.clone(),
                preset: p.preset,
                new_done_today: t.new,
                reviews_done_today: t.review,
            });
        }
        let req = QueueRequest {
            decks: deck_today,
            tag_filter: filter.tags.clone(),
            user: user.settings,
            user_new_done_today: user_new,
            user_reviews_done_today: user_rev,
            day,
        };
        Ok((req, per_deck))
    }

    /// Answers today, per deck and in total.
    fn done_today(&self, day: &DayContext) -> Result<DoneToday> {
        let mut per: BTreeMap<String, DoneDeck> = BTreeMap::new();
        let (mut tn, mut tr) = (0, 0);
        let mut seen_new = BTreeSet::new();
        for (card, _, _, before, _) in self.reviews_since(day.day_start_ms)? {
            let deck = schema::parse_card_id(&schema::id_str(&card))
                .map(|x| x.0)
                .unwrap_or_default();
            let e = per.entry(deck).or_default();
            e.all += 1;
            let Ok(b) = codec::decode_schedule(&before) else {
                continue;
            };
            match (b.phase, b.due) {
                (Phase::New, _) => {
                    if seen_new.insert(card) {
                        e.new += 1;
                        tn += 1;
                    }
                }
                (Phase::Review, _) | (_, sched::Due::Day { .. }) => {
                    e.review += 1;
                    tr += 1;
                }
                _ => {}
            }
        }
        Ok((per, tn, tr))
    }

    /// Renders one side of a card.
    pub fn show_card(&mut self, card_id: &str, side: Side) -> Result<ShownCard> {
        let l = self.load_card(card_id)?;
        let user = self.user_settings()?;
        let preset = self.preset(&l.deck.preset)?;
        let input = render_note(&l.note.note, &l.note.assets, l.deck.language.as_deref());
        let card = render::render_card(
            &input,
            &l.card.variant,
            side,
            &RenderOptions {
                typed_answers: user.typed_answers,
            },
        )?;
        let mut media = BTreeMap::new();
        for (path, a) in &l.note.assets {
            media.insert(
                path.clone(),
                MediaInfo {
                    sha256: a.sha256.clone(),
                    available: self.has_media(&a.sha256)?,
                },
            );
        }
        Ok(ShownCard {
            card_id: card_id.to_string(),
            note_key: l.note.key.clone(),
            deck_id: l.deck.id.clone(),
            deck_title: l.deck.title.clone(),
            card,
            media,
            autoplay: preset.autoplay,
        })
    }

    fn answer_input(
        &mut self,
        l: &Loaded,
        preset: &PresetView,
        grade: Grade,
    ) -> Result<AnswerInput> {
        let day = self.today()?;
        let user = self.user_settings()?;
        let mut schedule = self.schedule_of(&l.card, l.state.as_ref());
        schedule.memory = self
            .memory_state(&l.card.id, &preset.preset.fsrs_parameters)?
            .or(schedule.memory);
        let load_balance = if user.settings.load_balancing {
            Some(self.load_balance(l, &preset.id, &day)?)
        } else {
            None
        };
        Ok(AnswerInput {
            card_id: l.card.id.clone(),
            schedule,
            grade,
            day,
            preset: preset.preset.clone(),
            load_balance,
        })
    }

    /// Review cards of the preset due on each of the next 91 days, and the
    /// days siblings are due.
    fn load_balance(&self, l: &Loaded, preset: &str, day: &DayContext) -> Result<LoadBalanceInfo> {
        let decks: Vec<String> = self
            .records(DECK)?
            .iter()
            .map(|(id, r)| DeckView::from_record(id, r))
            .filter(|d| d.preset == preset)
            .map(|d| d.id)
            .collect();
        let ix = self.index()?;
        let mut due = vec![0u32; 91];
        let mut siblings = Vec::new();
        for c in decks.iter().flat_map(|d| ix.deck_cards(d)) {
            if c.status != Status::Live {
                continue;
            }
            let (q, s) = (&c.queue, &c.queue.schedule);
            if let (Phase::Review, sched::Due::Day { day: d }) = (s.phase, s.due) {
                let off = d - day.today;
                if (0..91).contains(&off) {
                    due[off as usize] += 1;
                    if *q.note_id == *l.note.key && *q.card_id != *l.card.id {
                        siblings.push(off as u32);
                    }
                }
            }
        }
        Ok(LoadBalanceInfo {
            due_per_day: due,
            sibling_due_days: siblings,
        })
    }

    /// The outcome of each grade, for the intervals on the four buttons.
    pub fn preview_answers(&mut self, card_id: &str) -> Result<AllAnswers> {
        let l = self.load_card(card_id)?;
        let preset = self.preset(&l.deck.preset)?;
        let input = self.answer_input(&l, &preset, Grade::Good)?;
        Ok(sched::preview_answers(&input)?)
    }

    /// Answers a card: one `review` event with the schedule before and after
    /// it, plus the leech tag or suspension, in one commit (DECK §11 Review
    /// history). Undo with [`Store::undo`].
    ///
    /// `duration_ms` is clamped ([`clamp_duration`]).
    pub fn answer(
        &mut self,
        card_id: &str,
        grade: Grade,
        duration_ms: u32,
        filter: &StudyFilter,
    ) -> Result<AnswerResult> {
        let duration_ms = clamp_duration(duration_ms);
        // Read the card in the write transaction: another process (a
        // second CLI run, an app) that answers the same card commits
        // before this read or waits for this commit, so each answer starts
        // from the schedule that the one before it wrote.
        let out = self.atomically(|store| {
            let l = store.load_card(card_id)?;
            if l.card.status != model::RecordStatus::Live
                || l.note.status != model::RecordStatus::Live
            {
                return Err(invalid(format!("card {card_id} is archived")));
            }
            let preset = store.preset(&l.deck.preset)?;
            let input = store.answer_input(&l, &preset, grade)?;
            let out = sched::answer_card(&input)?;
            let card_rid = RecordId::from(card_id);
            let mut bodies = vec![Body::Review {
                card: card_rid.clone(),
                grade: grade.as_number() as u8,
                duration_ms,
                state_before: codec::encode_schedule(&input.schedule),
                state_after: codec::encode_schedule(&out.schedule),
            }];
            if out.leeched {
                let nkey = RecordKey::new(NOTE, l.note.key.as_str());
                if !l.note.note.tags.iter().any(|t| t == "leech") {
                    bodies.push(Body::TagsChange {
                        key: nkey,
                        add: vec!["leech".into()],
                        remove: Vec::new(),
                    });
                }
            }
            if out.suspend {
                let k = RecordKey {
                    rtype: CARD,
                    id: card_rid,
                };
                bodies.extend(store.edit_body(&k, vec![(cf::SUSPENDED, enc(&true))])?);
            }
            store.commit_undoable("Answer", bodies, false)?;
            Ok(out)
        })?;
        let StudyNext { queue, next } = self.study_next(filter)?;
        Ok(AnswerResult {
            card_id: card_id.to_string(),
            schedule: out.schedule,
            leeched: out.leeched,
            suspended: out.suspend,
            next,
            counts: queue.counts,
        })
    }

    fn card_flag_edit(
        &mut self,
        label: &str,
        card_ids: &[String],
        f: u32,
        value: Vec<u8>,
    ) -> Result<()> {
        self.atomically(|store| {
            let mut bodies = Vec::new();
            for id in card_ids {
                let k = RecordKey::new(CARD, id.as_str());
                let rec = store
                    .record(&k)?
                    .ok_or_else(|| not_found(format!("card {id}")))?;
                if rec.value(f).unwrap_or(&NULL) != value.as_slice() {
                    bodies.extend(store.edit_body(&k, vec![(f, value.clone())])?);
                }
            }
            store.commit_undoable(label, bodies, true)?;
            Ok(())
        })
    }

    /// Suspends or unsuspends cards (a versioned card field).
    pub fn suspend(&mut self, card_ids: &[String], suspended: bool) -> Result<()> {
        self.card_flag_edit(
            if suspended { "Suspend" } else { "Unsuspend" },
            card_ids,
            cf::SUSPENDED,
            enc(&suspended),
        )
    }

    /// Buries cards until the next day. Burying never changes the schedule.
    pub fn bury(&mut self, card_ids: &[String]) -> Result<()> {
        let day = self.today()?;
        self.card_flag_edit("Bury", card_ids, cf::BURIED_UNTIL, enc(&(day.today + 1)))
    }

    pub fn unbury(&mut self, card_ids: &[String]) -> Result<()> {
        self.card_flag_edit("Unbury", card_ids, cf::BURIED_UNTIL, NULL.to_vec())
    }

    fn schedule_sets(
        &mut self,
        label: &str,
        card_ids: &[String],
        op: ScheduleOp,
        f: impl Fn(&CardRecordView, &Schedule, &DayContext) -> Schedule,
    ) -> Result<()> {
        self.atomically(|store| {
            let day = store.today()?;
            let mut bodies = Vec::new();
            for id in card_ids {
                let l = store.load_card(id)?;
                let s = store.schedule_of(&l.card, l.state.as_ref());
                let n = f(&l.card, &s, &day);
                bodies.push(Body::ScheduleSet {
                    card: RecordId::from(id.as_str()),
                    op,
                    state: codec::encode_schedule(&n),
                });
            }
            store.commit_undoable(label, bodies, true)?;
            Ok(())
        })
    }

    /// Forgets cards: new again at their position. History is kept; a
    /// forgotten card still counts as answered.
    pub fn forget(&mut self, card_ids: &[String], reset_counts: bool) -> Result<()> {
        self.schedule_sets("Forget", card_ids, ScheduleOp::Forget, |c, s, _| {
            sched::forget(s, c.position, reset_counts)
        })
    }

    /// Deletes the review history of cards permanently
    /// (`review_history_delete`, SYNC §5.2): every review and schedule
    /// event of each card. With no live event left, a card is new again
    /// (§7). An explicit learner action that cannot be undone; the undo log
    /// forgets the deleted reviews and schedule changes of these cards.
    pub fn delete_review_history(&mut self, card_ids: &[String]) -> Result<()> {
        self.atomically(|store| {
            let mut cards: Vec<RecordId> = Vec::new();
            let mut events = BTreeSet::new();
            for id in card_ids {
                let rid = RecordId::from(id.as_str());
                if store.record(&RecordKey::new(CARD, id.as_str()))?.is_none() {
                    return Err(not_found(format!("card {id}")));
                }
                events.extend(store.card_events(&rid)?.into_iter().map(|e| e.id));
                if !cards.contains(&rid) {
                    cards.push(rid);
                }
            }
            if cards.is_empty() {
                return Ok(());
            }
            store.atomically(|s| {
                s.commit(
                    vec![Body::ReviewHistoryDelete {
                        cards: cards.clone(),
                    }],
                    false,
                )?;
                s.drop_undo_of(&cards, &events)
            })
        })
    }

    /// Sets due dates (`0` today, a range picks a day per card).
    pub fn set_due(&mut self, card_ids: &[String], spec: DueDateSpec) -> Result<()> {
        spec.validate()?;
        self.schedule_sets(
            "Set due date",
            card_ids,
            ScheduleOp::SetDueDate,
            |c, s, d| sched::set_due_date(&c.id, s, spec, d),
        )
    }

    /// Repositions new cards in the new-card order.
    pub fn reposition(&mut self, card_ids: &[String], spec: RepositionSpec) -> Result<()> {
        self.atomically(|store| {
            let mut selected = Vec::new();
            let mut others = Vec::new();
            let mut views = BTreeMap::new();
            let want: BTreeSet<&str> = card_ids.iter().map(String::as_str).collect();
            for c in store.index()?.cards() {
                let s = &c.queue.schedule;
                if c.status != Status::Live || s.phase != Phase::New {
                    continue;
                }
                let sched::Due::New { position } = s.due else {
                    continue;
                };
                let id = &c.queue.card_id;
                let np = NewPosition {
                    card_id: id.to_string(),
                    position,
                };
                if want.contains(&**id) {
                    selected.push(np)
                } else {
                    others.push(np)
                }
                views.insert(id.clone(), (s.clone(), c.has_schedule));
            }
            let mut bodies = Vec::new();
            for np in sched::reposition(&selected, &others, spec) {
                let (s, has_events) = &views[np.card_id.as_str()];
                let rid = RecordId::from(np.card_id.as_str());
                if *has_events {
                    bodies.push(Body::ScheduleSet {
                        card: rid,
                        op: ScheduleOp::Reposition,
                        state: codec::encode_schedule(&sched::with_position(s, np.position)),
                    });
                } else {
                    bodies.extend(store.edit_body(
                        &RecordKey {
                            rtype: CARD,
                            id: rid,
                        },
                        vec![(cf::POSITION, enc(&np.position))],
                    )?);
                }
            }
            store.commit_undoable("Reposition", bodies, true)?;
            Ok(())
        })
    }
}

/// The cards of a queue request's decks that can be studied, from the
/// index.
pub(crate) fn queue_cards<'a>(ix: &'a StudyIndex, req: &QueueRequest) -> Vec<&'a QueueCard> {
    req.decks
        .iter()
        .flat_map(|d| ix.deck_cards(&d.deck_id))
        .filter(|c| ix.studyable(c))
        .map(|c| &c.queue)
        .collect()
}

/// Compares a typed answer with the expected one (DECK §8 Typed answers).
pub fn compare_typed(typed: &str, expected: &str) -> render::TypedComparison {
    render::compare_typed(typed, expected)
}

/// The longest answer duration that an answer records: one day.
pub const MAX_ANSWER_MS: u32 = 24 * 3600 * 1000;

/// The duration that [`Store::answer`] records. A binding passes a
/// negative number from its platform as a `u32` that wrapped (`-5` becomes
/// 4 294 967 291): any value above `i32::MAX` is such a number and counts
/// as 0. Other values are capped at [`MAX_ANSWER_MS`].
pub fn clamp_duration(duration_ms: u32) -> u32 {
    if duration_ms > i32::MAX as u32 {
        0
    } else {
        duration_ms.min(MAX_ANSWER_MS)
    }
}
