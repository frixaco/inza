//! Request and response messages (§8.2, §9.1, §11) and their CBOR form.
//!
//! Every message is a CBOR map with integer keys. Event bytes travel as CBOR
//! byte strings, exactly as the device encoded them (§5.1).

use ciborium::value::Value;

use crate::cbor::{self, MapR, MapW, as_array, as_bytes, uint};
use crate::digest::Digest;
use crate::error::{Result, decode_err};
use crate::outcome::Outcome;
use crate::record::{BucketContents, CardEvent, CardEventKind, Field, Record, Rejection, Remap};
use crate::types::{DeviceId, Epoch, EventId, Hash, RecordId, Seq, Status};
use crate::wire::{MAX_BATCH_EVENTS, MAX_RETIRED_IDS};

/// The current protocol version (§9.6). The server supports this version and
/// the one before it.
pub const PROTOCOL_VERSION: u32 = 1;

/// A message with a CBOR form.
pub trait Message: Sized {
    /// The most CBOR data items that a valid message has. A body with more
    /// is refused before it is decoded, so a small compressed body cannot
    /// make the decoder allocate gigabytes (§8.6). Messages that the server
    /// decodes set it; the default does not limit.
    const MAX_ITEMS: usize = usize::MAX;

    fn to_value(&self) -> Value;
    fn from_value(v: Value) -> Result<Self>;

    fn to_cbor(&self) -> Vec<u8> {
        cbor::to_bytes(&self.to_value())
    }

    fn from_cbor(b: &[u8]) -> Result<Self> {
        if Self::MAX_ITEMS != usize::MAX {
            cbor::check_items(b, Self::MAX_ITEMS)?;
        }
        Self::from_value(cbor::from_bytes(b)?)
    }
}

fn epoch_v(e: &Epoch) -> Value {
    Value::Bytes(e.0.to_vec())
}

fn epoch(v: Value) -> Result<Epoch> {
    let b = as_bytes(v)?;
    Ok(Epoch(
        b.try_into()
            .map_err(|_| decode_err("epoch: expected 16 bytes"))?,
    ))
}

fn digest_v(d: &Digest) -> Value {
    Value::Bytes(d.0.to_vec())
}

fn digest(v: Value) -> Result<Digest> {
    Ok(Digest(cbor::as_hash(v)?))
}

/// `POST /v1/sync` request (§8.2).
#[derive(Clone, PartialEq, Debug)]
pub struct SyncRequest {
    pub protocol: u32,
    pub client_version: String,
    pub device_id: DeviceId,
    /// The server epoch that the device knows.
    pub epoch: Option<Epoch>,
    /// Highest `seq` that the device applied.
    pub cursor: Seq,
    /// `body_hash` of the event at `cursor` (zero for cursor 0).
    pub cursor_hash: Hash,
    /// Outbox events, as encoded by the device, in outbox order.
    pub batch: Vec<Vec<u8>>,
    /// Ask for bodies of the requester's own events too. A device sets it
    /// when it lacks the body of one of its own events.
    pub full_bodies: bool,
    /// Device IDs that this install used before a re-identification
    /// (§9.4) and that still have rows in its outbox. The server accepts
    /// batch events under `device_id` and these IDs only (never the server
    /// device ID), and answers with their high `device_seq` for outbox
    /// retention (§9.3).
    pub retired: Vec<DeviceId>,
}

impl Message for SyncRequest {
    /// The map, its keys and scalars, one item per batch event (at most
    /// 10 000, §8.6) and per retired ID, and room for keys of a newer
    /// client.
    const MAX_ITEMS: usize = MAX_BATCH_EVENTS + MAX_RETIRED_IDS + 256;

    fn to_value(&self) -> Value {
        MapW::new()
            .u(0, self.protocol as u64)
            .t(1, &self.client_version)
            .b(2, &self.device_id.0)
            .opt(3, self.epoch.as_ref().map(epoch_v))
            .u(4, self.cursor)
            .b(5, &self.cursor_hash)
            .v(
                6,
                Value::Array(self.batch.iter().map(|b| Value::Bytes(b.clone())).collect()),
            )
            .flag(7, self.full_bodies)
            .arr(8, self.retired.iter().map(|d| cbor::bytes(&d.0)).collect())
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        Ok(SyncRequest {
            protocol: u32::try_from(m.u64(0)?).map_err(|_| decode_err("protocol"))?,
            client_version: m.text(1)?,
            device_id: cbor::device_id(m.req(2)?)?,
            epoch: m.take(3).map(epoch).transpose()?,
            cursor: m.u64(4)?,
            cursor_hash: m.hash(5)?,
            batch: m.arr(6)?.into_iter().map(as_bytes).collect::<Result<_>>()?,
            full_bodies: m.flag(7)?,
            retired: m
                .arr(8)?
                .into_iter()
                .map(cbor::device_id)
                .collect::<Result<_>>()?,
        })
    }
}

/// Result for one sent event (§8.2).
#[derive(Clone, PartialEq, Debug)]
pub enum EventResult {
    Stored { seq: Seq, outcome: Outcome },
    Unsupported,
    Gap,
    DeviceIdClash,
}

/// An event in a response, with its outcome.
#[derive(Clone, PartialEq, Debug)]
pub struct PulledEvent {
    pub seq: Seq,
    pub id: EventId,
    pub body_hash: Hash,
    /// `None` for the requester's own events (§8.2).
    pub bytes: Option<Vec<u8>>,
    pub outcome: Outcome,
}

impl PulledEvent {
    fn to_value(&self) -> Value {
        MapW::new()
            .u(0, self.seq)
            .v(1, cbor::event_id_value(&self.id))
            .b(2, &self.body_hash)
            .opt(3, self.bytes.as_ref().map(|b| Value::Bytes(b.clone())))
            .v(4, self.outcome.to_value())
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        Ok(PulledEvent {
            seq: m.u64(0)?,
            id: cbor::event_id(m.req(1)?)?,
            body_hash: m.hash(2)?,
            bytes: m.opt_bytes(3)?,
            outcome: Outcome::from_value(m.req(4)?)?,
        })
    }
}

/// A normal sync response; also the body of a live message (§8.7).
#[derive(Clone, PartialEq, Debug)]
pub struct SyncOk {
    pub epoch: Epoch,
    /// Equal to the request cursor.
    pub from_cursor: Seq,
    /// Highest `device_seq` that the server has for the requesting device.
    pub device_high_seq: u64,
    /// The same for each ID of the request's `retired` list, in its order.
    pub retired_high: Vec<(DeviceId, u64)>,
    pub results: Vec<(EventId, EventResult)>,
    /// Events after `from_cursor`, in `seq` order.
    pub events: Vec<PulledEvent>,
    /// Highest `seq` in the account.
    pub head: Seq,
    /// Confirmed-state digest at `head`, only when `events` reach `head`.
    pub digest: Option<Digest>,
}

/// Why the server answered `reset` (§9.2).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum ResetReason {
    Epoch = 0,
    CursorHash = 1,
    CursorAhead = 2,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ResetInfo {
    pub epoch: Epoch,
    pub device_high_seq: u64,
    pub head: Seq,
    pub reason: ResetReason,
}

/// The response to [`SyncRequest`].
#[derive(Clone, PartialEq, Debug)]
pub enum SyncResponse {
    Ok(SyncOk),
    /// The server does not have the device's cursor (§9.2). The batch was
    /// not processed.
    Reset(ResetInfo),
    /// The device must install a snapshot first (§11): a new device, or a
    /// cursor older than the log retention. The batch was not processed.
    SnapshotRequired {
        epoch: Epoch,
        head: Seq,
    },
}

impl Message for SyncOk {
    fn to_value(&self) -> Value {
        let results = self
            .results
            .iter()
            .map(|(id, r)| {
                let mut a = vec![cbor::event_id_value(id)];
                match r {
                    EventResult::Stored { seq, outcome } => {
                        a.push(uint(0));
                        a.push(uint(*seq));
                        a.push(outcome.to_value());
                    }
                    EventResult::Unsupported => a.push(uint(1)),
                    EventResult::Gap => a.push(uint(2)),
                    EventResult::DeviceIdClash => a.push(uint(3)),
                }
                Value::Array(a)
            })
            .collect();
        MapW::new()
            .v(0, epoch_v(&self.epoch))
            .u(1, self.from_cursor)
            .u(2, self.device_high_seq)
            .arr(3, results)
            .arr(4, self.events.iter().map(|e| e.to_value()).collect())
            .u(5, self.head)
            .opt(6, self.digest.as_ref().map(digest_v))
            .arr(
                7,
                self.retired_high
                    .iter()
                    .map(|(d, s)| Value::Array(vec![cbor::bytes(&d.0), uint(*s)]))
                    .collect(),
            )
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        let mut results = Vec::new();
        for r in m.arr(3)? {
            let mut a = as_array(r)?.into_iter();
            let id = cbor::event_id(a.next().ok_or_else(|| decode_err("result"))?)?;
            let code = cbor::as_u64(&a.next().ok_or_else(|| decode_err("result"))?)?;
            let res = match code {
                0 => {
                    let seq = cbor::as_u64(&a.next().ok_or_else(|| decode_err("result seq"))?)?;
                    let outcome =
                        Outcome::from_value(a.next().ok_or_else(|| decode_err("result outcome"))?)?;
                    EventResult::Stored { seq, outcome }
                }
                1 => EventResult::Unsupported,
                2 => EventResult::Gap,
                3 => EventResult::DeviceIdClash,
                x => return Err(decode_err(format!("result code {x}"))),
            };
            results.push((id, res));
        }
        Ok(SyncOk {
            epoch: epoch(m.req(0)?)?,
            from_cursor: m.u64(1)?,
            device_high_seq: m.u64(2)?,
            results,
            events: m
                .arr(4)?
                .into_iter()
                .map(PulledEvent::from_value)
                .collect::<Result<_>>()?,
            head: m.u64(5)?,
            digest: m.take(6).map(digest).transpose()?,
            retired_high: m
                .arr(7)?
                .into_iter()
                .map(|v| {
                    let [d, s]: [Value; 2] = as_array(v)?
                        .try_into()
                        .map_err(|_| decode_err("retired high: expected 2 items"))?;
                    Ok((cbor::device_id(d)?, cbor::as_u64(&s)?))
                })
                .collect::<Result<_>>()?,
        })
    }
}

impl Message for SyncResponse {
    fn to_value(&self) -> Value {
        match self {
            SyncResponse::Ok(ok) => MapW::new().u(0, 0).v(1, ok.to_value()).build(),
            SyncResponse::Reset(r) => MapW::new()
                .u(0, 1)
                .v(1, epoch_v(&r.epoch))
                .u(2, r.device_high_seq)
                .u(3, r.head)
                .u(4, r.reason as u64)
                .build(),
            SyncResponse::SnapshotRequired { epoch: e, head } => {
                MapW::new().u(0, 2).v(1, epoch_v(e)).u(3, *head).build()
            }
        }
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        Ok(match m.u64(0)? {
            0 => SyncResponse::Ok(SyncOk::from_value(m.req(1)?)?),
            1 => SyncResponse::Reset(ResetInfo {
                epoch: epoch(m.req(1)?)?,
                device_high_seq: m.u64(2)?,
                head: m.u64(3)?,
                reason: match m.u64(4)? {
                    0 => ResetReason::Epoch,
                    1 => ResetReason::CursorHash,
                    2 => ResetReason::CursorAhead,
                    x => return Err(decode_err(format!("reset reason {x}"))),
                },
            }),
            2 => SyncResponse::SnapshotRequired {
                epoch: epoch(m.req(1)?)?,
                head: m.u64(3)?,
            },
            x => return Err(decode_err(format!("response kind {x}"))),
        })
    }
}

/// Description of a snapshot (§11).
#[derive(Clone, PartialEq, Debug)]
pub struct SnapshotInfo {
    pub epoch: Epoch,
    /// The snapshot holds the confirmed state at this `seq`.
    pub seq: Seq,
    /// The cursor hash at `seq`.
    pub cursor_hash: Hash,
    pub size: u64,
    /// BLAKE3 of the snapshot file.
    pub hash: Hash,
    /// Confirmed-state digest at `seq`.
    pub digest: Digest,
}

impl Message for SnapshotInfo {
    fn to_value(&self) -> Value {
        MapW::new()
            .v(0, epoch_v(&self.epoch))
            .u(1, self.seq)
            .b(2, &self.cursor_hash)
            .u(3, self.size)
            .b(4, &self.hash)
            .v(5, digest_v(&self.digest))
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        Ok(SnapshotInfo {
            epoch: epoch(m.req(0)?)?,
            seq: m.u64(1)?,
            cursor_hash: m.hash(2)?,
            size: m.u64(3)?,
            hash: m.hash(4)?,
            digest: digest(m.req(5)?)?,
        })
    }
}

/// The 256 bucket digests of the confirmed state at `head` (§9.1).
#[derive(Clone, PartialEq, Debug)]
pub struct BucketDigests {
    pub epoch: Epoch,
    pub head: Seq,
    pub digests: Vec<Digest>,
}

impl Message for BucketDigests {
    fn to_value(&self) -> Value {
        MapW::new()
            .v(0, epoch_v(&self.epoch))
            .u(1, self.head)
            .v(2, Value::Array(self.digests.iter().map(digest_v).collect()))
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        let digests: Vec<Digest> = as_array(m.req(2)?)?
            .into_iter()
            .map(digest)
            .collect::<Result<_>>()?;
        if digests.len() != 256 {
            return Err(decode_err("expected 256 bucket digests"));
        }
        Ok(BucketDigests {
            epoch: epoch(m.req(0)?)?,
            head: m.u64(1)?,
            digests,
        })
    }
}

/// All items of some buckets at `head` (§9.1).
#[derive(Clone, PartialEq, Debug)]
pub struct BucketItems {
    pub epoch: Epoch,
    pub head: Seq,
    pub buckets: Vec<BucketContents>,
}

impl Message for BucketItems {
    fn to_value(&self) -> Value {
        MapW::new()
            .v(0, epoch_v(&self.epoch))
            .u(1, self.head)
            .v(
                2,
                Value::Array(self.buckets.iter().map(bucket_value).collect()),
            )
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        Ok(BucketItems {
            epoch: epoch(m.req(0)?)?,
            head: m.u64(1)?,
            buckets: as_array(m.req(2)?)?
                .into_iter()
                .map(bucket_from)
                .collect::<Result<_>>()?,
        })
    }
}

/// A device reports each digest repair to the server log (§9.1).
#[derive(Clone, PartialEq, Debug)]
pub struct RepairReport {
    pub device_id: DeviceId,
    pub head: Seq,
    pub buckets: Vec<u8>,
}

impl Message for RepairReport {
    /// At most 256 buckets.
    const MAX_ITEMS: usize = 256 + 64;

    fn to_value(&self) -> Value {
        MapW::new()
            .b(0, &self.device_id.0)
            .u(1, self.head)
            .v(
                2,
                Value::Array(self.buckets.iter().map(|b| uint(*b as u64)).collect()),
            )
            .build()
    }

    fn from_value(v: Value) -> Result<Self> {
        let mut m = MapR::new(v)?;
        Ok(RepairReport {
            device_id: cbor::device_id(m.req(0)?)?,
            head: m.u64(1)?,
            buckets: as_array(m.req(2)?)?
                .iter()
                .map(|b| u8::try_from(cbor::as_u64(b)?).map_err(|_| decode_err("bucket")))
                .collect::<Result<_>>()?,
        })
    }
}

fn opt_event(e: &Option<EventId>) -> Value {
    e.as_ref().map_or(Value::Null, cbor::event_id_value)
}

fn opt_event_from(v: Value) -> Result<Option<EventId>> {
    match v {
        Value::Null => Ok(None),
        v => Ok(Some(cbor::event_id(v)?)),
    }
}

pub fn record_value(r: &Record) -> Value {
    Value::Array(vec![
        uint(r.status as u64),
        cbor::version_value(&r.version),
        opt_event(&r.last_event),
        Value::Array(
            r.fields
                .iter()
                .map(|(f, x)| {
                    Value::Array(vec![
                        uint(*f as u64),
                        Value::Bytes(x.value.clone()),
                        cbor::version_value(&x.version),
                        opt_event(&x.last_event),
                    ])
                })
                .collect(),
        ),
        Value::Array(r.tags.iter().map(|t| Value::Text(t.clone())).collect()),
    ])
}

pub fn record_from(v: Value) -> Result<Record> {
    let a = as_array(v)?;
    let [st, ver, last, fields, tags]: [Value; 5] = a
        .try_into()
        .map_err(|_| decode_err("record: expected 5 items"))?;
    let mut r = Record {
        status: u8::try_from(cbor::as_u64(&st)?)
            .ok()
            .and_then(Status::from_u8)
            .ok_or_else(|| decode_err("status"))?,
        version: cbor::version(ver)?,
        last_event: opt_event_from(last)?,
        ..Record::new()
    };
    for f in as_array(fields)? {
        let a = as_array(f)?;
        let [id, val, ver, last]: [Value; 4] = a.try_into().map_err(|_| decode_err("field"))?;
        r.fields.insert(
            cbor::u32v(&id)?,
            Field {
                value: as_bytes(val)?,
                version: cbor::version(ver)?,
                last_event: opt_event_from(last)?,
            },
        );
    }
    for t in as_array(tags)? {
        r.tags.insert(cbor::as_text(t)?);
    }
    Ok(r)
}

fn card_event_value(e: &CardEvent) -> Value {
    Value::Array(vec![
        cbor::event_id_value(&e.id),
        uint(e.seq),
        Value::Bytes(e.card.0.clone()),
        uint(e.kind.code() as u64),
        cbor::int(e.time),
        uint(e.grade as u64),
        uint(e.duration_ms as u64),
        Value::Bytes(e.state_before.clone()),
        Value::Bytes(e.state.clone()),
        Value::Bool(e.live),
    ])
}

fn card_event_from(v: Value) -> Result<CardEvent> {
    let a = as_array(v)?;
    let [id, seq, card, kind, time, grade, dur, before, state, live]: [Value; 10] = a
        .try_into()
        .map_err(|_| decode_err("card event: expected 10 items"))?;
    Ok(CardEvent {
        id: cbor::event_id(id)?,
        seq: cbor::as_u64(&seq)?,
        card: RecordId(as_bytes(card)?),
        kind: u8::try_from(cbor::as_u64(&kind)?)
            .ok()
            .and_then(CardEventKind::from_code)
            .ok_or_else(|| decode_err("card event kind"))?,
        time: cbor::as_i64(&time)?,
        grade: u8::try_from(cbor::as_u64(&grade)?).map_err(|_| decode_err("grade"))?,
        duration_ms: cbor::u32v(&dur)?,
        state_before: as_bytes(before)?,
        state: as_bytes(state)?,
        live: matches!(live, Value::Bool(true)),
    })
}

pub fn bucket_value(b: &BucketContents) -> Value {
    MapW::new()
        .u(0, b.bucket as u64)
        .arr(
            1,
            b.records
                .iter()
                .map(|(k, r)| Value::Array(vec![cbor::key_value(k), record_value(r)]))
                .collect(),
        )
        .arr(2, b.card_events.iter().map(card_event_value).collect())
        .arr(
            3,
            b.remaps
                .iter()
                .map(|r| {
                    Value::Array(vec![
                        Value::Bytes(r.old.0.clone()),
                        Value::Bytes(r.new.0.clone()),
                        uint(r.seq),
                    ])
                })
                .collect(),
        )
        .arr(
            4,
            b.rejections
                .iter()
                .map(|r| {
                    Value::Array(vec![
                        cbor::event_id_value(&r.event),
                        uint(r.seq),
                        uint(r.kind as u64),
                        Value::Text(r.reason.clone()),
                    ])
                })
                .collect(),
        )
        .build()
}

pub fn bucket_from(v: Value) -> Result<BucketContents> {
    let mut m = MapR::new(v)?;
    let bucket = u8::try_from(m.u64(0)?).map_err(|_| decode_err("bucket"))?;
    let mut records = Vec::new();
    for r in m.arr(1)? {
        let a = as_array(r)?;
        let [k, rec]: [Value; 2] = a.try_into().map_err(|_| decode_err("bucket record"))?;
        records.push((cbor::key(k)?, record_from(rec)?));
    }
    let card_events = m
        .arr(2)?
        .into_iter()
        .map(card_event_from)
        .collect::<Result<_>>()?;
    let mut remaps = Vec::new();
    for r in m.arr(3)? {
        let a = as_array(r)?;
        let [o, n, s]: [Value; 3] = a.try_into().map_err(|_| decode_err("remap"))?;
        remaps.push(Remap {
            old: RecordId(as_bytes(o)?),
            new: RecordId(as_bytes(n)?),
            seq: cbor::as_u64(&s)?,
        });
    }
    let mut rejections = Vec::new();
    for r in m.arr(4)? {
        let a = as_array(r)?;
        let [e, s, k, reason]: [Value; 4] = a.try_into().map_err(|_| decode_err("rejection"))?;
        rejections.push(Rejection {
            event: cbor::event_id(e)?,
            seq: cbor::as_u64(&s)?,
            kind: cbor::u16v(&k)?,
            reason: cbor::as_text(reason)?,
        });
    }
    Ok(BucketContents {
        bucket,
        records,
        card_events,
        remaps,
        rejections,
    })
}
