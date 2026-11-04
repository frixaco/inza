//! Helpers shared by the integration tests.
#![allow(dead_code)]

use inza_sched::*;

pub mod golden;

pub const MIN: i64 = 60_000;
pub const HOUR: i64 = 60 * MIN;
pub const DAY: i64 = 24 * HOUR;

/// 2026-01-01 12:00 UTC.
pub const T0: i64 = 1_767_268_800_000;
/// The day number of 2026-01-01 (days since 1970-01-01).
pub const DAY0: i32 = 20_454;

pub fn boundary(tz: &str, hour: u8) -> DayBoundary {
    DayBoundary {
        timezone: tz.into(),
        day_start_hour: hour,
    }
}

/// UTC, day starts at 04:00.
pub fn ctx(now_ms: i64) -> DayContext {
    day_context(&boundary("UTC", 4), now_ms).unwrap()
}

pub fn input(
    card: &str,
    s: &Schedule,
    grade: Grade,
    day: DayContext,
    p: &DeckPreset,
) -> AnswerInput {
    AnswerInput {
        card_id: card.into(),
        schedule: s.clone(),
        grade,
        day,
        preset: p.clone(),
        load_balance: None,
    }
}

pub fn answer(card: &str, s: &Schedule, grade: Grade, now_ms: i64, p: &DeckPreset) -> Schedule {
    answer_card(&input(card, s, grade, ctx(now_ms), p))
        .unwrap()
        .schedule
}

pub fn due_day(s: &Schedule) -> i32 {
    match s.due {
        Due::Day { day } => day,
        other => panic!("not due on a day: {other:?}"),
    }
}

pub fn due_ms(s: &Schedule) -> i64 {
    match s.due {
        Due::At { ms } => ms,
        other => panic!("not due at a time: {other:?}"),
    }
}

pub fn memory(stability: f32, difficulty: f32) -> Option<MemoryState> {
    Some(MemoryState {
        stability,
        difficulty,
    })
}

/// A review card answered `elapsed` days before `today`, due today.
pub fn review(today: i32, interval: u32, stability: f32, elapsed: i32) -> Schedule {
    Schedule {
        phase: Phase::Review,
        due: Due::Day { day: today },
        interval_days: interval,
        reps: 4,
        memory: memory(stability, 5.0),
        last_review_day: Some(today - elapsed),
        ..Schedule::new(0)
    }
}

/// Anki's fuzz range (scheduler manual: no fuzz under 2.5 days, then 1 day
/// plus 15% of the days in 2.5–7, 10% in 7–20, and 5% above 20), kept
/// within `minimum..=maximum`, widened by a day when it is a single day
/// above 2.
pub fn anki_fuzz_range(interval: f32, minimum: u32, maximum: u32) -> (u32, u32) {
    let minimum = minimum.min(maximum);
    let interval = interval.clamp(minimum as f32, maximum as f32);
    let delta = if interval < 2.5 {
        0.0
    } else {
        1.0 + 0.15 * (interval.min(7.0) - 2.5)
            + 0.10 * (interval.min(20.0) - 7.0).max(0.0)
            + 0.05 * (interval - 20.0).max(0.0)
    };
    let lower = ((interval - delta).round() as u32).clamp(minimum, maximum);
    let mut upper = ((interval + delta).round() as u32).clamp(minimum, maximum);
    if upper == lower && upper > 2 && upper < maximum {
        upper += 1;
    }
    (lower, upper)
}

pub fn qcard(id: &str, note: &str, deck: &str, s: Schedule) -> QueueCard {
    QueueCard {
        card_id: id.into(),
        note_id: note.into(),
        deck_id: deck.into(),
        tags: Vec::new().into(),
        schedule: s,
        flags: CardFlags::default(),
    }
}

pub fn deck(id: &str, preset: DeckPreset) -> DeckToday {
    DeckToday {
        deck_id: id.into(),
        preset,
        new_done_today: 0,
        reviews_done_today: 0,
    }
}

/// A queue request with its cards.
pub struct Req {
    pub req: QueueRequest,
    pub cards: Vec<QueueCard>,
}

impl std::ops::Deref for Req {
    type Target = QueueRequest;
    fn deref(&self) -> &QueueRequest {
        &self.req
    }
}

impl std::ops::DerefMut for Req {
    fn deref_mut(&mut self) -> &mut QueueRequest {
        &mut self.req
    }
}

pub fn request(cards: Vec<QueueCard>, decks: Vec<DeckToday>, day: DayContext) -> Req {
    Req {
        req: QueueRequest {
            decks,
            tag_filter: vec![],
            user: UserSettings::default(),
            user_new_done_today: 0,
            user_reviews_done_today: 0,
            day,
        },
        cards,
    }
}

pub fn queue(r: &Req) -> StudyQueue {
    build_queue(&r.req, &r.cards)
}

pub fn counts(r: &Req) -> DueCounts {
    build_queue(&r.req, &r.cards).counts
}

pub fn main_ids(q: &StudyQueue) -> Vec<&str> {
    q.main.iter().map(|e| e.card_id.as_str()).collect()
}

/// The flags of a card buried on `day`: until the next day starts.
pub fn bury_flags(day: &DayContext) -> CardFlags {
    CardFlags {
        buried_until_day: Some(day.today + 1),
        ..CardFlags::default()
    }
}
