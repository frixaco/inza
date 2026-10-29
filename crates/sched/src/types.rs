use serde::{Deserialize, Serialize};

use crate::day::DayContext;
use crate::error::SchedError;

fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::New => "new",
        Phase::Learning => "learning",
        Phase::Review => "review",
        Phase::Relearning => "relearning",
    }
}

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

    /// Checks that the fields fit together. Every function of this crate
    /// that returns a `Schedule` returns a valid one when its input is
    /// valid. Sync calls this for the schedule of `review` and
    /// `schedule_set` events.
    ///
    /// | `phase` | `due` | `interval_days` | `step_secs` | `remaining_steps` | `memory`, `last_review_day` |
    /// |---|---|---|---|---|---|
    /// | New | `New`, `position == new_position` | 0 | 0 | 0 | both `None` |
    /// | Learning | `At` or `Day` | 0 | ≥ 1 | any | both `Some` |
    /// | Relearning | `At` or `Day` | ≥ 1 | ≥ 1 | any | both `Some` |
    /// | Review | `Day` | ≥ 1 | 0 | 0 | any (`None` after set due date on a new card) |
    ///
    /// A memory state has a finite stability above 0 and a finite
    /// difficulty in `1..=10`. `remaining_steps` is not checked against the
    /// steps, because the steps are a setting that can change.
    ///
    /// Functions that read schedules from storage or sync (the queue, the
    /// forecast, answering) never drop or reject an invalid one; see
    /// [`crate::build_queue`] for how they treat it.
    pub fn validate(&self) -> Result<(), SchedError> {
        let check = |ok: bool, message: &str| {
            if ok {
                Ok(())
            } else {
                Err(SchedError::InvalidSchedule {
                    message: format!("{} card: {message}", phase_name(self.phase)),
                })
            }
        };
        let answered = self.memory.is_some() && self.last_review_day.is_some();
        match (self.phase, self.due) {
            (Phase::New, Due::New { position }) => {
                check(
                    position == self.new_position,
                    "due position is not new_position",
                )?;
                check(
                    self.interval_days == 0 && self.step_secs == 0 && self.remaining_steps == 0,
                    "has an interval or steps",
                )?;
                check(
                    self.memory.is_none() && self.last_review_day.is_none(),
                    "has a memory state or a last review day",
                )?;
            }
            (Phase::New, _) => check(false, "must be due as new")?,
            (_, Due::New { .. }) => check(false, "only a new card can be due as new")?,
            (Phase::Learning, _) => {
                check(self.interval_days == 0, "has an interval")?;
                check(self.step_secs >= 1, "has no step")?;
                check(answered, "has no memory state or last review day")?;
            }
            (Phase::Relearning, _) => {
                check(self.interval_days >= 1, "has no interval")?;
                check(self.step_secs >= 1, "has no step")?;
                check(answered, "has no memory state or last review day")?;
            }
            (Phase::Review, Due::At { .. }) => check(false, "must be due on a day")?,
            (Phase::Review, Due::Day { .. }) => {
                check(self.interval_days >= 1, "has no interval")?;
                check(
                    self.step_secs == 0 && self.remaining_steps == 0,
                    "has learning steps",
                )?;
            }
        }
        if let Some(m) = self.memory {
            check(
                m.stability.is_finite()
                    && m.stability > 0.0
                    && m.difficulty.is_finite()
                    && (1.0..=10.0).contains(&m.difficulty),
                "memory state out of range",
            )?;
        }
        Ok(())
    }

    /// How the queue and the forecast treat the card. This follows `phase`
    /// and `due`, also for invalid combinations that storage or sync may
    /// still hold, so no card is lost:
    ///
    /// - a new card not due as new: a new card at `new_position`;
    /// - a learning, relearning, or review card due as new: due today;
    /// - a review card due at a time: due on the day of that time.
    pub(crate) fn effective_due(&self, day: &DayContext) -> EffectiveDue {
        match (self.phase, self.due) {
            (Phase::New, Due::New { position }) => EffectiveDue::New { position },
            (Phase::New, _) => EffectiveDue::New {
                position: self.new_position,
            },
            (Phase::Learning | Phase::Relearning, Due::At { ms }) => EffectiveDue::Intraday { ms },
            (Phase::Learning | Phase::Relearning, Due::Day { day }) => {
                EffectiveDue::Interday { day }
            }
            (Phase::Learning | Phase::Relearning, Due::New { .. }) => {
                EffectiveDue::Interday { day: day.today }
            }
            (Phase::Review, Due::Day { day }) => EffectiveDue::Review { day },
            (Phase::Review, Due::At { ms }) => EffectiveDue::Review {
                day: day.day_of_ms(ms),
            },
            (Phase::Review, Due::New { .. }) => EffectiveDue::Review { day: day.today },
        }
    }

    /// Whole days since the last answer, never negative.
    pub fn elapsed_days(&self, today: i32) -> u32 {
        self.last_review_day
            .map_or(0, |d| today.saturating_sub(d).max(0) as u32)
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
                    .map_or(0, |last| day.saturating_sub(last).max(0) as u32),
            },
            (Phase::Learning | Phase::Relearning, _) => Interval::Seconds {
                secs: self.step_secs,
            },
        }
    }
}

/// A card's due state as the queue and the forecast see it
/// ([`Schedule::effective_due`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EffectiveDue {
    New {
        position: u32,
    },
    /// A learning or relearning step due at a time.
    Intraday {
        ms: i64,
    },
    /// A learning or relearning step due on a day.
    Interday {
        day: i32,
    },
    Review {
        day: i32,
    },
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
