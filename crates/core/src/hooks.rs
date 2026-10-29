//! The `inza-sync` hooks of the Inza domain: validation
//! ([`CoreValidator`]), FSRS memory replay, media references, and the
//! schema.

use inza_sched::{DayBoundary, Grade, ReplayReview as SchedReview, replay_memory};
use inza_sync::hooks::{Hooks, MediaRefs, MemoryReplay, ReplayReview};
use inza_sync::types::{FieldId, Hash, RecordId, RecordType};

use crate::codec::{self, is_null};
use crate::model;
use crate::schema::{self, note as nf};
pub use crate::validate::CoreValidator;

/// The hooks every replica (devices and the server) uses.
pub fn core_hooks() -> Hooks {
    Hooks::new(schema::schema())
        .with_validator(CoreValidator)
        .with_replay(CoreReplay)
        .with_media(CoreMedia)
}

/// FSRS memory replay (§7). The schedule state of each review holds the day
/// of the answer (`last_review_day`, computed with the learner's day
/// boundary when the review was made), so the replay needs no settings and
/// is the same on every replica. It uses the default FSRS parameters; the
/// core replays again with a preset's own parameters when they differ
/// ([`crate::Store::memory_state`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct CoreReplay;

/// Reviews for `inza_sched::replay_memory` from the day numbers stored in
/// the schedule states: day `d` becomes UTC midnight of day `d`.
pub(crate) fn sched_reviews<'a>(
    reviews: impl Iterator<Item = (u8, &'a [u8], i64)>,
) -> Vec<SchedReview> {
    const DAY_MS: i64 = 86_400_000;
    reviews
        .filter_map(|(grade, after, time)| {
            let grade = Grade::from_number(grade as u32)?;
            let day = codec::decode_schedule(after)
                .ok()
                .and_then(|s| s.last_review_day);
            let time_ms = day.map_or(time.div_euclid(DAY_MS) * DAY_MS, |d| d as i64 * DAY_MS);
            Some(SchedReview { time_ms, grade })
        })
        .collect()
}

pub(crate) fn utc_boundary() -> DayBoundary {
    DayBoundary {
        timezone: "UTC".into(),
        day_start_hour: 0,
    }
}

impl MemoryReplay for CoreReplay {
    fn replay(&self, _card: &RecordId, reviews: &[ReplayReview<'_>]) -> Option<Vec<u8>> {
        let r = sched_reviews(reviews.iter().map(|r| (r.grade, r.state_after, r.time)));
        let m = replay_memory(&r, &utc_boundary(), &[]).ok()??;
        Some(codec::encode_memory(&m))
    }
}

/// Media references: the `assets` field of notes (§10).
#[derive(Clone, Copy, Debug, Default)]
pub struct CoreMedia;

impl MediaRefs for CoreMedia {
    fn refs(&self, rtype: RecordType, field: FieldId, value: &[u8]) -> Vec<Hash> {
        if rtype == schema::NOTE && field == nf::ASSETS && !is_null(value) {
            model::asset_hashes(value)
        } else {
            Vec::new()
        }
    }
}
