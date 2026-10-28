//! Schedule state from the event log (SYNC_DESIGN §7). Used after sync and
//! after an undo.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::day::DayBoundary;
use crate::error::SchedError;
use crate::memory::{ReplayReview, replay_memory};
use crate::types::{Grade, MemoryState, Schedule};

/// The order key of an event: `(device_time, device_id, device_seq)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventId {
    /// After the server's clock guard.
    pub device_time_ms: i64,
    /// The device UUID in one canonical text form (lowercase, hyphenated) on
    /// every device, so all replicas compare it the same way.
    pub device_id: String,
    pub device_seq: u64,
}

impl Ord for EventId {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.device_time_ms, &self.device_id, self.device_seq).cmp(&(
            other.device_time_ms,
            &other.device_id,
            other.device_seq,
        ))
    }
}

impl PartialOrd for EventId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// What a schedule event did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleEventKind {
    /// A `review` event with the schedule stored after the answer.
    Review { grade: Grade, after: Schedule },
    /// A `schedule_set` event: reset, forget, set due date, or reposition.
    /// `resets_memory` is true for reset and forget: memory replay starts
    /// after it.
    Set {
        after: Schedule,
        resets_memory: bool,
    },
}

/// One `review` or `schedule_set` event of a card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleEvent {
    pub id: EventId,
    pub kind: ScheduleEventKind,
    /// True when a `review_undo` removed this review.
    pub undone: bool,
}

/// A card's schedule and memory state, derived from its events.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DerivedCardState {
    /// `schedule.memory` is the replayed memory state.
    pub schedule: Schedule,
    pub memory: Option<MemoryState>,
}

fn live_sorted(events: &[ScheduleEvent]) -> Vec<&ScheduleEvent> {
    let mut live: Vec<&ScheduleEvent> = events.iter().filter(|e| !e.undone).collect();
    live.sort_by(|a, b| a.id.cmp(&b.id));
    live
}

/// The live reviews since the last reset, in event order.
pub fn replay_reviews_from_events(events: &[ScheduleEvent]) -> Vec<ReplayReview> {
    let live = live_sorted(events);
    let start = live
        .iter()
        .rposition(|e| {
            matches!(
                e.kind,
                ScheduleEventKind::Set {
                    resets_memory: true,
                    ..
                }
            )
        })
        .map_or(0, |i| i + 1);
    live[start..]
        .iter()
        .filter_map(|e| match &e.kind {
            ScheduleEventKind::Review { grade, .. } => Some(ReplayReview {
                time_ms: e.id.device_time_ms,
                grade: *grade,
            }),
            ScheduleEventKind::Set { .. } => None,
        })
        .collect()
}

/// The card's state from its events:
///
/// - The schedule comes from the live event with the highest
///   `(device_time, device_id, device_seq)`. Its stored schedule is used as
///   is, so fuzz and load balancing do not run again.
/// - The memory state is replayed from the live reviews since the last reset.
/// - With no live event, the card is new at `new_position`.
pub fn derive_card_state(
    events: &[ScheduleEvent],
    new_position: u32,
    boundary: &DayBoundary,
    params: &[f32],
) -> Result<DerivedCardState, SchedError> {
    let live = live_sorted(events);
    let Some(last) = live.last() else {
        return Ok(DerivedCardState {
            schedule: Schedule::new(new_position),
            memory: None,
        });
    };
    let mut schedule = match &last.kind {
        ScheduleEventKind::Review { after, .. } | ScheduleEventKind::Set { after, .. } => {
            after.clone()
        }
    };
    let reviews = replay_reviews_from_events(events);
    let memory = replay_memory(&reviews, boundary, params)?;
    schedule.memory = memory;
    Ok(DerivedCardState { schedule, memory })
}
