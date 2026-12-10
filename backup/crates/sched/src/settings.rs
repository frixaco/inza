use serde::{Deserialize, Serialize};

use crate::day::DayBoundary;
use crate::error::SchedError;

/// What happens when a card becomes a leech. The card always gets the
/// `leech` tag, as in Anki.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeechAction {
    /// Only tag the note.
    #[default]
    Tag,
    /// Tag the note and suspend the card.
    Suspend,
}

/// The order in which new cards are gathered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewGatherOrder {
    /// Deck by deck, in the order the request lists them; within a deck,
    /// by position (package load order). Anki's default.
    #[default]
    Deck,
    /// By position across all decks.
    PositionAscending,
    /// By position, latest first.
    PositionDescending,
    /// Notes in a random order (stable for the day); siblings stay together.
    RandomNotes,
    /// Cards in a random order (stable for the day).
    RandomCards,
}

/// The order of due reviews and interday learning cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOrder {
    /// Due date, then random (stable for the day). Anki's default.
    #[default]
    DueThenRandom,
    IntervalsAscending,
    IntervalsDescending,
    /// Lowest FSRS retrievability first.
    RetrievabilityAscending,
    /// Random (stable for the day).
    Random,
}

/// How one group of cards is placed relative to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMix {
    /// Spread evenly. Anki's default.
    #[default]
    MixWithReviews,
    AfterReviews,
    BeforeReviews,
}

/// Queue ordering options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QueueOrder {
    pub new_gather: NewGatherOrder,
    pub review_order: ReviewOrder,
    /// Where new cards go relative to reviews.
    pub new_review_mix: ReviewMix,
    /// Where interday learning cards go relative to reviews.
    pub interday_learning_mix: ReviewMix,
}

/// Study options for a deck, with Anki's defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeckPreset {
    pub new_per_day: u32,
    pub reviews_per_day: u32,
    /// Learning steps in minutes.
    pub learning_steps_mins: Vec<f32>,
    /// Relearning steps in minutes.
    pub relearning_steps_mins: Vec<f32>,
    pub maximum_interval_days: u32,
    /// 0.70 to 0.99.
    pub desired_retention: f32,
    /// FSRS parameters. Empty means the fsrs-rs defaults.
    pub fsrs_parameters: Vec<f32>,
    /// Lapses at which a card becomes a leech, then every half of it again.
    /// 0 turns leech detection off.
    pub leech_threshold: u32,
    pub leech_action: LeechAction,
    pub bury_new: bool,
    pub bury_reviews: bool,
    pub bury_interday_learning: bool,
    pub order: QueueOrder,
}

impl Default for DeckPreset {
    fn default() -> Self {
        Self {
            new_per_day: 20,
            reviews_per_day: 200,
            learning_steps_mins: vec![1.0, 10.0],
            relearning_steps_mins: vec![10.0],
            maximum_interval_days: 36_500,
            desired_retention: 0.9,
            fsrs_parameters: Vec::new(),
            leech_threshold: 8,
            leech_action: LeechAction::Tag,
            bury_new: false,
            bury_reviews: false,
            bury_interday_learning: false,
            order: QueueOrder::default(),
        }
    }
}

/// The longest interval and the longest step, in days (Anki's limit).
pub const MAX_INTERVAL_DAYS: u32 = 36_500;

fn invalid(option: &'static str, message: impl Into<String>) -> SchedError {
    SchedError::InvalidOption {
        option,
        message: message.into(),
    }
}

fn check_steps(option: &'static str, mins: &[f32]) -> Result<(), SchedError> {
    let max = (MAX_INTERVAL_DAYS * 1440) as f32;
    match mins
        .iter()
        .find(|m| !(m.is_finite() && **m * 60.0 >= 1.0 && **m <= max))
    {
        Some(m) => Err(invalid(
            option,
            format!("a step must be 1 second to {MAX_INTERVAL_DAYS} days, got {m} minutes"),
        )),
        None => Ok(()),
    }
}

impl DeckPreset {
    /// Checks every option except the FSRS parameters, which sync through
    /// their own event and are checked when the scheduler loads them.
    pub fn validate(&self) -> Result<(), SchedError> {
        crate::memory::check_retention(self.desired_retention)?;
        check_steps("learning_steps_mins", &self.learning_steps_mins)?;
        check_steps("relearning_steps_mins", &self.relearning_steps_mins)?;
        if !(1..=MAX_INTERVAL_DAYS).contains(&self.maximum_interval_days) {
            return Err(invalid(
                "maximum_interval_days",
                format!("must be 1 to {MAX_INTERVAL_DAYS}"),
            ));
        }
        Ok(())
    }
}

/// Per-user study settings. One per account, stored on the server, so
/// "due today" agrees on every device and in MCP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    /// IANA time zone name, such as `Europe/Berlin`.
    pub timezone: String,
    /// The hour (0–23, local time) at which the next day starts. Anki's
    /// default is 4.
    pub day_start_hour: u8,
    /// Learning cards due within this many minutes are shown when nothing
    /// else is left.
    pub learn_ahead_mins: u32,
    /// A daily new-card limit over all decks. `None` for no user limit.
    pub new_per_day: Option<u32>,
    /// A daily review limit over all decks. `None` for no user limit.
    pub reviews_per_day: Option<u32>,
    /// When false (Anki's default), new cards also count against the review
    /// limit and are capped by it.
    pub new_cards_ignore_review_limit: bool,
    /// Spread review due dates within the fuzz range to even out the load.
    pub load_balancing: bool,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            timezone: "UTC".to_string(),
            day_start_hour: 4,
            learn_ahead_mins: 20,
            new_per_day: None,
            reviews_per_day: None,
            new_cards_ignore_review_limit: false,
            load_balancing: true,
        }
    }
}

impl UserSettings {
    /// Checks the time zone and the day start hour.
    pub fn validate(&self) -> Result<(), SchedError> {
        crate::day::day_context(&self.day_boundary(), 0).map(|_| ())
    }

    pub fn day_boundary(&self) -> DayBoundary {
        DayBoundary {
            timezone: self.timezone.clone(),
            day_start_hour: self.day_start_hour,
        }
    }
}
