//! Learner actions on the schedule: forget, set due date, reposition, bury.
//! Each returns new state; the caller stores it (`schedule_set` events for
//! schedules, card flag edits for bury and suspend).

use serde::{Deserialize, Serialize};

use crate::day::DayContext;
use crate::error::SchedError;
use crate::fuzz::hash_bytes;
use crate::settings::MAX_INTERVAL_DAYS;
use crate::types::{CardFlags, Due, Phase, Schedule};

/// Reset a card to new at `position`. Memory replay starts again after this
/// event (`resets_memory`). With `reset_counts`, reps and lapses go to 0.
/// The card still counts as answered (DECK_DESIGN §11, Cards).
pub fn forget(schedule: &Schedule, position: u32, reset_counts: bool) -> Schedule {
    let mut s = Schedule::new(position);
    if !reset_counts {
        s.reps = schedule.reps;
        s.lapses = schedule.lapses;
    }
    s
}

/// A set-due-date request: a day in `min_days..=max_days` from today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DueDateSpec {
    pub min_days: u32,
    pub max_days: u32,
    /// Also set the interval to the new delay (Anki's `!` suffix).
    pub reset_interval: bool,
}

impl DueDateSpec {
    /// A delay is at most [`MAX_INTERVAL_DAYS`].
    pub fn validate(&self) -> Result<(), SchedError> {
        let most = self.min_days.max(self.max_days);
        if most > MAX_INTERVAL_DAYS {
            return Err(SchedError::InvalidOption {
                option: "due date",
                message: format!("{most} days is more than {MAX_INTERVAL_DAYS}"),
            });
        }
        Ok(())
    }
}

/// Parses the set-due-date syntax, as in Anki: `0` is today, `1` tomorrow,
/// `1-7` a random day in that range, and a `!` suffix (`5!`, `1-7!`) also
/// sets the interval to the delay. A reversed range (`7-1`) is the same
/// range, as in Anki. Whitespace around the text is ignored; whitespace
/// inside it, signs, and other characters are errors. A delay above
/// [`MAX_INTERVAL_DAYS`] is an error. The result is always valid
/// ([`DueDateSpec::validate`]) and has `min_days <= max_days`.
impl std::str::FromStr for DueDateSpec {
    type Err = SchedError;

    fn from_str(text: &str) -> Result<Self, SchedError> {
        let error = |message: String| SchedError::InvalidOption {
            option: "due date",
            message,
        };
        let syntax = || {
            error(format!(
                "expected days from today, such as 0 (today), 1 (tomorrow), 1-7 \
                 (a random day in the range), or 5! (also set the interval); got {text:?}"
            ))
        };
        let s = text.trim();
        let (s, reset_interval) = match s.strip_suffix('!') {
            Some(rest) => (rest, true),
            None => (s, false),
        };
        let days = |part: &str| -> Result<u32, SchedError> {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(syntax());
            }
            match part.parse::<u32>() {
                Ok(n) if n <= MAX_INTERVAL_DAYS => Ok(n),
                _ => Err(error(format!(
                    "{part} days is more than {MAX_INTERVAL_DAYS}"
                ))),
            }
        };
        let (a, b) = match s.split_once('-') {
            Some((a, b)) => (days(a)?, days(b)?),
            None => {
                let n = days(s)?;
                (n, n)
            }
        };
        Ok(DueDateSpec {
            min_days: a.min(b),
            max_days: a.max(b),
            reset_interval,
        })
    }
}

/// Make a card a review card due in `spec` days. The day is chosen
/// deterministically from the card ID and today. The interval becomes the
/// days since the last review plus the delay (as Anki does with FSRS), or
/// the delay when the card was never reviewed or `reset_interval` is set.
/// The memory state does not change. `spec` must be valid
/// ([`DueDateSpec::validate`]).
pub fn set_due_date(
    card_id: &str,
    schedule: &Schedule,
    spec: DueDateSpec,
    day: &DayContext,
) -> Schedule {
    let (lo, hi) = (
        spec.min_days.min(spec.max_days),
        spec.min_days.max(spec.max_days),
    );
    let span = u64::from(hi - lo) + 1;
    let pick = lo + (hash_bytes(&[card_id.as_bytes(), &day.today.to_le_bytes()]) % span) as u32;
    let interval = match schedule.last_review_day {
        Some(last) if !spec.reset_interval => (day.today - last).max(0) as u32 + pick,
        _ => pick,
    }
    .max(1);
    let mut s = schedule.clone();
    if let (Phase::New, Due::New { position }) = (s.phase, s.due) {
        s.new_position = position;
    }
    s.phase = Phase::Review;
    s.due = Due::Day {
        day: day.today + pick as i32,
    };
    s.interval_days = interval;
    s.step_secs = 0;
    s.remaining_steps = 0;
    s
}

/// A new card's position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPosition {
    pub card_id: String,
    pub position: u32,
}

/// How to reposition new cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositionSpec {
    pub start: u32,
    pub step: u32,
    /// Shuffle the selected cards (deterministic for `seed`).
    pub randomize: bool,
    pub seed: u64,
    /// Move other new cards at or after `start` back to make room.
    pub shift_existing: bool,
}

/// Give `selected` new cards positions `start, start + step, …` in their
/// current order (or shuffled). Returns every card whose position changed,
/// including shifted `others` (the other new cards of the deck).
pub fn reposition(
    selected: &[NewPosition],
    others: &[NewPosition],
    spec: RepositionSpec,
) -> Vec<NewPosition> {
    let mut sel: Vec<&NewPosition> = selected.iter().collect();
    if spec.randomize {
        let seed = spec.seed.to_le_bytes();
        sel.sort_by_key(|c| {
            (
                hash_bytes(&[c.card_id.as_bytes(), &seed]),
                c.card_id.clone(),
            )
        });
    } else {
        sel.sort_by(|a, b| (a.position, &a.card_id).cmp(&(b.position, &b.card_id)));
    }
    let step = spec.step.max(1);
    let mut out = Vec::new();
    for (i, c) in sel.iter().enumerate() {
        let position = spec.start.saturating_add((i as u32).saturating_mul(step));
        if position != c.position {
            out.push(NewPosition {
                card_id: c.card_id.clone(),
                position,
            });
        }
    }
    if spec.shift_existing && !sel.is_empty() {
        let by = (sel.len() as u32).saturating_mul(step);
        for c in others {
            if c.position >= spec.start && !selected.iter().any(|s| s.card_id == c.card_id) {
                out.push(NewPosition {
                    card_id: c.card_id.clone(),
                    position: c.position.saturating_add(by),
                });
            }
        }
    }
    out
}

/// Apply a new position to a schedule. Only new cards change.
pub fn with_position(schedule: &Schedule, position: u32) -> Schedule {
    let mut s = schedule.clone();
    if s.phase == Phase::New {
        s.due = Due::New { position };
        s.new_position = position;
    }
    s
}

/// Bury a card until the next day starts. Burying never changes the schedule.
pub fn bury_manually(flags: CardFlags, day: &DayContext) -> CardFlags {
    CardFlags {
        buried_until_day: Some(day.today + 1),
        ..flags
    }
}

pub fn unbury(flags: CardFlags) -> CardFlags {
    CardFlags {
        buried_until_day: None,
        ..flags
    }
}

/// True while a manual bury is in effect.
pub fn is_buried(flags: CardFlags, today: i32) -> bool {
    flags.buried_until_day.is_some_and(|d| today < d)
}
