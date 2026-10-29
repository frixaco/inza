//! FSRS memory states through fsrs-rs.

use fsrs::{FSRS, FSRSItem, FSRSReview};
use serde::{Deserialize, Serialize};

use crate::day::{DayBoundary, day_for_timestamp};
use crate::error::SchedError;
use crate::types::{Grade, MemoryState};

/// The pinned fsrs-rs version. `fsrs_params_set` events carry it.
pub const FSRS_VERSION: &str = "6.6.2";

/// One review used for replay and training.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReplayReview {
    /// Device time of the review, in Unix milliseconds.
    pub time_ms: i64,
    pub grade: Grade,
}

/// Memory state and unfuzzed interval after one grade.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GradeMemory {
    pub memory: MemoryState,
    /// FSRS interval in (fractional) days for the desired retention.
    pub interval_days: f32,
}

/// Next memory states for each grade.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MemoryNextStates {
    pub again: GradeMemory,
    pub hard: GradeMemory,
    pub good: GradeMemory,
    pub easy: GradeMemory,
}

impl MemoryNextStates {
    pub fn for_grade(&self, grade: Grade) -> GradeMemory {
        match grade {
            Grade::Again => self.again,
            Grade::Hard => self.hard,
            Grade::Good => self.good,
            Grade::Easy => self.easy,
        }
    }
}

/// Checks FSRS parameters: empty (the defaults) or a set that fsrs-rs
/// accepts.
pub fn check_parameters(params: &[f32]) -> Result<(), SchedError> {
    model(params).map(|_| ())
}

pub(crate) fn model(params: &[f32]) -> Result<FSRS, SchedError> {
    if params.iter().any(|p| !p.is_finite()) {
        return Err(SchedError::InvalidParameters);
    }
    FSRS::new(params).map_err(|_| SchedError::InvalidParameters)
}

pub(crate) fn check_retention(value: f32) -> Result<(), SchedError> {
    if (0.7..=0.99).contains(&value) {
        Ok(())
    } else {
        Err(SchedError::InvalidDesiredRetention { value })
    }
}

/// Whether FSRS may keep a card in short-term (same-day) learning when no
/// steps are set. True for the default parameters, as in Anki.
pub(crate) fn allow_short_term(params: &[f32]) -> bool {
    if params.is_empty() {
        true
    } else if params.len() >= 19 {
        params[17] > 0.0 && params[18] > 0.0
    } else {
        false
    }
}

/// Memory states and intervals for each grade, from the current memory state
/// (`None` for a new card) and the days since the last review.
pub fn next_memory_states(
    memory: Option<MemoryState>,
    elapsed_days: u32,
    params: &[f32],
    desired_retention: f32,
) -> Result<MemoryNextStates, SchedError> {
    check_retention(desired_retention)?;
    let next =
        model(params)?.next_states(memory.map(Into::into), desired_retention, elapsed_days)?;
    let conv = |s: fsrs::ItemState| GradeMemory {
        memory: s.memory.into(),
        interval_days: s.interval,
    };
    Ok(MemoryNextStates {
        again: conv(next.again),
        hard: conv(next.hard),
        good: conv(next.good),
        easy: conv(next.easy),
    })
}

/// Reviews sorted by time, with day deltas for fsrs-rs. The first review
/// has delta 0.
pub(crate) fn fsrs_reviews(
    reviews: &[ReplayReview],
    boundary: &DayBoundary,
) -> Result<Vec<FSRSReview>, SchedError> {
    let mut sorted = reviews.to_vec();
    sorted.sort_by_key(|r| r.time_ms);
    let mut out = Vec::with_capacity(sorted.len());
    let mut last_day = None;
    for r in &sorted {
        let day = day_for_timestamp(boundary, r.time_ms)?;
        let delta = last_day.map_or(0, |last: i32| (day - last).max(0) as u32);
        out.push(FSRSReview {
            rating: r.grade.as_number(),
            delta_t: delta,
        });
        last_day = Some(day);
    }
    Ok(out)
}

/// The memory state after replaying `reviews` (the live reviews since the
/// last reset; SYNC_DESIGN §7). They are sorted by time first. `None` when
/// there are no reviews.
pub fn replay_memory(
    reviews: &[ReplayReview],
    boundary: &DayBoundary,
    params: &[f32],
) -> Result<Option<MemoryState>, SchedError> {
    if reviews.is_empty() {
        return Ok(None);
    }
    let item = FSRSItem {
        reviews: fsrs_reviews(reviews, boundary)?,
    };
    Ok(Some(model(params)?.memory_state(item, None)?.into()))
}

/// Probability of recall after `elapsed_days`.
pub fn current_retrievability(
    memory: MemoryState,
    elapsed_days: u32,
    params: &[f32],
) -> Result<f32, SchedError> {
    let filled =
        fsrs::check_and_fill_parameters(params).map_err(|_| SchedError::InvalidParameters)?;
    let decay = filled.get(20).copied().unwrap_or(fsrs::FSRS6_DEFAULT_DECAY);
    Ok(fsrs::current_retrievability(
        memory.into(),
        elapsed_days as f32,
        decay,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_card_states_match_defaults() {
        let s = next_memory_states(None, 0, &[], 0.9).unwrap();
        assert_eq!(s.again.memory.stability, fsrs::DEFAULT_PARAMETERS[0]);
        assert_eq!(s.easy.memory.stability, fsrs::DEFAULT_PARAMETERS[3]);
        assert!(s.again.interval_days < s.hard.interval_days);
        assert!(s.good.interval_days < s.easy.interval_days);
    }

    #[test]
    fn retention_validated() {
        assert!(next_memory_states(None, 0, &[], 0.5).is_err());
        assert!(next_memory_states(None, 0, &[], 1.0).is_err());
        assert!(next_memory_states(None, 0, &[1.0, 2.0], 0.9).is_err());
    }

    #[test]
    fn retrievability_at_stability_is_90_percent() {
        let m = MemoryState {
            stability: 10.0,
            difficulty: 5.0,
        };
        let r = current_retrievability(m, 10, &[]).unwrap();
        assert!((r - 0.9).abs() < 1e-4, "{r}");
        assert_eq!(current_retrievability(m, 0, &[]).unwrap(), 1.0);
    }

    #[test]
    fn short_term_flag() {
        assert!(allow_short_term(&[]));
        let mut p = fsrs::DEFAULT_PARAMETERS.to_vec();
        assert!(allow_short_term(&p));
        p[17] = 0.0;
        assert!(!allow_short_term(&p));
    }
}
