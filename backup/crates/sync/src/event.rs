//! Events (§5): envelope, kinds, bodies, and their CBOR encoding.
//!
//! A device encodes an event one time ([`Event::encode`]). The outbox keeps
//! these exact bytes and every send uses them. `body_hash` is the BLAKE3 hash
//! of these bytes. Nothing in this crate encodes a stored event again.

use ciborium::value::Value;

use crate::cbor::{self, MapR, MapW, as_array, as_bytes, as_text, uint};
use crate::error::{Result, decode_err};
use crate::types::{
    DeviceId, EventId, FieldId, GroupId, Hash, RecordId, RecordKey, Version, blake3_hash,
};

/// Maximum size of one encoded event, before compression (§8.6).
pub const MAX_EVENT_BYTES: usize = 512 * 1024;

/// Event kinds (§5.2).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
#[repr(u16)]
pub enum Kind {
    Review = 1,
    ReviewUndo = 2,
    ScheduleSet = 3,
    CardRemap = 4,
    ReviewHistoryDelete = 5,
    RecordCreate = 10,
    RecordEdit = 11,
    RecordDelete = 12,
    RecordArchive = 13,
    RecordRestore = 14,
    TagsChange = 15,
    ConflictResolve = 16,
    FsrsParamsSet = 20,
}

impl Kind {
    pub const ALL: [Kind; 13] = [
        Kind::Review,
        Kind::ReviewUndo,
        Kind::ScheduleSet,
        Kind::CardRemap,
        Kind::ReviewHistoryDelete,
        Kind::RecordCreate,
        Kind::RecordEdit,
        Kind::RecordDelete,
        Kind::RecordArchive,
        Kind::RecordRestore,
        Kind::TagsChange,
        Kind::ConflictResolve,
        Kind::FsrsParamsSet,
    ];

    pub fn from_u16(v: u16) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| *k as u16 == v)
    }

    /// The body schema version that this build writes and reads.
    pub fn current_version(self) -> u8 {
        1
    }
}

/// `schedule_set` operations (§5.2).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum ScheduleOp {
    /// Reset: memory state replay starts again after this event.
    Reset = 0,
    /// Forget: like reset.
    Forget = 1,
    SetDueDate = 2,
    Reposition = 3,
}

impl ScheduleOp {
    pub fn from_u8(v: u8) -> Option<ScheduleOp> {
        Some(match v {
            0 => ScheduleOp::Reset,
            1 => ScheduleOp::Forget,
            2 => ScheduleOp::SetDueDate,
            3 => ScheduleOp::Reposition,
            _ => return None,
        })
    }

    /// True when FSRS memory replay starts again after this operation.
    pub fn resets_memory(self) -> bool {
        matches!(self, ScheduleOp::Reset | ScheduleOp::Forget)
    }
}

/// One field change of a `record_edit` or `conflict_resolve`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FieldChange {
    pub field: FieldId,
    /// The version that the device saw.
    pub base: Version,
    /// The new value: opaque CBOR bytes chosen by the domain layer.
    pub value: Vec<u8>,
}

/// Event bodies (§5.2).
#[derive(Clone, PartialEq, Debug)]
pub enum Body {
    Review {
        card: RecordId,
        grade: u8,
        duration_ms: u32,
        /// Opaque schedule state before the review (CBOR bytes).
        state_before: Vec<u8>,
        /// Opaque schedule state after the review (CBOR bytes).
        state_after: Vec<u8>,
    },
    ReviewUndo {
        review: EventId,
    },
    ScheduleSet {
        card: RecordId,
        op: ScheduleOp,
        state: Vec<u8>,
    },
    CardRemap {
        old: RecordId,
        new: RecordId,
    },
    ReviewHistoryDelete {
        cards: Vec<RecordId>,
    },
    RecordCreate {
        key: RecordKey,
        fields: Vec<(FieldId, Vec<u8>)>,
        tags: Vec<String>,
    },
    RecordEdit {
        key: RecordKey,
        /// The version of the record type's "type field" that the device
        /// saw, if the record type has one (§6.1, note type changes).
        type_base: Option<Version>,
        fields: Vec<FieldChange>,
    },
    RecordDelete {
        key: RecordKey,
        base: Version,
    },
    RecordArchive {
        key: RecordKey,
        base: Version,
    },
    RecordRestore {
        key: RecordKey,
        base: Version,
    },
    TagsChange {
        key: RecordKey,
        add: Vec<String>,
        remove: Vec<String>,
    },
    ConflictResolve {
        conflict: RecordId,
        fields: Vec<FieldChange>,
        /// For a "deleted on A, edited on B" conflict: restore the record.
        restore: bool,
    },
    FsrsParamsSet {
        preset: RecordId,
        params: Vec<u8>,
        fsrs_version: String,
    },
}

impl Body {
    /// The value that this event proposes for a field of its target.
    pub fn proposed(&self, field: FieldId) -> Option<&[u8]> {
        match self {
            Body::RecordCreate { fields, .. } => fields
                .iter()
                .find(|(f, _)| *f == field)
                .map(|(_, v)| v.as_slice()),
            Body::RecordEdit { fields, .. } | Body::ConflictResolve { fields, .. } => fields
                .iter()
                .find(|c| c.field == field)
                .map(|c| c.value.as_slice()),
            _ => None,
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            Body::Review { .. } => Kind::Review,
            Body::ReviewUndo { .. } => Kind::ReviewUndo,
            Body::ScheduleSet { .. } => Kind::ScheduleSet,
            Body::CardRemap { .. } => Kind::CardRemap,
            Body::ReviewHistoryDelete { .. } => Kind::ReviewHistoryDelete,
            Body::RecordCreate { .. } => Kind::RecordCreate,
            Body::RecordEdit { .. } => Kind::RecordEdit,
            Body::RecordDelete { .. } => Kind::RecordDelete,
            Body::RecordArchive { .. } => Kind::RecordArchive,
            Body::RecordRestore { .. } => Kind::RecordRestore,
            Body::TagsChange { .. } => Kind::TagsChange,
            Body::ConflictResolve { .. } => Kind::ConflictResolve,
            Body::FsrsParamsSet { .. } => Kind::FsrsParamsSet,
        }
    }

    /// Event IDs that this body refers to. A device rewrites them when it
    /// gives new IDs to its unacked events (§9.4).
    pub fn event_refs_mut(&mut self) -> Vec<&mut EventId> {
        let mut out = Vec::new();
        match self {
            Body::ReviewUndo { review } => out.push(review),
            Body::RecordEdit {
                type_base, fields, ..
            } => {
                if let Some(Version::Event(e)) = type_base {
                    out.push(e);
                }
                for f in fields {
                    if let Version::Event(e) = &mut f.base {
                        out.push(e);
                    }
                }
            }
            Body::RecordDelete { base, .. }
            | Body::RecordArchive { base, .. }
            | Body::RecordRestore { base, .. } => {
                if let Version::Event(e) = base {
                    out.push(e);
                }
            }
            Body::ConflictResolve { fields, .. } => {
                for f in fields {
                    if let Version::Event(e) = &mut f.base {
                        out.push(e);
                    }
                }
            }
            _ => {}
        }
        out
    }

    fn to_value(&self) -> Value {
        fn strs(v: &[String]) -> Vec<Value> {
            v.iter().map(|s| Value::Text(s.clone())).collect()
        }
        fn changes(v: &[FieldChange]) -> Vec<Value> {
            v.iter()
                .map(|c| {
                    Value::Array(vec![
                        uint(c.field as u64),
                        cbor::version_value(&c.base),
                        Value::Bytes(c.value.clone()),
                    ])
                })
                .collect()
        }
        match self {
            Body::Review {
                card,
                grade,
                duration_ms,
                state_before,
                state_after,
            } => MapW::new()
                .b(0, &card.0)
                .u(1, *grade as u64)
                .u(2, *duration_ms as u64)
                .b(3, state_before)
                .b(4, state_after)
                .build(),
            Body::ReviewUndo { review } => MapW::new().v(0, cbor::event_id_value(review)).build(),
            Body::ScheduleSet { card, op, state } => MapW::new()
                .b(0, &card.0)
                .u(1, *op as u64)
                .b(2, state)
                .build(),
            Body::CardRemap { old, new } => MapW::new().b(0, &old.0).b(1, &new.0).build(),
            Body::ReviewHistoryDelete { cards } => MapW::new()
                .v(
                    0,
                    Value::Array(cards.iter().map(|c| Value::Bytes(c.0.clone())).collect()),
                )
                .build(),
            Body::RecordCreate { key, fields, tags } => MapW::new()
                .v(0, cbor::key_value(key))
                .v(
                    1,
                    Value::Array(
                        fields
                            .iter()
                            .map(|(f, v)| {
                                Value::Array(vec![uint(*f as u64), Value::Bytes(v.clone())])
                            })
                            .collect(),
                    ),
                )
                .arr(2, strs(tags))
                .build(),
            Body::RecordEdit {
                key,
                type_base,
                fields,
            } => MapW::new()
                .v(0, cbor::key_value(key))
                .opt(2, type_base.as_ref().map(cbor::version_value))
                .v(3, Value::Array(changes(fields)))
                .build(),
            Body::RecordDelete { key, base }
            | Body::RecordArchive { key, base }
            | Body::RecordRestore { key, base } => MapW::new()
                .v(0, cbor::key_value(key))
                .v(1, cbor::version_value(base))
                .build(),
            Body::TagsChange { key, add, remove } => MapW::new()
                .v(0, cbor::key_value(key))
                .arr(1, strs(add))
                .arr(2, strs(remove))
                .build(),
            Body::ConflictResolve {
                conflict,
                fields,
                restore,
            } => MapW::new()
                .b(0, &conflict.0)
                .v(1, Value::Array(changes(fields)))
                .flag(2, *restore)
                .build(),
            Body::FsrsParamsSet {
                preset,
                params,
                fsrs_version,
            } => MapW::new()
                .b(0, &preset.0)
                .b(1, params)
                .t(2, fsrs_version)
                .build(),
        }
    }

    fn from_value(kind: Kind, v: Value) -> Result<Body> {
        fn strs(v: Vec<Value>) -> Result<Vec<String>> {
            v.into_iter().map(as_text).collect()
        }
        fn changes(v: Vec<Value>) -> Result<Vec<FieldChange>> {
            v.into_iter()
                .map(|c| {
                    let a = as_array(c)?;
                    let [f, b, v]: [Value; 3] = a
                        .try_into()
                        .map_err(|_| decode_err("field change: expected 3 items"))?;
                    Ok(FieldChange {
                        field: cbor::u32v(&f)?,
                        base: cbor::version(b)?,
                        value: as_bytes(v)?,
                    })
                })
                .collect()
        }
        let mut m = MapR::new(v)?;
        Ok(match kind {
            Kind::Review => Body::Review {
                card: RecordId(m.bytes(0)?),
                grade: u8::try_from(m.u64(1)?).map_err(|_| decode_err("grade"))?,
                duration_ms: u32::try_from(m.u64(2)?).map_err(|_| decode_err("duration"))?,
                state_before: m.bytes(3)?,
                state_after: m.bytes(4)?,
            },
            Kind::ReviewUndo => Body::ReviewUndo {
                review: cbor::event_id(m.req(0)?)?,
            },
            Kind::ScheduleSet => Body::ScheduleSet {
                card: RecordId(m.bytes(0)?),
                op: u8::try_from(m.u64(1)?)
                    .ok()
                    .and_then(ScheduleOp::from_u8)
                    .ok_or_else(|| decode_err("schedule op"))?,
                state: m.bytes(2)?,
            },
            Kind::CardRemap => Body::CardRemap {
                old: RecordId(m.bytes(0)?),
                new: RecordId(m.bytes(1)?),
            },
            Kind::ReviewHistoryDelete => Body::ReviewHistoryDelete {
                cards: as_array(m.req(0)?)?
                    .into_iter()
                    .map(cbor::record_id)
                    .collect::<Result<_>>()?,
            },
            Kind::RecordCreate => Body::RecordCreate {
                key: cbor::key(m.req(0)?)?,
                fields: as_array(m.req(1)?)?
                    .into_iter()
                    .map(|f| {
                        let a = as_array(f)?;
                        let [f, v]: [Value; 2] = a
                            .try_into()
                            .map_err(|_| decode_err("field: expected 2 items"))?;
                        Ok((cbor::u32v(&f)?, as_bytes(v)?))
                    })
                    .collect::<Result<_>>()?,
                tags: strs(m.arr(2)?)?,
            },
            Kind::RecordEdit => Body::RecordEdit {
                key: cbor::key(m.req(0)?)?,
                type_base: m.take(2).map(cbor::version).transpose()?,
                fields: changes(as_array(m.req(3)?)?)?,
            },
            Kind::RecordDelete => Body::RecordDelete {
                key: cbor::key(m.req(0)?)?,
                base: cbor::version(m.req(1)?)?,
            },
            Kind::RecordArchive => Body::RecordArchive {
                key: cbor::key(m.req(0)?)?,
                base: cbor::version(m.req(1)?)?,
            },
            Kind::RecordRestore => Body::RecordRestore {
                key: cbor::key(m.req(0)?)?,
                base: cbor::version(m.req(1)?)?,
            },
            Kind::TagsChange => Body::TagsChange {
                key: cbor::key(m.req(0)?)?,
                add: strs(m.arr(1)?)?,
                remove: strs(m.arr(2)?)?,
            },
            Kind::ConflictResolve => Body::ConflictResolve {
                conflict: RecordId(m.bytes(0)?),
                fields: changes(as_array(m.req(1)?)?)?,
                restore: m.flag(2)?,
            },
            Kind::FsrsParamsSet => Body::FsrsParamsSet {
                preset: RecordId(m.bytes(0)?),
                params: m.bytes(1)?,
                fsrs_version: m.text(2)?,
            },
        })
    }
}

/// An event: envelope plus body (§5.1).
#[derive(Clone, PartialEq, Debug)]
pub struct Event {
    pub id: EventId,
    pub kind_version: u8,
    pub device_time: i64,
    pub group_id: Option<GroupId>,
    pub group_end: bool,
    pub body: Body,
}

/// Envelope fields of an event whose body was not decoded, for example an
/// event of a kind that this build does not know.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Envelope {
    pub id: EventId,
    pub kind: u16,
    pub kind_version: u8,
    pub device_time: i64,
    pub group_id: Option<GroupId>,
    pub group_end: bool,
}

impl Event {
    pub fn kind(&self) -> Kind {
        self.body.kind()
    }

    /// Encodes the event. Call this one time per event (§5.1).
    pub fn encode(&self) -> Vec<u8> {
        let v = MapW::new()
            .b(0, &self.id.device.0)
            .u(1, self.id.seq)
            .u(2, self.kind() as u16 as u64)
            .u(3, self.kind_version as u64)
            .i(4, self.device_time)
            .opt(5, self.group_id.map(|g| Value::Bytes(g.to_vec())))
            .flag(6, self.group_end)
            .v(7, self.body.to_value())
            .build();
        cbor::to_bytes(&v)
    }

    /// Decodes the envelope only.
    pub fn decode_envelope(bytes: &[u8]) -> Result<Envelope> {
        let (env, _) = decode_parts(bytes)?;
        Ok(env)
    }

    /// Decodes an event of a known kind and kind version.
    pub fn decode(bytes: &[u8]) -> Result<Event> {
        let (env, body) = decode_parts(bytes)?;
        let kind = Kind::from_u16(env.kind)
            .ok_or_else(|| decode_err(format!("unknown kind {}", env.kind)))?;
        if env.kind_version != kind.current_version() {
            return Err(decode_err(format!(
                "unknown kind_version {}",
                env.kind_version
            )));
        }
        Ok(Event {
            id: env.id,
            kind_version: env.kind_version,
            device_time: env.device_time,
            group_id: env.group_id,
            group_end: env.group_end,
            body: Body::from_value(kind, body)?,
        })
    }
}

fn decode_parts(bytes: &[u8]) -> Result<(Envelope, Value)> {
    let mut m = MapR::new(cbor::from_bytes(bytes)?)?;
    let device = cbor::device_id(m.req(0)?)?;
    let seq = m.u64(1)?;
    if seq == 0 {
        return Err(decode_err("device_seq starts at 1"));
    }
    let kind = u16::try_from(m.u64(2)?).map_err(|_| decode_err("kind out of range"))?;
    let kind_version = u8::try_from(m.u64(3)?).map_err(|_| decode_err("kind_version"))?;
    let device_time = m.i64(4)?;
    let group_id = match m.opt_bytes(5)? {
        Some(g) => Some(
            g.try_into()
                .map_err(|_| decode_err("group id: expected 16 bytes"))?,
        ),
        None => None,
    };
    let group_end = m.flag(6)?;
    if group_end && group_id.is_none() {
        return Err(decode_err("group_end without group_id"));
    }
    let body = m.req(7)?;
    Ok((
        Envelope {
            id: EventId { device, seq },
            kind,
            kind_version,
            device_time,
            group_id,
            group_end,
        },
        body,
    ))
}

/// `body_hash` of encoded event bytes.
pub fn body_hash(bytes: &[u8]) -> Hash {
    blake3_hash(bytes)
}

/// The ID of the conflict number `index` that event `id` created. Stable
/// across server restores, because event IDs are.
pub fn conflict_id(id: &EventId, index: u16) -> RecordId {
    let mut b = id.to_bytes().to_vec();
    b.extend_from_slice(&index.to_be_bytes());
    RecordId(b)
}

/// A device ID helper for tests: a fixed UUID from one byte.
pub fn test_device(n: u8) -> DeviceId {
    let mut b = [0u8; 16];
    b[0] = n;
    b[6] = 0x70;
    DeviceId(b)
}
