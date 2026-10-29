//! Statistics helpers.

use serde::{Deserialize, Serialize};

use crate::actions::is_buried;
use crate::day::DayContext;
use crate::queue::QueueCard;
use crate::types::{EffectiveDue, Grade, ReviewKind};

/// Cards due on one day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ForecastDay {
    pub day: i32,
    pub learning: u32,
    pub review: u32,
}

/// Cards due on each of the next `days` days, starting today. Overdue
/// cards count today. Suspended cards are left out; buried cards count on
/// the day they come back. Daily limits are not applied. Invalid schedules
/// count as [`crate::build_queue`] treats them.
pub fn forecast<'a>(
    cards: impl IntoIterator<Item = &'a QueueCard>,
    day: &DayContext,
    days: u32,
) -> Vec<ForecastDay> {
    let mut out: Vec<ForecastDay> = (0..days)
        .map(|i| ForecastDay {
            day: day.today + i as i32,
            ..Default::default()
        })
        .collect();
    for c in cards {
        if c.flags.suspended {
            continue;
        }
        let (due_day, review) = match c.schedule.effective_due(day) {
            EffectiveDue::New { .. } => continue,
            EffectiveDue::Intraday { ms } => (day.day_of_ms(ms), false),
            EffectiveDue::Interday { day } => (day, false),
            EffectiveDue::Review { day } => (day, true),
        };
        let mut offset = due_day.saturating_sub(day.today).max(0);
        if is_buried(c.flags, day.today) {
            offset = offset.max(
                c.flags
                    .buried_until_day
                    .unwrap_or(day.today)
                    .saturating_sub(day.today),
            );
        }
        if let Some(slot) = out.get_mut(offset as usize) {
            if review {
                slot.review += 1;
            } else {
                slot.learning += 1;
            }
        }
    }
    out
}

/// One review for true retention.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RetentionReview {
    pub time_ms: i64,
    pub grade: Grade,
    pub kind: ReviewKind,
    /// The card's interval before this review.
    pub last_interval_days: u32,
}

/// Pass rate of review cards (not learning or relearning steps), as in
/// Anki. Mature cards have an interval of 21 days or more.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct TrueRetention {
    pub young_passed: u32,
    pub young_failed: u32,
    pub mature_passed: u32,
    pub mature_failed: u32,
    /// Passed / all, or `None` with no reviews.
    pub retention: Option<f32>,
    pub young_retention: Option<f32>,
    pub mature_retention: Option<f32>,
}

/// True retention for reviews with `from_ms <= time_ms < to_ms`.
pub fn true_retention(reviews: &[RetentionReview], from_ms: i64, to_ms: i64) -> TrueRetention {
    let mut t = TrueRetention::default();
    for r in reviews {
        if r.kind != ReviewKind::Review || r.time_ms < from_ms || r.time_ms >= to_ms {
            continue;
        }
        let mature = r.last_interval_days >= 21;
        match (mature, r.grade.passed()) {
            (false, true) => t.young_passed += 1,
            (false, false) => t.young_failed += 1,
            (true, true) => t.mature_passed += 1,
            (true, false) => t.mature_failed += 1,
        }
    }
    let rate = |p: u32, f: u32| (p + f > 0).then(|| p as f32 / (p + f) as f32);
    t.young_retention = rate(t.young_passed, t.young_failed);
    t.mature_retention = rate(t.mature_passed, t.mature_failed);
    t.retention = rate(
        t.young_passed + t.mature_passed,
        t.young_failed + t.mature_failed,
    );
    t
}
