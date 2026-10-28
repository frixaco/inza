//! The FSRS optimizer. It runs on every device, including web (WASM).

use fsrs::{ComputeParametersInput, FSRSItem, TrainingConfig, compute_parameters};
use serde::{Deserialize, Serialize};

use crate::day::DayBoundary;
use crate::error::SchedError;
use crate::fuzz::hash_bytes;
use crate::memory::{ReplayReview, fsrs_reviews, model};

/// The optimizer needs at least this many training reviews (reviews on a
/// later day than the previous review of the same card).
pub const MIN_TRAINING_REVIEWS: u32 = 400;

/// The live reviews of one card since its last reset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardHistory {
    pub card_id: String,
    pub reviews: Vec<ReplayReview>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptimizeInput {
    pub histories: Vec<CardHistory>,
    pub boundary: DayBoundary,
    /// The parameters in use. Empty means the defaults.
    pub current_parameters: Vec<f32>,
    pub num_relearning_steps: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptimizeResult {
    /// The new parameters if they improve log loss; else `current_parameters`
    /// unchanged.
    pub parameters: Vec<f32>,
    pub improved: bool,
    pub review_count: u32,
    pub log_loss_before: f32,
    pub log_loss_after: f32,
}

pub fn default_parameters() -> Vec<f32> {
    fsrs::DEFAULT_PARAMETERS.to_vec()
}

/// One training item per review that is on a later day than the card's
/// previous review; each item holds the card's history up to that review.
fn training_items(
    histories: &[CardHistory],
    boundary: &DayBoundary,
) -> Result<(Vec<FSRSItem>, Vec<i64>), SchedError> {
    let mut items = Vec::new();
    let mut ids = Vec::new();
    for h in histories {
        let reviews = fsrs_reviews(&h.reviews, boundary)?;
        let card = hash_bytes(&[h.card_id.as_bytes()]) as i64;
        for i in 1..reviews.len() {
            if reviews[i].delta_t > 0 {
                items.push(FSRSItem {
                    reviews: reviews[..=i].to_vec(),
                });
                ids.push(card);
            }
        }
    }
    Ok((items, ids))
}

/// The number of reviews the optimizer can train on.
pub fn training_review_count(
    histories: &[CardHistory],
    boundary: &DayBoundary,
) -> Result<u32, SchedError> {
    Ok(training_items(histories, boundary)?.0.len() as u32)
}

/// Train FSRS parameters from review history. The new parameters are kept
/// only if their log loss is lower than that of the current parameters.
pub fn optimize_parameters(input: &OptimizeInput) -> Result<OptimizeResult, SchedError> {
    let (items, card_ids) = training_items(&input.histories, &input.boundary)?;
    let review_count = items.len() as u32;
    if review_count < MIN_TRAINING_REVIEWS {
        return Err(SchedError::NotEnoughReviews {
            have: review_count,
            need: MIN_TRAINING_REVIEWS,
        });
    }
    let current = model(&input.current_parameters)?;
    let trained = compute_parameters(ComputeParametersInput {
        train_set: items.clone(),
        card_ids: Some(card_ids),
        progress: None,
        enable_short_term: true,
        num_relearning_steps: Some(input.num_relearning_steps as usize),
        training_config: Some(TrainingConfig {
            num_epochs: 8,
            ..TrainingConfig::default()
        }),
    })?;
    let candidate = model(&trained)?;
    let log_loss_before = current.evaluate(items.clone(), |_| true)?.log_loss;
    let log_loss_after = candidate.evaluate(items, |_| true)?.log_loss;
    let improved = log_loss_after < log_loss_before;
    Ok(OptimizeResult {
        parameters: if improved {
            trained
        } else {
            input.current_parameters.clone()
        },
        improved,
        review_count,
        log_loss_before,
        log_loss_after,
    })
}
