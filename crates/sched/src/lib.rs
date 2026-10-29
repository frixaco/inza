//! inza-sched: scheduling and study-queue logic for Inza.
//!
//! Everything here is a pure, deterministic function. Nothing reads a clock,
//! a random source, or storage: the caller passes the current time
//! (`now_ms`), the day ([`DayContext`]), and the card data. The same inputs
//! give the same outputs on every platform, including WASM, so a review
//! computed on one device never has to be computed again by sync
//! (SYNC_DESIGN §7). Only the FSRS memory state is recomputed by replay.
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
//! - Sync §7: [`derive_card_state`].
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
mod events;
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
pub use events::{
    DerivedCardState, EventId, ScheduleEvent, ScheduleEventKind, derive_card_state,
    replay_reviews_from_events,
};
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
    build_queue, due_counts, matches_tag_filter, next_card,
};
pub use settings::{
    DeckPreset, LeechAction, MAX_INTERVAL_DAYS, NewGatherOrder, QueueOrder, ReviewMix, ReviewOrder,
    UserSettings,
};
pub use stats::{ForecastDay, RetentionReview, TrueRetention, forecast, true_retention};
pub use types::{
    CardFlags, Due, Grade, Interval, MemoryState, Phase, ReviewEventData, ReviewKind, Schedule,
};
