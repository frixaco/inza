//! FSRS memory states through fsrs-rs.

use fsrs::{FSRS, FSRSItem, FSRSReview};
use serde::{Deserialize, Serialize};

use crate::error::SchedError;
use crate::types::{Grade, MemoryState};

/// The pinned fsrs-rs version. `fsrs_params_set` events carry it.
pub const FSRS_VERSION: &str = "6.6.2";

/// One review used for replay and training.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReplayReview {
    /// The day of the review, as the device counted it when it answered
    /// (`last_review_day` of the schedule after the review). Replay uses
    /// these days, never times, so a later change of timezone or day start
    /// does not change past memory states.
    pub day: i32,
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
        return Err(SchedError::InvalidParameters {
            reason: "a value is not a finite number".into(),
        });
    }
    FSRS::new(params).map_err(|e| invalid_parameters(params, e))
}

fn invalid_parameters(params: &[f32], e: fsrs::FSRSError) -> SchedError {
    SchedError::InvalidParameters {
        reason: format!("{} values: {e}", params.len()),
    }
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

/// Reviews in order, with day deltas for fsrs-rs. The first review has
/// delta 0. A day before the previous one counts as the same day.
pub(crate) fn fsrs_reviews(reviews: &[ReplayReview]) -> Vec<FSRSReview> {
    let mut last_day = None;
    reviews
        .iter()
        .map(|r| {
            // In i64: two days far apart (a corrupt or hostile day number)
            // overflow an i32 difference.
            let delta = last_day.map_or(0, |last: i32| {
                (i64::from(r.day) - i64::from(last)).clamp(0, i64::from(u32::MAX)) as u32
            });
            last_day = Some(last_day.map_or(r.day, |last: i32| last.max(r.day)));
            FSRSReview {
                rating: r.grade.as_number(),
                delta_t: delta,
            }
        })
        .collect()
}

/// The memory state after replaying `reviews`, in the order of the log
/// (the live reviews since the last reset; SYNC_DESIGN §7). `None` when
/// there are no reviews.
pub fn replay_memory(
    reviews: &[ReplayReview],
    params: &[f32],
) -> Result<Option<MemoryState>, SchedError> {
    if reviews.is_empty() {
        return Ok(None);
    }
    let item = FSRSItem {
        reviews: fsrs_reviews(reviews),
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
        fsrs::check_and_fill_parameters(params).map_err(|e| invalid_parameters(params, e))?;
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

    /// Found by fuzz/sched_time: an i32 day difference overflowed.
    #[test]
    fn far_apart_days_do_not_overflow() {
        let review = |day| ReplayReview {
            day,
            grade: Grade::Good,
        };
        let reviews = [review(i32::MIN), review(i32::MAX), review(0)];
        let deltas: Vec<u32> = fsrs_reviews(&reviews).iter().map(|r| r.delta_t).collect();
        assert_eq!(deltas, [0, u32::MAX, 0]);
        let m = replay_memory(&reviews, &[]).unwrap().unwrap();
        assert!(m.stability.is_finite() && m.difficulty.is_finite(), "{m:?}");
    }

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
        for value in [0.5, 1.0, 0.6999, 0.9901] {
            assert_eq!(
                next_memory_states(None, 0, &[], value),
                Err(SchedError::InvalidDesiredRetention { value })
            );
        }
        for value in [0.70, 0.99] {
            assert!(next_memory_states(None, 0, &[], value).is_ok(), "{value}");
        }
        assert!(matches!(
            next_memory_states(None, 0, &[1.0, 2.0], 0.9),
            Err(SchedError::InvalidParameters { .. })
        ));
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
}
