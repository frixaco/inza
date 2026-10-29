//! Answering a card: the next schedule for a grade, as in Anki's v3
//! scheduler with FSRS. With FSRS, Anki's graduating and easy intervals do
//! not apply; FSRS gives the interval when a card leaves its steps.

use serde::{Deserialize, Serialize};

use crate::day::DayContext;
use crate::error::SchedError;
use crate::fuzz::{
    fuzz_factor, fuzz_range, fuzz_seed, fuzzed_interval, fuzzed_learning_secs,
    minimum_passing_interval,
};
use crate::memory::{
    MemoryNextStates, allow_short_term, current_retrievability, next_memory_states,
};
use crate::settings::{DeckPreset, LeechAction};
use crate::steps::Steps;
use crate::types::{
    Due, Grade, Interval, MemoryState, Phase, ReviewEventData, ReviewKind, Schedule,
};

/// Review load for load balancing (Anki's load balancer). Load balancing
/// applies to intervals of at most 90 days.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LoadBalanceInfo {
    /// Review cards of the same preset due on each day; index 0 is today.
    /// Missing days count as 0.
    pub due_per_day: Vec<u32>,
    /// Days (offsets from today) on which siblings of the card are due.
    /// Used only when the preset buries review siblings, as in Anki.
    pub sibling_due_days: Vec<u32>,
}

/// Input for answering one card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnswerInput {
    pub card_id: String,
    pub schedule: Schedule,
    pub grade: Grade,
    pub day: DayContext,
    pub preset: DeckPreset,
    /// Passed through to the review event.
    pub duration_ms: u32,
    /// `None` turns load balancing off for this answer.
    pub load_balance: Option<LoadBalanceInfo>,
}

/// The result of an answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnswerOutcome {
    pub schedule: Schedule,
    pub event: ReviewEventData,
    /// The card became a leech: add the `leech` tag to its note.
    pub leeched: bool,
    /// Suspend the card (leech action Suspend).
    pub suspend: bool,
}

/// The outcome of each grade, for showing intervals on the buttons.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AllAnswers {
    pub again: AnswerOutcome,
    pub hard: AnswerOutcome,
    pub good: AnswerOutcome,
    pub easy: AnswerOutcome,
}

/// True when `lapses` reaches the threshold, and then every half threshold
/// (rounded up), as in Anki. A threshold of 0 never matches.
pub fn leech_threshold_met(lapses: u32, threshold: u32) -> bool {
    if threshold == 0 || lapses < threshold {
        return false;
    }
    let half = threshold.div_ceil(2).max(1);
    (lapses - threshold).is_multiple_of(half)
}

/// The next state, before it is turned into a [`Schedule`].
enum Next {
    Learn {
        remaining: u32,
        secs: u32,
    },
    Relearn {
        remaining: u32,
        secs: u32,
        review_days: u32,
    },
    Review {
        days: u32,
    },
}

struct Ctx<'a> {
    states: MemoryNextStates,
    factor: f32,
    maximum: u32,
    learn: Steps,
    relearn: Steps,
    short_term: bool,
    load: Option<&'a LoadBalanceInfo>,
    use_siblings: bool,
}

impl Ctx<'_> {
    fn interval(&self, grade: Grade) -> f32 {
        self.states.for_grade(grade).interval_days
    }

    /// Fuzz (or load balance) an interval within `minimum..=maximum`.
    fn fuzz(&self, interval: f32, minimum: u32) -> u32 {
        let minimum = minimum.clamp(1, self.maximum);
        self.balanced(interval, minimum)
            .unwrap_or_else(|| fuzzed_interval(self.factor, interval, minimum, self.maximum))
    }

    fn balanced(&self, interval: f32, minimum: u32) -> Option<u32> {
        const MAX_BALANCED: f32 = 90.0;
        let load = self.load?;
        if interval > MAX_BALANCED || minimum as f32 > MAX_BALANCED {
            return None;
        }
        let (lower, upper) = fuzz_range(interval, minimum, self.maximum);
        let weights: Vec<(u32, f32)> = (lower..=upper)
            .map(|day| {
                let count = load.due_per_day.get(day as usize).copied().unwrap_or(0);
                let weight = if count == 0 {
                    1.0
                } else {
                    (1.0 / count as f32).powf(2.15)
                        * (1.0 / day.max(1) as f32).powi(3)
                        * self.sibling_modifier(day)
                };
                (day, weight)
            })
            .collect();
        let total: f32 = weights.iter().map(|w| w.1).sum();
        if total.is_nan() || total <= 0.0 {
            return None;
        }
        let mut target = self.factor * total;
        for (day, w) in &weights {
            if target < *w {
                return Some(*day);
            }
            target -= w;
        }
        weights.last().map(|w| w.0)
    }

    /// Days near a sibling's due day get less weight.
    fn sibling_modifier(&self, day: u32) -> f32 {
        const BY_DISTANCE: [f32; 6] = [0.000_001, 0.2, 0.4, 0.6, 0.8, 1.0];
        let Some(load) = self.load.filter(|_| self.use_siblings) else {
            return 1.0;
        };
        load.sibling_due_days
            .iter()
            .map(|&s| BY_DISTANCE[(s.abs_diff(day) as usize).min(5)])
            .product()
    }

    /// A card leaves its steps with the FSRS interval for `grade`, or stays
    /// in same-day FSRS learning when it has no steps and the interval is
    /// under half a day.
    fn leave_steps(&self, grade: Grade, steps: &Steps) -> Result<u32, u32> {
        let interval = self.interval(grade);
        if self.short_term && steps.is_empty() && interval < 0.5 {
            Err(((interval * 86_400.0) as u32).max(1))
        } else {
            Ok(self.fuzz(interval.round().max(1.0), 1))
        }
    }

    /// Easy from learning or relearning: at least one day more than Good.
    fn easy_from_steps(&self) -> u32 {
        let good = self.fuzz(self.interval(Grade::Good), 1);
        self.fuzz(self.interval(Grade::Easy).round().max(1.0), good + 1)
    }
}

fn learning_next(remaining: u32, grade: Grade, ctx: &Ctx) -> Next {
    let steps = &ctx.learn;
    let step = match grade {
        Grade::Again => steps.again().map(|secs| Next::Learn {
            remaining: steps.len(),
            secs,
        }),
        Grade::Hard => steps
            .hard(remaining)
            .map(|secs| Next::Learn { remaining, secs }),
        Grade::Good => steps.good(remaining).map(|secs| Next::Learn {
            remaining: steps.remaining_after_good(remaining),
            secs,
        }),
        Grade::Easy => {
            return Next::Review {
                days: ctx.easy_from_steps(),
            };
        }
    };
    step.unwrap_or_else(|| match ctx.leave_steps(grade, steps) {
        Ok(days) => Next::Review { days },
        Err(secs) => Next::Learn { remaining: 0, secs },
    })
}

fn review_next(s: &Schedule, grade: Grade, ctx: &Ctx) -> Next {
    let previous = s.interval_days;
    let passing = |g: Grade, at_least: u32| {
        let ivl = ctx.interval(g);
        ctx.fuzz(
            ivl,
            minimum_passing_interval(ivl, previous, ctx.maximum).max(at_least),
        )
    };
    match grade {
        Grade::Again => {
            // With FSRS, fuzz applies when the card leaves relearning.
            let ivl = ctx.interval(Grade::Again);
            let review_days = (ivl.round().max(1.0) as u32).min(ctx.maximum.max(1));
            if let Some(secs) = ctx.relearn.again() {
                Next::Relearn {
                    remaining: ctx.relearn.len(),
                    secs,
                    review_days,
                }
            } else if ctx.short_term && ivl < 0.5 {
                Next::Relearn {
                    remaining: 0,
                    secs: ((ivl * 86_400.0) as u32).max(1),
                    review_days,
                }
            } else {
                Next::Review { days: review_days }
            }
        }
        Grade::Hard => Next::Review {
            days: passing(Grade::Hard, 1),
        },
        Grade::Good => {
            let hard = passing(Grade::Hard, 1);
            Next::Review {
                days: passing(Grade::Good, hard + 1),
            }
        }
        Grade::Easy => {
            let hard = passing(Grade::Hard, 1);
            let good = passing(Grade::Good, hard + 1);
            Next::Review {
                days: passing(Grade::Easy, good + 1),
            }
        }
    }
}

fn relearning_next(s: &Schedule, grade: Grade, ctx: &Ctx) -> Next {
    let steps = &ctx.relearn;
    let remaining = s.remaining_steps;
    // A relearning card always has an interval; at least 1 also for an
    // invalid stored schedule.
    let review_days = s.interval_days.max(1);
    let step = match grade {
        Grade::Again => steps.again().map(|secs| Next::Relearn {
            remaining: steps.len(),
            secs,
            review_days: (ctx.interval(Grade::Again).round().max(1.0) as u32)
                .min(ctx.maximum.max(1)),
        }),
        Grade::Hard => steps.hard(remaining).map(|secs| Next::Relearn {
            remaining,
            secs,
            review_days,
        }),
        Grade::Good => steps.good(remaining).map(|secs| Next::Relearn {
            remaining: steps.remaining_after_good(remaining),
            secs,
            review_days,
        }),
        Grade::Easy => {
            return Next::Review {
                days: ctx.easy_from_steps(),
            };
        }
    };
    step.unwrap_or_else(|| match ctx.leave_steps(grade, steps) {
        Ok(days) => Next::Review { days },
        Err(secs) => Next::Relearn {
            remaining: 0,
            secs,
            review_days: ctx.fuzz(ctx.interval(grade).round().max(1.0), 1),
        },
    })
}

/// When a learning step of `secs` is due. A step that reaches the next day
/// becomes interday learning, due on a day.
fn learning_due(day: &DayContext, seed: u64, secs: u32) -> Due {
    let until = day.secs_until_next_day();
    if secs >= until {
        Due::Day {
            day: day.today + ((secs - until) / 86_400) as i32 + 1,
        }
    } else {
        Due::At {
            ms: day.now_ms + i64::from(fuzzed_learning_secs(seed, secs)) * 1000,
        }
    }
}

fn outcome_for(input: &AnswerInput, grade: Grade, states: &MemoryNextStates) -> AnswerOutcome {
    let s = &input.schedule;
    let preset = &input.preset;
    let today = input.day.today;
    let seed = fuzz_seed(&input.card_id, s.reps);
    let ctx = Ctx {
        states: *states,
        factor: fuzz_factor(seed),
        maximum: preset.maximum_interval_days.max(1),
        learn: Steps::from_minutes(&preset.learning_steps_mins),
        relearn: Steps::from_minutes(&preset.relearning_steps_mins),
        short_term: allow_short_term(&preset.fsrs_parameters),
        load: input.load_balance.as_ref(),
        use_siblings: preset.bury_reviews,
    };

    let next = match s.phase {
        Phase::New => learning_next(ctx.learn.len(), grade, &ctx),
        Phase::Learning => learning_next(s.remaining_steps, grade, &ctx),
        Phase::Review => review_next(s, grade, &ctx),
        Phase::Relearning => relearning_next(s, grade, &ctx),
    };

    let lapsed = s.phase == Phase::Review && grade == Grade::Again;
    let lapses = s.lapses + u32::from(lapsed);
    let leeched = lapsed && leech_threshold_met(lapses, preset.leech_threshold);
    let memory: MemoryState = states.for_grade(grade).memory;

    let mut after = Schedule {
        reps: s.reps + 1,
        lapses,
        memory: Some(memory),
        last_review_day: Some(today),
        ..s.clone()
    };
    match next {
        Next::Learn { remaining, secs } => {
            after.phase = Phase::Learning;
            after.due = learning_due(&input.day, seed, secs);
            after.interval_days = 0;
            after.step_secs = secs;
            after.remaining_steps = remaining;
        }
        Next::Relearn {
            remaining,
            secs,
            review_days,
        } => {
            after.phase = Phase::Relearning;
            after.due = learning_due(&input.day, seed, secs);
            after.interval_days = review_days;
            after.step_secs = secs;
            after.remaining_steps = remaining;
        }
        Next::Review { days } => {
            after.phase = Phase::Review;
            after.due = Due::Day {
                day: today + days as i32,
            };
            after.interval_days = days;
            after.step_secs = 0;
            after.remaining_steps = 0;
        }
    }

    let elapsed_days = s.elapsed_days(today);
    let retrievability = s
        .memory
        .filter(|_| s.phase != Phase::New)
        .and_then(|m| current_retrievability(m, elapsed_days, &preset.fsrs_parameters).ok());
    let interval = match after.due {
        Due::Day { day } if after.phase != Phase::Review => Interval::Days {
            days: (day - today).max(0) as u32,
        },
        _ => after.interval(),
    };
    let event = ReviewEventData {
        card_id: input.card_id.clone(),
        time_ms: input.day.now_ms,
        grade,
        duration_ms: input.duration_ms,
        kind: ReviewKind::from_phase(s.phase),
        before: s.clone(),
        after: after.clone(),
        interval,
        last_interval: s.interval(),
        elapsed_days,
        retrievability,
        memory_after: Some(memory),
        leeched,
    };
    AnswerOutcome {
        schedule: after,
        event,
        leeched,
        suspend: leeched && preset.leech_action == LeechAction::Suspend,
    }
}

fn memory_states(input: &AnswerInput) -> Result<MemoryNextStates, SchedError> {
    let s = &input.schedule;
    let memory = if s.phase == Phase::New {
        None
    } else {
        s.memory
    };
    next_memory_states(
        memory,
        s.elapsed_days(input.day.today),
        &input.preset.fsrs_parameters,
        input.preset.desired_retention,
    )
}

/// Answer a card with `input.grade`. Returns the new schedule and the review
/// event to store with it.
pub fn answer_card(input: &AnswerInput) -> Result<AnswerOutcome, SchedError> {
    let states = memory_states(input)?;
    Ok(outcome_for(input, input.grade, &states))
}

/// The outcome of every grade, for the answer buttons. `input.grade` is
/// ignored.
pub fn preview_answers(input: &AnswerInput) -> Result<AllAnswers, SchedError> {
    let states = memory_states(input)?;
    Ok(AllAnswers {
        again: outcome_for(input, Grade::Again, &states),
        hard: outcome_for(input, Grade::Hard, &states),
        good: outcome_for(input, Grade::Good, &states),
        easy: outcome_for(input, Grade::Easy, &states),
    })
}
