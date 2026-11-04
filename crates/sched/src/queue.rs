//! The study queue: which cards to study now, in which order, within the
//! daily limits, with sibling burying.
//!
//! The queue is cheap to build. A client builds it again after each answer
//! (the answered card's schedule changed), so it never goes stale.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::actions::is_buried;
use crate::day::DayContext;
use crate::fuzz::hash_bytes;
use crate::memory::current_retrievability;
use crate::settings::{DeckPreset, NewGatherOrder, ReviewMix, ReviewOrder, UserSettings};
use crate::types::{CardFlags, EffectiveDue, Schedule};

/// One card of the selected decks. Siblings share their note ID and tags,
/// and the cards of a deck share its ID, so a caller that keeps every card
/// in memory stores each string once.
#[derive(Debug, Clone, PartialEq)]
pub struct QueueCard {
    pub card_id: Arc<str>,
    /// Cards with the same note ID are siblings.
    pub note_id: Arc<str>,
    pub deck_id: Arc<str>,
    /// The note's tags.
    pub tags: Arc<[String]>,
    pub schedule: Schedule,
    pub flags: CardFlags,
}

/// A deck being studied, with what was already studied in it today.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeckToday {
    pub deck_id: String,
    pub preset: DeckPreset,
    /// New cards answered in this deck today.
    pub new_done_today: u32,
    /// Review and interday learning cards answered in this deck today.
    pub reviews_done_today: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueRequest {
    /// The decks being studied. With several decks, the first deck's
    /// ordering options apply, as Anki uses the selected deck's options.
    pub decks: Vec<DeckToday>,
    /// Study only notes with one of these tags or a child tag (`jlpt`
    /// includes `jlpt/n5`). Empty: all notes. Tags compare exactly.
    pub tag_filter: Vec<String>,
    pub user: UserSettings,
    /// New cards answered today in all decks.
    pub user_new_done_today: u32,
    /// Reviews answered today in all decks.
    pub user_reviews_done_today: u32,
    pub day: DayContext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueEntryKind {
    New,
    /// An intraday learning or relearning step.
    Learning,
    /// A learning or relearning step of a day or more.
    InterdayLearning,
    Review,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueEntry {
    pub card_id: String,
    pub note_id: String,
    pub deck_id: String,
    pub kind: QueueEntryKind,
    /// For intraday learning: when it is due, in Unix milliseconds.
    pub due_ms: Option<i64>,
}

/// The numbers shown on the study screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DueCounts {
    pub new: u32,
    /// Intraday learning due within the learn-ahead limit, plus interday
    /// learning.
    pub learning: u32,
    pub review: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudyQueue {
    /// Intraday learning cards due today, earliest first.
    pub learning: Vec<QueueEntry>,
    /// Interday learning, review, and new cards, in study order.
    pub main: Vec<QueueEntry>,
    pub counts: DueCounts,
    pub learn_ahead_secs: u32,
}

/// True when one of `tags` is a filter tag or a child of one.
pub fn matches_tag_filter(tags: &[String], filter: &[String]) -> bool {
    filter.is_empty()
        || tags.iter().any(|t| {
            filter.iter().any(|f| {
                t == f
                    || (t.len() > f.len()
                        && t.starts_with(f.as_str())
                        && t.as_bytes()[f.len()] == b'/')
            })
        })
}

/// Remaining daily limits.
#[derive(Debug, Clone, Copy)]
struct Limit {
    review: u64,
    new: u64,
    /// New cards also count against the review limit.
    cap_new: bool,
}

impl Limit {
    fn new(
        review: Option<u32>,
        new: Option<u32>,
        review_done: u32,
        new_done: u32,
        ignore: bool,
    ) -> Self {
        let mut review = review
            .map_or(u64::MAX / 2, u64::from)
            .saturating_sub(review_done.into());
        let mut new = new
            .map_or(u64::MAX / 2, u64::from)
            .saturating_sub(new_done.into());
        if !ignore {
            review = review.saturating_sub(new_done.into());
            new = new.min(review);
        }
        Limit {
            review,
            new,
            cap_new: !ignore,
        }
    }

    fn take_review(&mut self) {
        self.review = self.review.saturating_sub(1);
        if self.cap_new {
            self.new = self.new.min(self.review);
        }
    }

    fn take_new(&mut self) {
        self.new = self.new.saturating_sub(1);
    }
}

/// An integer that orders like `f32::total_cmp`.
fn total_order_key(f: f32) -> i64 {
    let b = f.to_bits() as i32;
    i64::from(b ^ (((b >> 31) as u32) >> 1) as i32)
}

fn day_hash(id: &str, today: i32, salt: u8) -> u64 {
    hash_bytes(&[id.as_bytes(), &today.to_le_bytes(), &[salt]])
}

/// Spread `b` evenly through `a`.
fn spread<T>(a: Vec<T>, b: Vec<T>) -> Vec<T> {
    let (alen, blen) = (a.len() as u64, b.len() as u64);
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut ai, mut bi) = (a.into_iter().peekable(), b.into_iter().peekable());
    let (mut i, mut j) = (0u64, 0u64);
    loop {
        let take_a = match (ai.peek().is_some(), bi.peek().is_some()) {
            (true, true) => (i + 1) * (blen + 1) <= (j + 1) * (alen + 1),
            (true, false) => true,
            (false, true) => false,
            (false, false) => break,
        };
        if take_a {
            out.extend(ai.next());
            i += 1;
        } else {
            out.extend(bi.next());
            j += 1;
        }
    }
    out
}

fn mix<T>(reviews: Vec<T>, other: Vec<T>, mode: ReviewMix) -> Vec<T> {
    match mode {
        ReviewMix::MixWithReviews => spread(reviews, other),
        ReviewMix::AfterReviews => reviews.into_iter().chain(other).collect(),
        ReviewMix::BeforeReviews => other.into_iter().chain(reviews).collect(),
    }
}

struct Burying<'a> {
    /// Notes already in the queue.
    seen: HashSet<&'a str>,
    /// Cards answered today, by note.
    answered: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Burying<'a> {
    /// True when the card's note already has a card in the queue or a
    /// sibling answered today. Marks the note as seen.
    fn sibling_seen(&mut self, card: &'a QueueCard) -> bool {
        let answered = self
            .answered
            .get(&*card.note_id)
            .is_some_and(|ids| ids.iter().any(|id| *id != &*card.card_id));
        let seen = !self.seen.insert(&*card.note_id);
        answered || seen
    }
}

fn entry(card: &QueueCard, kind: QueueEntryKind, due_ms: Option<i64>) -> QueueEntry {
    QueueEntry {
        card_id: card.card_id.to_string(),
        note_id: card.note_id.to_string(),
        deck_id: card.deck_id.to_string(),
        kind,
        due_ms,
    }
}

/// Build the study queue of `cards`: the cards of the decks in
/// `req.decks`, without archived cards.
///
/// - Intraday learning cards due before the next day starts are always
///   included and never buried.
/// - Interday learning cards, then reviews, are gathered in the review
///   order and count against the review limits; then new cards in the
///   gather order count against the new limits. Limits apply per deck
///   (preset limit minus today's counts) and per user.
/// - With a burying setting on, a card is left out when a sibling was
///   answered today or is already in the queue. Buried cards do not use up
///   a limit.
/// - Suspended, manually buried, and filtered-out cards are left out.
/// - A card whose schedule is invalid ([`Schedule::validate`]) is not
///   dropped. `phase` decides its kind: a new card that is not due as new
///   is a new card at the end of the new-card order; a learning,
///   relearning, or review card due as new is due today; a review card due
///   at a time is due on the day of that time.
pub fn build_queue<'a>(
    req: &QueueRequest,
    cards: impl IntoIterator<Item = &'a QueueCard>,
) -> StudyQueue {
    let cards: Vec<&QueueCard> = cards.into_iter().collect();
    let day = &req.day;
    let today = day.today;
    let deck_index: HashMap<&str, usize> = req
        .decks
        .iter()
        .enumerate()
        .map(|(i, d)| (d.deck_id.as_str(), i))
        .collect();
    let order = req
        .decks
        .first()
        .map(|d| d.preset.order)
        .unwrap_or_default();

    let mut burying = Burying {
        seen: HashSet::new(),
        answered: HashMap::new(),
    };
    for &c in &cards {
        if c.schedule.last_review_day == Some(today) {
            burying
                .answered
                .entry(&*c.note_id)
                .or_default()
                .push(&*c.card_id);
        }
    }

    let mut intraday = Vec::new();
    let mut interday = Vec::new();
    let mut reviews = Vec::new();
    let mut new = Vec::new();
    for &c in &cards {
        let Some(&deck) = deck_index.get(&*c.deck_id) else {
            continue;
        };
        if c.flags.suspended
            || is_buried(c.flags, today)
            || !matches_tag_filter(&c.tags, &req.tag_filter)
        {
            continue;
        }
        match c.schedule.effective_due(day) {
            EffectiveDue::New { position } => new.push((c, deck, position)),
            EffectiveDue::Intraday { ms } if ms < day.next_day_start_ms => {
                intraday.push((c, ms));
            }
            EffectiveDue::Interday { day: d } if d <= today => interday.push((c, deck, d)),
            EffectiveDue::Review { day: d } if d <= today => reviews.push((c, deck, d)),
            // Not due today.
            EffectiveDue::Intraday { .. }
            | EffectiveDue::Interday { .. }
            | EffectiveDue::Review { .. } => {}
        }
    }

    intraday.sort_by(|a, b| (a.1, &a.0.card_id).cmp(&(b.1, &b.0.card_id)));
    for (c, _) in &intraday {
        burying.seen.insert(&*c.note_id);
    }

    let retrievability = |c: &QueueCard, deck: usize| -> f32 {
        let s = &c.schedule;
        s.memory
            .and_then(|m| {
                current_retrievability(
                    m,
                    s.elapsed_days(today),
                    &req.decks[deck].preset.fsrs_parameters,
                )
                .ok()
            })
            .unwrap_or(1.0)
    };
    // One key per card (the comparison would hash and compute
    // retrievability again for each pair): the order, then a hash of the
    // card and day, then the card ID.
    let review_key = |&(c, deck, due): &(&QueueCard, usize, i32)| -> (i64, u64, Arc<str>) {
        let first = match order.review_order {
            ReviewOrder::DueThenRandom => i64::from(due),
            ReviewOrder::IntervalsAscending => i64::from(c.schedule.interval_days),
            ReviewOrder::IntervalsDescending => -i64::from(c.schedule.interval_days),
            ReviewOrder::RetrievabilityAscending => total_order_key(retrievability(c, deck)),
            ReviewOrder::Random => 0,
        };
        (first, day_hash(&c.card_id, today, b'r'), c.card_id.clone())
    };
    interday.sort_by_cached_key(review_key);
    reviews.sort_by_cached_key(review_key);

    let ignore = req.user.new_cards_ignore_review_limit;
    let mut deck_limits: Vec<Limit> = req
        .decks
        .iter()
        .map(|d| {
            Limit::new(
                Some(d.preset.reviews_per_day),
                Some(d.preset.new_per_day),
                d.reviews_done_today,
                d.new_done_today,
                ignore,
            )
        })
        .collect();
    let mut user_limit = Limit::new(
        req.user.reviews_per_day,
        req.user.new_per_day,
        req.user_reviews_done_today,
        req.user_new_done_today,
        ignore,
    );

    let mut due_entries = [Vec::new(), Vec::new()];
    for (out, cards, kind) in [
        (0, interday, QueueEntryKind::InterdayLearning),
        (1, reviews, QueueEntryKind::Review),
    ] {
        for (c, deck, _) in cards {
            if user_limit.review == 0 {
                break;
            }
            if deck_limits[deck].review == 0 {
                continue;
            }
            let preset = &req.decks[deck].preset;
            let bury = match kind {
                QueueEntryKind::Review => preset.bury_reviews,
                // A step shorter than one day that ends after the day
                // boundary is due on a day, but is never buried (DECK §11).
                _ => preset.bury_interday_learning && c.schedule.step_secs >= 86_400,
            };
            // Mark the note even when burying is off, as Anki does.
            if burying.sibling_seen(c) && bury {
                continue;
            }
            deck_limits[deck].take_review();
            user_limit.take_review();
            due_entries[out].push(entry(c, kind, None));
        }
    }
    let [interday_entries, review_entries] = due_entries;

    // Keys compare by reference: no card ID is copied while sorting.
    match order.new_gather {
        NewGatherOrder::Deck => {
            new.sort_unstable_by(|a, b| (a.1, a.2, &a.0.card_id).cmp(&(b.1, b.2, &b.0.card_id)));
        }
        NewGatherOrder::PositionAscending => {
            new.sort_unstable_by(|a, b| (a.2, a.1, &a.0.card_id).cmp(&(b.2, b.1, &b.0.card_id)));
        }
        NewGatherOrder::PositionDescending => new.sort_unstable_by(|a, b| {
            (Reverse(a.2), a.1, &a.0.card_id).cmp(&(Reverse(b.2), b.1, &b.0.card_id))
        }),
        NewGatherOrder::RandomNotes => new.sort_by_cached_key(|(c, _, pos)| {
            (day_hash(&c.note_id, today, b'n'), *pos, c.card_id.clone())
        }),
        NewGatherOrder::RandomCards => new
            .sort_by_cached_key(|(c, _, _)| (day_hash(&c.card_id, today, b'c'), c.card_id.clone())),
    }
    let mut new_entries = Vec::new();
    for (c, deck, _) in new {
        if user_limit.new == 0 {
            break;
        }
        if deck_limits[deck].new == 0 {
            continue;
        }
        if burying.sibling_seen(c) && req.decks[deck].preset.bury_new {
            continue;
        }
        deck_limits[deck].take_new();
        user_limit.take_new();
        new_entries.push(entry(c, QueueEntryKind::New, None));
    }

    let learn_ahead_secs = req.user.learn_ahead_mins.saturating_mul(60);
    let cutoff = day.now_ms + i64::from(learn_ahead_secs) * 1000;
    let learning: Vec<QueueEntry> = intraday
        .iter()
        .map(|(c, ms)| entry(c, QueueEntryKind::Learning, Some(*ms)))
        .collect();
    let counts = DueCounts {
        new: new_entries.len() as u32,
        learning: (learning
            .iter()
            .filter(|e| e.due_ms.is_some_and(|d| d <= cutoff))
            .count()
            + interday_entries.len()) as u32,
        review: review_entries.len() as u32,
    };
    let main = mix(
        mix(
            review_entries,
            interday_entries,
            order.interday_learning_mix,
        ),
        new_entries,
        order.new_review_mix,
    );
    StudyQueue {
        learning,
        main,
        counts,
        learn_ahead_secs,
    }
}

/// The card to show now: an intraday learning card that is due, else the
/// next card of the main queue, else a learning card due within the
/// learn-ahead limit. `None` when the learner is done for now.
pub fn next_card(queue: &StudyQueue, now_ms: i64) -> Option<QueueEntry> {
    let first_learning = queue.learning.first();
    let due_by = |limit: i64| first_learning.filter(|e| e.due_ms.is_some_and(|d| d <= limit));
    due_by(now_ms)
        .or(queue.main.first())
        .or_else(|| due_by(now_ms + i64::from(queue.learn_ahead_secs) * 1000))
        .cloned()
}

/// New, learning, and review counts of the queue, with limits and burying
/// applied.
pub fn due_counts<'a>(
    req: &QueueRequest,
    cards: impl IntoIterator<Item = &'a QueueCard>,
) -> DueCounts {
    build_queue(req, cards).counts
}
