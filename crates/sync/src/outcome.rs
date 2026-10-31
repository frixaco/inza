//! Outcomes (§6.4) and conflict records (§6.2).
//!
//! The server stores one outcome with each event. The outcome is final:
//! every replica applies it and no replica runs the §6.1 check again. An
//! outcome holds every decision of the check, so a replica only needs the
//! event body and the outcome.
//!
//! An outcome holds decisions, not values. A conflict lists its fields and
//! the version that won; the values come from the replica's own state and
//! the event body when it applies the event. Every replica applies events
//! in `seq` order, so each builds the same conflict record, and an outcome
//! stays small however large the values are.

use std::collections::HashMap;

use ciborium::value::Value;

use crate::cbor::{self, MapR, MapW, as_array, as_bytes, uint};
use crate::error::{Result, decode_err};
use crate::record::Record;
use crate::types::{
    CONFLICT_TYPE, DeviceId, EventId, FieldId, RecordId, RecordKey, Status, Version,
};

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum OutcomeStatus {
    #[default]
    Applied,
    /// The shared core found the event invalid (§9.5).
    Rejected(String),
    /// A member of a group that is not complete yet (§5.3).
    Pending,
}

/// Kind of a conflict (§6.1–6.3).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum ConflictKind {
    /// Different values for the same fields.
    Field = 0,
    /// The record's type field changed after the base version: the whole
    /// record is one conflict.
    WholeRecord = 1,
    /// Deleted on one device, edited on another (the edit came second).
    EditOnDeleted = 2,
    /// Edited on one device, deleted with a stale base on another.
    StaleDelete = 3,
}

impl ConflictKind {
    pub fn from_u8(v: u8) -> Option<ConflictKind> {
        Some(match v {
            0 => ConflictKind::Field,
            1 => ConflictKind::WholeRecord,
            2 => ConflictKind::EditOnDeleted,
            3 => ConflictKind::StaleDelete,
            _ => return None,
        })
    }
}

/// One field of a conflict: the value that the server kept and the value
/// that lost.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConflictField {
    pub field: FieldId,
    /// The server value (`None`: the field has no value).
    pub current: Option<Vec<u8>>,
    pub current_version: Version,
    /// The value that the event proposed.
    pub proposed: Vec<u8>,
}

/// A conflict created by an event.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConflictInfo {
    /// Index within the event; the conflict ID is
    /// [`conflict_id`](crate::event::conflict_id)`(event, index)`.
    pub index: u16,
    pub target: RecordKey,
    pub kind: ConflictKind,
    /// The conflicting fields, each with the version of the value that the
    /// server kept.
    pub fields: Vec<(FieldId, Version)>,
}

/// The outcome of one event (§6.4).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Outcome {
    pub status: OutcomeStatus,
    /// `device_time` after the clock guard, when the guard changed it (§7).
    pub device_time: Option<i64>,
    /// Fields applied (they get the event's version).
    pub applied: Vec<FieldId>,
    /// New status of the target record, if the status changed.
    pub status_change: Option<Status>,
    /// Conflicts created.
    pub conflicts: Vec<ConflictInfo>,
    /// `conflict_resolve`: the conflict was open and is closed now.
    pub conflict_closed: bool,
    /// On the last event of a group: the final outcomes of the earlier
    /// members. The stored rows of the members keep `pending`: the log
    /// never changes, and every replica applies the whole group when it
    /// reaches the last event, at the last event's `seq`.
    pub group: Vec<GroupOutcome>,
}

/// The final outcome of one earlier member of a group.
///
/// A group is identified by its `group_id` alone. Its members are normally
/// under the device ID of the last event; after a device ID clash (§9.4),
/// the members that the server already stored keep the retired ID, and the
/// rest of the group comes under the new ID.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GroupOutcome {
    /// The member's device ID when it differs from the last event's.
    pub device: Option<DeviceId>,
    pub device_seq: u64,
    pub outcome: Outcome,
}

impl GroupOutcome {
    /// A member under `device`, relative to the last event's device.
    pub fn new(device: DeviceId, end_device: DeviceId, device_seq: u64, outcome: Outcome) -> Self {
        GroupOutcome {
            device: (device != end_device).then_some(device),
            device_seq,
            outcome,
        }
    }

    /// The member's event ID; `end_device` is the device of the last event.
    pub fn id(&self, end_device: DeviceId) -> EventId {
        EventId::new(self.device.unwrap_or(end_device), self.device_seq)
    }
}

impl Outcome {
    pub fn applied() -> Outcome {
        Outcome::default()
    }

    pub fn rejected(reason: impl Into<String>) -> Outcome {
        Outcome {
            status: OutcomeStatus::Rejected(reason.into()),
            ..Outcome::default()
        }
    }

    pub fn pending() -> Outcome {
        Outcome {
            status: OutcomeStatus::Pending,
            ..Outcome::default()
        }
    }

    pub fn is_pending(&self) -> bool {
        self.status == OutcomeStatus::Pending
    }

    /// On a group's last event (under `end_device`): the final outcome of
    /// the member `id`.
    pub fn member(&self, end_device: DeviceId, id: &EventId) -> Option<&Outcome> {
        self.group
            .iter()
            .find(|g| g.id(end_device) == *id)
            .map(|g| &g.outcome)
    }

    /// [`Outcome::member`] for every member, by event ID: one lookup each,
    /// for a group of many members.
    pub fn members(&self, end_device: DeviceId) -> HashMap<EventId, &Outcome> {
        self.group
            .iter()
            .map(|g| (g.id(end_device), &g.outcome))
            .collect()
    }

    pub fn rejection(&self) -> Option<&str> {
        match &self.status {
            OutcomeStatus::Rejected(r) => Some(r),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        let (st, reason) = match &self.status {
            OutcomeStatus::Applied => (0, None),
            OutcomeStatus::Rejected(r) => (1, Some(r.clone())),
            OutcomeStatus::Pending => (2, None),
        };
        let conflicts = self
            .conflicts
            .iter()
            .map(|c| {
                Value::Array(vec![
                    uint(c.index as u64),
                    cbor::key_value(&c.target),
                    uint(c.kind as u64),
                    Value::Array(
                        c.fields
                            .iter()
                            .map(|(f, v)| {
                                Value::Array(vec![uint(*f as u64), cbor::version_value(v)])
                            })
                            .collect(),
                    ),
                ])
            })
            .collect();
        MapW::new()
            .u(0, st)
            .opt(1, reason.map(Value::Text))
            .opt(2, self.device_time.map(cbor::int))
            .arr(3, self.applied.iter().map(|f| uint(*f as u64)).collect())
            .opt(4, self.status_change.map(|s| uint(s as u64)))
            .arr(5, conflicts)
            .flag(6, self.conflict_closed)
            .arr(
                7,
                self.group
                    .iter()
                    .map(|g| {
                        let mut a = vec![uint(g.device_seq), g.outcome.to_value()];
                        if let Some(d) = g.device {
                            a.push(cbor::bytes(&d.0));
                        }
                        Value::Array(a)
                    })
                    .collect(),
            )
            .build()
    }

    pub fn from_value(v: Value) -> Result<Outcome> {
        let mut m = MapR::new(v)?;
        let status = match m.u64(0)? {
            0 => OutcomeStatus::Applied,
            1 => OutcomeStatus::Rejected(m.opt_text(1)?.unwrap_or_default()),
            2 => OutcomeStatus::Pending,
            x => return Err(decode_err(format!("outcome status {x}"))),
        };
        let applied = m
            .arr(3)?
            .iter()
            .map(cbor::u32v)
            .collect::<Result<Vec<_>>>()?;
        let status_change = match m.opt_u64(4)? {
            Some(s) => Some(
                u8::try_from(s)
                    .ok()
                    .and_then(Status::from_u8)
                    .ok_or_else(|| decode_err("status"))?,
            ),
            None => None,
        };
        let mut conflicts = Vec::new();
        for c in m.arr(5)? {
            let a = as_array(c)?;
            let [i, k, kind, fields]: [Value; 4] = a
                .try_into()
                .map_err(|_| decode_err("conflict: expected 4 items"))?;
            let mut fs = Vec::new();
            for f in as_array(fields)? {
                let [fid, ver]: [Value; 2] = as_array(f)?
                    .try_into()
                    .map_err(|_| decode_err("conflict field: expected 2 items"))?;
                fs.push((cbor::u32v(&fid)?, cbor::version(ver)?));
            }
            conflicts.push(ConflictInfo {
                index: cbor::u16v(&i)?,
                target: cbor::key(k)?,
                kind: u8::try_from(cbor::as_u64(&kind)?)
                    .ok()
                    .and_then(ConflictKind::from_u8)
                    .ok_or_else(|| decode_err("conflict kind"))?,
                fields: fs,
            });
        }
        let mut group = Vec::new();
        for g in m.arr(7)? {
            let mut a = as_array(g)?.into_iter();
            let (Some(s), Some(o), d, None) = (a.next(), a.next(), a.next(), a.next()) else {
                return Err(decode_err("group outcome: expected 2 or 3 items"));
            };
            group.push(GroupOutcome {
                device: d.map(cbor::device_id).transpose()?,
                device_seq: cbor::as_u64(&s)?,
                outcome: Outcome::from_value(o)?,
            });
        }
        Ok(Outcome {
            status,
            device_time: m.opt_i64(2)?,
            applied,
            status_change,
            conflicts,
            conflict_closed: m.flag(6)?,
            group,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        cbor::to_bytes(&self.to_value())
    }

    pub fn from_bytes(b: &[u8]) -> Result<Outcome> {
        Outcome::from_value(cbor::from_bytes(b)?)
    }
}

/// Field IDs of a conflict record.
pub mod conflict_field {
    use crate::types::FieldId;
    /// CBOR `[record_type, record_id]` of the target record.
    pub const TARGET: FieldId = 0;
    /// [`ConflictKind`](super::ConflictKind) as an integer.
    pub const KIND: FieldId = 1;
    /// CBOR array of `[field, current|null, current_version, proposed]`.
    pub const FIELDS: FieldId = 2;
    /// CBOR event ID of the event that created the conflict.
    pub const SOURCE: FieldId = 3;
    /// CBOR event ID of the `conflict_resolve` that closed it. Absent while
    /// the conflict is open.
    pub const RESOLVED: FieldId = 4;
}

/// A conflict record, decoded.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConflictView {
    pub id: RecordId,
    pub target: RecordKey,
    pub kind: ConflictKind,
    pub fields: Vec<ConflictField>,
    pub source: EventId,
    pub resolved_by: Option<EventId>,
}

impl ConflictView {
    pub fn is_open(&self) -> bool {
        self.resolved_by.is_none()
    }

    pub fn key(&self) -> RecordKey {
        RecordKey {
            rtype: CONFLICT_TYPE,
            id: self.id.clone(),
        }
    }
}

/// The field values of a new conflict record. `target` is the target
/// record as the event finds it, and `proposed` gives the event's value of
/// a field.
pub fn conflict_record_values<'a>(
    info: &ConflictInfo,
    source: &EventId,
    target: Option<&Record>,
    proposed: impl Fn(FieldId) -> Option<&'a [u8]>,
) -> Result<Vec<(FieldId, Vec<u8>)>> {
    let mut fields = Vec::with_capacity(info.fields.len());
    for &(field, current_version) in &info.fields {
        fields.push(ConflictField {
            field,
            current: target.and_then(|r| r.value(field)).map(<[u8]>::to_vec),
            current_version,
            proposed: proposed(field)
                .ok_or_else(|| decode_err(format!("conflict field {field} not in the event")))?
                .to_vec(),
        });
    }
    let fields = Value::Array(
        fields
            .iter()
            .map(|f| {
                Value::Array(vec![
                    uint(f.field as u64),
                    f.current
                        .as_ref()
                        .map_or(Value::Null, |v| Value::Bytes(v.clone())),
                    cbor::version_value(&f.current_version),
                    Value::Bytes(f.proposed.clone()),
                ])
            })
            .collect(),
    );
    Ok(vec![
        (
            conflict_field::TARGET,
            cbor::enc(cbor::key_value(&info.target)),
        ),
        (conflict_field::KIND, cbor::enc(uint(info.kind as u64))),
        (conflict_field::FIELDS, cbor::enc(fields)),
        (
            conflict_field::SOURCE,
            cbor::enc(cbor::event_id_value(source)),
        ),
    ])
}

/// Decodes a conflict record.
pub fn parse_conflict(id: &RecordId, rec: &Record) -> Result<ConflictView> {
    let get = |f: FieldId| -> Result<Value> {
        cbor::from_bytes(
            rec.value(f)
                .ok_or_else(|| decode_err(format!("conflict field {f}")))?,
        )
    };
    let target = cbor::key(get(conflict_field::TARGET)?)?;
    let kind = u8::try_from(cbor::as_u64(&get(conflict_field::KIND)?)?)
        .ok()
        .and_then(ConflictKind::from_u8)
        .ok_or_else(|| decode_err("conflict kind"))?;
    let mut fields = Vec::new();
    for f in as_array(get(conflict_field::FIELDS)?)? {
        let a = as_array(f)?;
        let [fid, cur, ver, prop]: [Value; 4] =
            a.try_into().map_err(|_| decode_err("conflict field"))?;
        fields.push(ConflictField {
            field: cbor::u32v(&fid)?,
            current: match cur {
                Value::Null => None,
                v => Some(as_bytes(v)?),
            },
            current_version: cbor::version(ver)?,
            proposed: as_bytes(prop)?,
        });
    }
    let source = cbor::event_id(get(conflict_field::SOURCE)?)?;
    let resolved_by = match rec.value(conflict_field::RESOLVED) {
        Some(b) => Some(cbor::event_id(cbor::from_bytes(b)?)?),
        None => None,
    };
    Ok(ConflictView {
        id: id.clone(),
        target,
        kind,
        fields,
        source,
        resolved_by,
    })
}
