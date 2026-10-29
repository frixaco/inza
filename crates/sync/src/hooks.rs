//! Hooks for the domain layer. The sync crate is generic over records; the
//! core plugs in validation, FSRS memory replay, the note type field, and
//! media references here.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::event::{Body, Event};
use crate::state::StateRead;
use crate::types::{EventId, FieldId, Hash, RecordId, RecordType};

/// Static facts about record types.
#[derive(Clone, Debug)]
pub struct Schema {
    /// The record type of cards. Reviews and schedule events name a card by
    /// record ID of this type. A review of a deleted card restores the card
    /// record as archived (§7).
    pub card_type: RecordType,
    /// For each record type that has one, the field that holds the record's
    /// type (the note type of a note). If this field changed after the base
    /// version of an edit, the whole edit is one conflict (§6.1).
    pub type_fields: BTreeMap<RecordType, FieldId>,
}

impl Schema {
    pub fn new(card_type: RecordType) -> Schema {
        Schema {
            card_type,
            type_fields: BTreeMap::new(),
        }
    }

    /// Marks `field` as the type field of `rtype`.
    pub fn with_type_field(mut self, rtype: RecordType, field: FieldId) -> Schema {
        self.type_fields.insert(rtype, field);
        self
    }

    pub fn type_field(&self, rtype: RecordType) -> Option<FieldId> {
        self.type_fields.get(&rtype).copied()
    }
}

/// Validates an event on the server (§8.3 step 4, §9.5). The server calls
/// it for every event except `review`, which is never rejected (§7). The
/// sync crate checks structure first (record exists, reserved types, ...).
///
/// The state is the server state just before the event. A `Err(reason)`
/// stores the event with outcome `rejected(reason)`.
pub trait Validator: Send + Sync {
    fn validate(&self, event: &Event, state: &mut dyn StateRead) -> Result<(), String>;
}

/// Accepts every event that passes the structural checks.
#[derive(Clone, Copy, Debug, Default)]
pub struct AllowAll;

impl Validator for AllowAll {
    fn validate(&self, _: &Event, _: &mut dyn StateRead) -> Result<(), String> {
        Ok(())
    }
}

/// A validator from a closure.
pub struct FnValidator<F>(pub F);

impl<F> Validator for FnValidator<F>
where
    F: Fn(&Event, &mut dyn StateRead) -> Result<(), String> + Send + Sync,
{
    fn validate(&self, event: &Event, state: &mut dyn StateRead) -> Result<(), String> {
        (self.0)(event, state)
    }
}

/// Test validator: rejects any field value (in creates, edits, and conflict
/// resolutions) that is equal to one of `bad`.
#[derive(Clone, Debug, Default)]
pub struct RejectValues {
    pub bad: Vec<Vec<u8>>,
}

impl Validator for RejectValues {
    fn validate(&self, event: &Event, _: &mut dyn StateRead) -> Result<(), String> {
        let check = |v: &[u8]| {
            if self.bad.iter().any(|b| b == v) {
                Err("value not allowed".to_string())
            } else {
                Ok(())
            }
        };
        match &event.body {
            Body::RecordCreate { fields, .. } => fields.iter().try_for_each(|(_, v)| check(v)),
            Body::RecordEdit { fields, .. } | Body::ConflictResolve { fields, .. } => {
                fields.iter().try_for_each(|c| check(&c.value))
            }
            _ => Ok(()),
        }
    }
}

/// Test validator: rejects every event of the given kinds.
#[derive(Clone, Debug, Default)]
pub struct RejectKinds(pub Vec<crate::event::Kind>);

impl Validator for RejectKinds {
    fn validate(&self, event: &Event, _: &mut dyn StateRead) -> Result<(), String> {
        if self.0.contains(&event.kind()) {
            Err(format!("{:?} not allowed", event.kind()))
        } else {
            Ok(())
        }
    }
}

/// One live review, input of the memory replay.
#[derive(Clone, Copy, Debug)]
pub struct ReplayReview<'a> {
    pub id: EventId,
    /// `device_time` after the clock guard.
    pub time: i64,
    pub grade: u8,
    pub duration_ms: u32,
    pub state_before: &'a [u8],
    pub state_after: &'a [u8],
}

/// Recomputes the FSRS memory state (stability, difficulty) of a card from
/// its live reviews since the last reset, in `device_time` order (§7). The
/// result is opaque bytes stored with the card state. It must be
/// deterministic: every replica calls it with the same input.
pub trait MemoryReplay: Send + Sync {
    fn replay(&self, card: &RecordId, reviews: &[ReplayReview<'_>]) -> Option<Vec<u8>>;
}

impl<F> MemoryReplay for F
where
    F: Fn(&RecordId, &[ReplayReview<'_>]) -> Option<Vec<u8>> + Send + Sync,
{
    fn replay(&self, card: &RecordId, reviews: &[ReplayReview<'_>]) -> Option<Vec<u8>> {
        self(card, reviews)
    }
}

/// No memory state.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoReplay;

impl MemoryReplay for NoReplay {
    fn replay(&self, _: &RecordId, _: &[ReplayReview<'_>]) -> Option<Vec<u8>> {
        None
    }
}

/// Finds media blob IDs (SHA-256) in a field value, for reference counting
/// on the server (§10).
pub trait MediaRefs: Send + Sync {
    fn refs(&self, rtype: RecordType, field: FieldId, value: &[u8]) -> Vec<Hash>;
}

/// No media references.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoMedia;

impl MediaRefs for NoMedia {
    fn refs(&self, _: RecordType, _: FieldId, _: &[u8]) -> Vec<Hash> {
        Vec::new()
    }
}

/// All hooks together.
#[derive(Clone)]
pub struct Hooks {
    pub schema: Arc<Schema>,
    pub validator: Arc<dyn Validator>,
    pub replay: Arc<dyn MemoryReplay>,
    pub media: Arc<dyn MediaRefs>,
}

impl Hooks {
    /// Permissive hooks: no validation beyond structure, no memory replay,
    /// no media references.
    pub fn new(schema: Schema) -> Hooks {
        Hooks {
            schema: Arc::new(schema),
            validator: Arc::new(AllowAll),
            replay: Arc::new(NoReplay),
            media: Arc::new(NoMedia),
        }
    }

    pub fn with_validator(mut self, v: impl Validator + 'static) -> Hooks {
        self.validator = Arc::new(v);
        self
    }

    pub fn with_replay(mut self, r: impl MemoryReplay + 'static) -> Hooks {
        self.replay = Arc::new(r);
        self
    }

    pub fn with_media(mut self, m: impl MediaRefs + 'static) -> Hooks {
        self.media = Arc::new(m);
        self
    }

    pub fn card_type(&self) -> RecordType {
        self.schema.card_type
    }
}
