//! inza-sched: scheduling and study-queue logic for Inza.
//!
//! Everything here is a pure, deterministic function. Nothing reads a clock,
//! a random source, or storage: the caller passes the current time
//! (`now_ms`), the day ([`DayContext`]), and the card data. A review is
//! computed once on one device and stored; sync never computes it again
//! (SYNC_DESIGN §7). Only the FSRS memory state is recomputed by replay.
//!
//! What "the same" means:
//!
//! - On one platform, the same inputs always give bit-identical outputs.
//! - Across platforms (native targets and WASM), integer logic is exact:
//!   day numbers, time zones, fuzz seeds, steps, limits, burying. FSRS
//!   floats (stability, difficulty, intervals before rounding,
//!   retrievability, so also the retrievability review order) and
//!   load-balancing weights use `powf`/`exp`/`ln`, which differ in the last
//!   bits between platforms (wasm32 uses a libm port). They agree within a
//!   relative error of about 1e-5 (tests/common/golden.rs checks this on
//!   native and in tests/wasm.rs).
//! - So an interval or due day computed from such a float can, in rare
//!   cases where the float is within a few ulps of a rounding edge, differ
//!   by one day between platforms. This never breaks sync, because the
//!   stored schedule is never recomputed, and replayed memory states are
//!   local and not part of the sync digest. Rounding cannot remove this:
//!   any rounding has edges.
//! - [`Schedule::validate`] defines the valid schedules. Every function
//!   that returns a schedule returns a valid one for a valid input.
//!   [`answer_card`], [`set_due_date`], and [`forget`] also repair invalid
//!   combinations of phase, due, interval, and steps; a non-finite memory
//!   state makes [`answer_card`] return an error and [`set_due_date`] keeps
//!   it. The queue and the forecast never drop a card with an invalid
//!   schedule (see [`build_queue`]).
//!
//! Behaviour follows Anki's v3 scheduler with FSRS enabled. No Anki code is
//! used; Anki is only a reference for behaviour.
//!
//! Main entry points:
//!
//! - Day boundary: [`day_context`], [`day_for_timestamp`], [`day_start_ms`].
//! - Answering: [`answer_card`], [`preview_answers`].
//! - Memory state: [`replay_memory`], [`next_memory_states`],
//!   [`current_retrievability`].
//! - Actions: [`forget`], [`set_due_date`], [`reposition`], [`bury_manually`].
//!   Suspend is the `suspended` field of [`CardFlags`].
//! - Study queue: [`build_queue`], [`next_card`], [`due_counts`].
//! - Stats: [`forecast`], [`true_retention`].
//! - Optimizer: [`optimize_parameters`], [`training_review_count`].
//!
//! Types are plain records and enums (strings, integers, floats, vectors,
//! options) so they map directly to UniFFI and wasm-bindgen.

mod actions;
mod answer;
mod day;
mod error;
mod fuzz;
mod memory;
mod optimizer;
mod queue;
mod settings;
mod stats;
mod steps;
mod types;

pub use actions::{
    DueDateSpec, NewPosition, RepositionSpec, bury_manually, forget, is_buried, reposition,
    set_due_date, unbury, with_position,
};
pub use answer::{
    AllAnswers, AnswerInput, AnswerOutcome, LoadBalanceInfo, answer_card, leech_threshold_met,
    preview_answers,
};
pub use day::{DayBoundary, DayContext, day_context, day_for_timestamp, day_start_ms};
pub use error::SchedError;
pub use fuzz::{fuzz_factor, fuzz_seed};
pub use memory::{
    FSRS_VERSION, GradeMemory, MemoryNextStates, ReplayReview, check_parameters,
    current_retrievability, next_memory_states, replay_memory,
};
pub use optimizer::{
    CardHistory, MIN_TRAINING_REVIEWS, OptimizeInput, OptimizeResult, default_parameters,
    optimize_parameters, training_review_count,
};
pub use queue::{
    DeckToday, DueCounts, QueueCard, QueueEntry, QueueEntryKind, QueueRequest, StudyQueue,
    build_queue, build_queue_of, due_counts, matches_tag_filter, next_card,
};
pub use settings::{
    DeckPreset, LeechAction, MAX_INTERVAL_DAYS, NewGatherOrder, QueueOrder, ReviewMix, ReviewOrder,
    UserSettings,
};
pub use stats::{ForecastDay, RetentionReview, TrueRetention, forecast, true_retention};
pub use types::{
    CardFlags, Due, Grade, Interval, MemoryState, Phase, ReviewEventData, ReviewKind, Schedule,
};
