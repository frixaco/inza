//! The generic replica state: records, card events, remaps, rejections.
//!
//! The sync crate does not know what a field means. A record is a map of
//! field IDs to opaque CBOR values, a tag set, and a status. Card schedule
//! state is derived from card events (§7).

use std::collections::{BTreeMap, BTreeSet};

use crate::event::ScheduleOp;
use crate::types::{EventId, FieldId, RecordId, RecordKey, Seq, Status, Version};

/// One field of a record.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Field {
    /// Opaque CBOR bytes.
    pub value: Vec<u8>,
    /// The `seq` of the last change (or the outbox event, in a local view).
    pub version: Version,
    /// The event that made the last change. The server uses it to match a
    /// base version that names an event instead of a `seq`.
    pub last_event: Option<EventId>,
}

/// A versioned record (§6). A tombstone is a record with status
/// [`Status::Deleted`] that keeps its last contents (§6.3).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Record {
    pub status: Status,
    /// The highest version of its fields, tags, and status.
    pub version: Version,
    pub last_event: Option<EventId>,
    pub fields: BTreeMap<FieldId, Field>,
    pub tags: BTreeSet<String>,
}

impl Default for Record {
    fn default() -> Self {
        Record::new()
    }
}

impl Record {
    pub fn new() -> Record {
        Record {
            status: Status::Live,
            version: Version::ZERO,
            last_event: None,
            fields: BTreeMap::new(),
            tags: BTreeSet::new(),
        }
    }

    pub fn value(&self, f: FieldId) -> Option<&[u8]> {
        self.fields.get(&f).map(|x| x.value.as_slice())
    }
}

/// Kind of a card event.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum CardEventKind {
    Review,
    Schedule(ScheduleOp),
}

impl CardEventKind {
    pub fn code(self) -> u8 {
        match self {
            CardEventKind::Review => 0,
            CardEventKind::Schedule(op) => 1 + op as u8,
        }
    }

    pub fn from_code(c: u8) -> Option<CardEventKind> {
        if c == 0 {
            Some(CardEventKind::Review)
        } else {
            ScheduleOp::from_u8(c - 1).map(CardEventKind::Schedule)
        }
    }
}

/// A `review` or `schedule_set` event as stored in the replica state (§7).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CardEvent {
    pub id: EventId,
    /// Server `seq` of the event; 0 in a local view.
    pub seq: Seq,
    /// The card that owns the event now (after `card_remap`).
    pub card: RecordId,
    pub kind: CardEventKind,
    /// `device_time` after the clock guard.
    pub time: i64,
    pub grade: u8,
    pub duration_ms: u32,
    pub state_before: Vec<u8>,
    /// For a review: the schedule state after it. For `schedule_set`: the
    /// new state.
    pub state: Vec<u8>,
    /// False after `review_undo`.
    pub live: bool,
}

impl CardEvent {
    /// The order of §7: `(device_time, device_id, device_seq)`.
    pub fn order_key(&self) -> (i64, EventId) {
        (self.time, self.id)
    }
}

/// A `card_remap` entry: later events for `old` go to `new`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Remap {
    pub old: RecordId,
    pub new: RecordId,
    pub seq: Seq,
}

/// A rejected event, kept in the confirmed state so that every device shows
/// it in its sync issues list (§9.5).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Rejection {
    pub event: EventId,
    pub seq: Seq,
    pub kind: u16,
    pub reason: String,
}

/// Derived schedule and memory state of a card (§7).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct CardState {
    /// Opaque schedule state of the winning live event. `None`: new card.
    pub schedule: Option<Vec<u8>>,
    /// Output of the memory replay hook.
    pub memory: Option<Vec<u8>>,
    /// The card has at least one live review.
    pub answered: bool,
}

/// Everything in one digest bucket (§9.1).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct BucketContents {
    pub bucket: u8,
    /// Sorted by key.
    pub records: Vec<(RecordKey, Record)>,
    /// Sorted by event ID.
    pub card_events: Vec<CardEvent>,
    /// Sorted by old card ID.
    pub remaps: Vec<Remap>,
    /// Sorted by event ID.
    pub rejections: Vec<Rejection>,
}

impl BucketContents {
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
            && self.card_events.is_empty()
            && self.remaps.is_empty()
            && self.rejections.is_empty()
    }

    /// The digest of this bucket's items.
    pub fn digest(&self, card_type: u16) -> crate::digest::Digest {
        use crate::digest as d;
        let mut out = d::Digest::ZERO;
        for (k, r) in &self.records {
            for t in d::record_terms(k, r) {
                out.add(&t);
            }
        }
        for e in &self.card_events {
            out.add(&d::card_event_term(card_type, e));
        }
        for r in &self.remaps {
            out.add(&d::remap_term(card_type, r));
        }
        for r in &self.rejections {
            out.add(&d::rejection_term(r));
        }
        out
    }

    /// Card IDs that this bucket holds events, remaps, or records of.
    pub fn cards(&self, card_type: u16) -> BTreeSet<RecordId> {
        let mut s = BTreeSet::new();
        for e in &self.card_events {
            s.insert(e.card.clone());
        }
        for r in &self.remaps {
            s.insert(r.old.clone());
        }
        for (k, _) in &self.records {
            if k.rtype == card_type {
                s.insert(k.id.clone());
            }
        }
        s
    }

    /// Record keys that this bucket touches, including card keys.
    pub fn keys(&self, card_type: u16) -> BTreeSet<RecordKey> {
        let mut s: BTreeSet<RecordKey> = self.records.iter().map(|(k, _)| k.clone()).collect();
        for c in self.cards(card_type) {
            s.insert(RecordKey {
                rtype: card_type,
                id: c,
            });
        }
        s
    }
}
