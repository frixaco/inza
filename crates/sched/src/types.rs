use serde::{Deserialize, Serialize};

/// The learner's answer. Keys 1–4 in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    Again,
    Hard,
    Good,
    Easy,
}

impl Grade {
    pub const ALL: [Grade; 4] = [Grade::Again, Grade::Hard, Grade::Good, Grade::Easy];

    /// FSRS rating: 1 = Again … 4 = Easy.
    pub fn as_number(self) -> u32 {
        match self {
            Grade::Again => 1,
            Grade::Hard => 2,
            Grade::Good => 3,
            Grade::Easy => 4,
        }
    }

    pub fn from_number(n: u32) -> Option<Grade> {
        match n {
            1 => Some(Grade::Again),
            2 => Some(Grade::Hard),
            3 => Some(Grade::Good),
            4 => Some(Grade::Easy),
            _ => None,
        }
    }

    /// True for every grade except Again.
    pub fn passed(self) -> bool {
        self != Grade::Again
    }
}

/// Card state, as in Anki.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    New,
    Learning,
    Review,
    Relearning,
}

/// When a card is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Due {
    /// A new card. Lower positions are studied first (package load order).
    New { position: u32 },
    /// An intraday learning step: due at this Unix time in milliseconds.
    At { ms: i64 },
    /// Due on this day number (see [`crate::day_for_timestamp`]).
    Day { day: i32 },
}

/// FSRS memory state.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MemoryState {
    /// Days until retrievability falls to 90%.
    pub stability: f32,
    /// 1 (easy) to 10 (hard).
    pub difficulty: f32,
}

impl From<fsrs::MemoryState> for MemoryState {
    fn from(m: fsrs::MemoryState) -> Self {
        Self {
            stability: m.stability,
            difficulty: m.difficulty,
        }
    }
}

impl From<MemoryState> for fsrs::MemoryState {
    fn from(m: MemoryState) -> Self {
        Self {
            stability: m.stability,
            difficulty: m.difficulty,
        }
    }
}

/// The schedule state of one card. A device stores it with each review
/// event, so sync never computes it again (SYNC_DESIGN §7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub phase: Phase,
    pub due: Due,
    /// Review interval in days. For relearning cards: the interval the card
    /// gets when it leaves relearning. 0 for new and learning cards.
    pub interval_days: u32,
    /// Delay of the current learning or relearning step, in seconds.
    pub step_secs: u32,
    /// Learning or relearning steps left, including the current one.
    pub remaining_steps: u32,
    /// Number of answers. Seeds fuzz together with the card ID.
    pub reps: u32,
    /// Number of times a review card was answered Again.
    pub lapses: u32,
    /// FSRS memory state. `None` for new cards.
    pub memory: Option<MemoryState>,
    /// Day of the last answer. FSRS uses it for elapsed days.
    pub last_review_day: Option<i32>,
    /// The new-card position the card had before it was first answered.
    /// Used to restore the position on forget.
    pub new_position: u32,
}

impl Schedule {
    /// A new card at `position` in the new-card order.
    pub fn new(position: u32) -> Self {
        Self {
            phase: Phase::New,
            due: Due::New { position },
            interval_days: 0,
            step_secs: 0,
            remaining_steps: 0,
            reps: 0,
            lapses: 0,
            memory: None,
            last_review_day: None,
            new_position: position,
        }
    }

    /// Whole days since the last answer, never negative.
    pub fn elapsed_days(&self, today: i32) -> u32 {
        self.last_review_day
            .map_or(0, |d| (today - d).max(0) as u32)
    }

    /// The interval this schedule represents, for a review event.
    pub fn interval(&self) -> Interval {
        match (self.phase, self.due) {
            (Phase::New, _) => Interval::Seconds { secs: 0 },
            (Phase::Review, _) => Interval::Days {
                days: self.interval_days,
            },
            (Phase::Learning | Phase::Relearning, Due::Day { day }) => Interval::Days {
                days: self
                    .last_review_day
                    .map_or(0, |last| (day - last).max(0) as u32),
            },
            (Phase::Learning | Phase::Relearning, _) => Interval::Seconds {
                secs: self.step_secs,
            },
        }
    }
}

/// Card flags that are not part of the schedule. They are versioned record
/// fields in sync, not schedule events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CardFlags {
    pub suspended: bool,
    /// Manually buried: hidden while `today < buried_until_day`.
    pub buried_until_day: Option<i32>,
}

/// An interval for display and review history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "unit", rename_all = "snake_case")]
pub enum Interval {
    Seconds { secs: u32 },
    Days { days: u32 },
}

/// The kind of review, from the state before the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewKind {
    Learning,
    Review,
    Relearning,
}

impl ReviewKind {
    pub(crate) fn from_phase(phase: Phase) -> Self {
        match phase {
            Phase::New | Phase::Learning => ReviewKind::Learning,
            Phase::Review => ReviewKind::Review,
            Phase::Relearning => ReviewKind::Relearning,
        }
    }
}

/// Everything a `review` event stores. The device writes it in the same
/// transaction as the new schedule (DECK_DESIGN §11, Review history).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewEventData {
    pub card_id: String,
    /// The device time of the answer, in Unix milliseconds.
    pub time_ms: i64,
    pub grade: Grade,
    /// Passed through from the caller.
    pub duration_ms: u32,
    pub kind: ReviewKind,
    pub before: Schedule,
    pub after: Schedule,
    /// The new interval.
    pub interval: Interval,
    /// The interval before the answer.
    pub last_interval: Interval,
    /// Days since the previous answer.
    pub elapsed_days: u32,
    /// Retrievability at the time of the answer, when the card had a memory state.
    pub retrievability: Option<f32>,
    pub memory_after: Option<MemoryState>,
    /// True when this answer made the card a leech.
    pub leeched: bool,
}
