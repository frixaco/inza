//! Fuzzes the sync wire format (SYNC_DESIGN §8.6, §12): content types,
//! zstd with the 16 MiB stop, and the CBOR decoders of every message, of
//! events, and of outcomes.
//!
//! The first byte picks a mode:
//!
//! - raw bytes, with either content type;
//! - a CBOR tree built from the input (integer keys, wrong types, unknown
//!   keys, indefinite lengths, huge declared lengths, deep nesting);
//! - a valid message or event built from the input, then mutated;
//! - a zstd frame of a repeated pattern (decompression bombs).
//!
//! Properties: no decoder panics; whatever decodes encodes to bytes that
//! decode to the same value.

#![no_main]

use arbitrary::{Result as AResult, Unstructured};
use libfuzzer_sys::fuzz_target;

use inza_sync::digest::Digest;
use inza_sync::event::{Body, Event, FieldChange, ScheduleOp};
use inza_sync::outcome::{ConflictInfo, ConflictKind, GroupOutcome, Outcome, OutcomeStatus};
use inza_sync::protocol::{
    BucketDigests, BucketItems, EventResult, Message, PulledEvent, RepairReport, ResetInfo,
    ResetReason, SnapshotInfo, SyncOk, SyncRequest, SyncResponse,
};
use inza_sync::record::{
    BucketContents, CardEvent, CardEventKind, Field, Record, Rejection, Remap,
};
use inza_sync::types::{DeviceId, Epoch, EventId, RecordId, RecordKey, Status, Version};
use inza_sync::wire;

// ---- properties ----

fn rt<M: Message + PartialEq + std::fmt::Debug>(cbor: &[u8]) {
    if let Ok(m) = M::from_cbor(cbor) {
        let again = m.to_cbor();
        let m2 = M::from_cbor(&again).expect("an encoded message decodes");
        assert_eq!(m, m2, "decode(encode(decode(x))) differs");
        // Through the wire format too, both content types.
        let w = wire::encode(&m);
        let m3: M = wire::decode(w.content_type, &w.bytes).expect("wire roundtrip");
        assert_eq!(m, m3);
    }
}

fn check_cbor(cbor: &[u8]) {
    rt::<SyncRequest>(cbor);
    rt::<SyncResponse>(cbor);
    rt::<SyncOk>(cbor);
    rt::<SnapshotInfo>(cbor);
    rt::<BucketDigests>(cbor);
    rt::<BucketItems>(cbor);
    rt::<RepairReport>(cbor);
    if let Ok(o) = Outcome::from_bytes(cbor) {
        assert_eq!(Outcome::from_bytes(&o.to_bytes()).expect("outcome roundtrip"), o);
    }
    let env = Event::decode_envelope(cbor);
    if let Ok(e) = Event::decode(cbor) {
        let env = env.expect("an event that decodes has an envelope");
        assert_eq!(env.id, e.id);
        assert_eq!(env.kind, e.kind() as u16);
        assert_eq!(Event::decode(&e.encode()).expect("event roundtrip"), e);
    }
}

fn check_wire(content_type: &str, bytes: &[u8]) {
    match wire::decode_bytes(content_type, bytes) {
        Ok(cbor) => {
            assert!(cbor.len() <= wire::MAX_DECOMPRESSED_BYTES);
            check_cbor(&cbor);
        }
        Err(_) => {}
    }
    // The WebSocket form names no content type.
    let _ = wire::message_content_type(bytes);
}

// ---- a tiny CBOR writer for trees ----

fn head(out: &mut Vec<u8>, major: u8, v: u64) {
    let m = major << 5;
    if v < 24 {
        out.push(m | v as u8);
    } else if v <= u8::MAX as u64 {
        out.extend([m | 24, v as u8]);
    } else if v <= u16::MAX as u64 {
        out.push(m | 25);
        out.extend((v as u16).to_be_bytes());
    } else if v <= u32::MAX as u64 {
        out.push(m | 26);
        out.extend((v as u32).to_be_bytes());
    } else {
        out.push(m | 27);
        out.extend(v.to_be_bytes());
    }
}

/// Writes a random CBOR item. Maps get small integer keys most of the time,
/// so the decoders see their own keys with values of every type.
fn tree(u: &mut Unstructured<'_>, out: &mut Vec<u8>, depth: u32) -> AResult<()> {
    let pick: u8 = u.arbitrary()?;
    let leaf = depth > 6 || u.is_empty();
    match pick % 16 {
        0 => head(out, 0, u.arbitrary::<u8>()? as u64 % 8),
        1 => head(out, 0, u.arbitrary()?),
        2 => head(out, 1, u.arbitrary()?),
        3 | 4 => {
            let n = u.int_in_range(0..=40)?;
            let b = u.bytes(n)?;
            head(out, 2, b.len() as u64);
            out.extend_from_slice(b);
        }
        5 => {
            let s: String = u.arbitrary()?;
            head(out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        6 => out.push([0xf4, 0xf5, 0xf6, 0xf7][u.int_in_range(0..=3)?]),
        7 => {
            out.push(0xfb);
            out.extend(u.arbitrary::<f64>()?.to_be_bytes());
        }
        // A declared length that the body does not have.
        8 => head(out, u.int_in_range(2..=5)?, u.arbitrary::<u64>()? | 1 << 20),
        9 if !leaf => {
            head(out, 6, u.arbitrary::<u8>()? as u64 % 4);
            tree(u, out, depth + 1)?;
        }
        10 if !leaf => {
            // Indefinite-length array or map.
            let map = u.arbitrary()?;
            out.push(if map { 0xbf } else { 0x9f });
            let n = u.int_in_range(0..=4)?;
            for i in 0..n {
                if map {
                    head(out, 0, i);
                }
                tree(u, out, depth + 1)?;
            }
            out.push(0xff);
        }
        11 if !leaf => {
            // Indefinite-length byte or text string.
            let text: bool = u.arbitrary()?;
            out.push(if text { 0x7f } else { 0x5f });
            for _ in 0..u.int_in_range(0..=3)? {
                let b = if text {
                    u.arbitrary::<String>()?.into_bytes()
                } else {
                    let n = u.int_in_range(0..=8)?;
                    u.bytes(n)?.to_vec()
                };
                head(out, if text { 3 } else { 2 }, b.len() as u64);
                out.extend(b);
            }
            out.push(0xff);
        }
        12 => {
            // Deep nesting.
            let n = u.int_in_range(1..=200)?;
            for _ in 0..n {
                out.push(0x81);
            }
            out.push(0);
        }
        13 | 14 if !leaf => {
            let n = u.int_in_range(0..=6)?;
            head(out, 4, n);
            for _ in 0..n {
                tree(u, out, depth + 1)?;
            }
        }
        _ if !leaf => {
            let n = u.int_in_range(0..=9)?;
            head(out, 5, n);
            for _ in 0..n {
                if u.ratio(7, 8)? {
                    head(out, 0, u.arbitrary::<u8>()? as u64 % 12);
                } else {
                    tree(u, out, depth + 1)?;
                }
                tree(u, out, depth + 1)?;
            }
        }
        _ => head(out, 0, 0),
    }
    Ok(())
}

// ---- valid values from the input ----

fn dev(u: &mut Unstructured<'_>) -> AResult<DeviceId> {
    if u.ratio(3, 4)? {
        let mut b = [0u8; 16];
        b[0] = u.int_in_range(0..=3)?;
        b[6] = 0x70;
        Ok(DeviceId(b))
    } else {
        Ok(DeviceId(u.arbitrary()?))
    }
}

fn eid(u: &mut Unstructured<'_>) -> AResult<EventId> {
    Ok(EventId::new(dev(u)?, u.arbitrary()?))
}

fn rid(u: &mut Unstructured<'_>) -> AResult<RecordId> {
    let n = u.int_in_range(0..=8)?;
    Ok(RecordId(u.bytes(n)?.to_vec()))
}

fn bytes(u: &mut Unstructured<'_>) -> AResult<Vec<u8>> {
    let n = u.int_in_range(0..=12)?;
    Ok(u.bytes(n)?.to_vec())
}

fn key(u: &mut Unstructured<'_>) -> AResult<RecordKey> {
    Ok(RecordKey {
        rtype: u.arbitrary()?,
        id: rid(u)?,
    })
}

fn version(u: &mut Unstructured<'_>) -> AResult<Version> {
    Ok(if u.arbitrary()? {
        Version::Seq(u.arbitrary()?)
    } else {
        Version::Event(eid(u)?)
    })
}

fn vec_of<T>(
    u: &mut Unstructured<'_>,
    max: usize,
    mut f: impl FnMut(&mut Unstructured<'_>) -> AResult<T>,
) -> AResult<Vec<T>> {
    let n = u.int_in_range(0..=max)?;
    (0..n).map(|_| f(u)).collect()
}

fn changes(u: &mut Unstructured<'_>) -> AResult<Vec<FieldChange>> {
    vec_of(u, 4, |u| {
        Ok(FieldChange {
            field: u.arbitrary()?,
            base: version(u)?,
            value: bytes(u)?,
        })
    })
}

fn body(u: &mut Unstructured<'_>) -> AResult<Body> {
    Ok(match u.int_in_range(0..=12)? {
        0 => Body::Review {
            card: rid(u)?,
            grade: u.arbitrary()?,
            duration_ms: u.arbitrary()?,
            state_before: bytes(u)?,
            state_after: bytes(u)?,
        },
        1 => Body::ReviewUndo { review: eid(u)? },
        2 => Body::ScheduleSet {
            card: rid(u)?,
            op: ScheduleOp::from_u8(u.int_in_range(0..=3)?).unwrap(),
            state: bytes(u)?,
        },
        3 => Body::CardRemap {
            old: rid(u)?,
            new: rid(u)?,
        },
        4 => Body::ReviewHistoryDelete {
            cards: vec_of(u, 3, rid)?,
        },
        5 => Body::RecordCreate {
            key: key(u)?,
            fields: vec_of(u, 4, |u| Ok((u.arbitrary()?, bytes(u)?)))?,
            tags: vec_of(u, 3, |u| u.arbitrary())?,
        },
        6 => Body::RecordEdit {
            key: key(u)?,
            type_base: if u.arbitrary()? { Some(version(u)?) } else { None },
            fields: changes(u)?,
        },
        7 => Body::RecordDelete {
            key: key(u)?,
            base: version(u)?,
        },
        8 => Body::RecordArchive {
            key: key(u)?,
            base: version(u)?,
        },
        9 => Body::RecordRestore {
            key: key(u)?,
            base: version(u)?,
        },
        10 => Body::TagsChange {
            key: key(u)?,
            add: vec_of(u, 3, |u| u.arbitrary())?,
            remove: vec_of(u, 3, |u| u.arbitrary())?,
        },
        11 => Body::ConflictResolve {
            conflict: rid(u)?,
            fields: changes(u)?,
            restore: u.arbitrary()?,
        },
        _ => Body::FsrsParamsSet {
            preset: rid(u)?,
            params: bytes(u)?,
            fsrs_version: u.arbitrary()?,
        },
    })
}

fn event(u: &mut Unstructured<'_>) -> AResult<Event> {
    let group_id: Option<[u8; 16]> = u.arbitrary()?;
    Ok(Event {
        id: EventId::new(dev(u)?, u.int_in_range(1..=u64::MAX)?),
        kind_version: 1,
        device_time: u.arbitrary()?,
        group_id,
        group_end: group_id.is_some() && u.arbitrary()?,
        body: body(u)?,
    })
}

fn outcome(u: &mut Unstructured<'_>, depth: u32) -> AResult<Outcome> {
    let status = match u.int_in_range(0..=2)? {
        0 => OutcomeStatus::Applied,
        1 => OutcomeStatus::Rejected(u.arbitrary()?),
        _ => OutcomeStatus::Pending,
    };
    Ok(Outcome {
        status,
        device_time: u.arbitrary()?,
        applied: vec_of(u, 3, |u| u.arbitrary())?,
        status_change: if u.arbitrary()? {
            Status::from_u8(u.int_in_range(0..=2)?)
        } else {
            None
        },
        conflicts: vec_of(u, 2, |u| {
            Ok(ConflictInfo {
                index: u.arbitrary()?,
                target: key(u)?,
                kind: ConflictKind::from_u8(u.int_in_range(0..=3)?).unwrap(),
                fields: vec_of(u, 3, |u| Ok((u.arbitrary()?, version(u)?)))?,
            })
        })?,
        conflict_closed: u.arbitrary()?,
        group: if depth < 2 {
            vec_of(u, 3, |u| {
                Ok(GroupOutcome {
                    device: if u.arbitrary()? { Some(dev(u)?) } else { None },
                    device_seq: u.arbitrary()?,
                    outcome: outcome(u, depth + 1)?,
                })
            })?
        } else {
            Vec::new()
        },
    })
}

fn epoch(u: &mut Unstructured<'_>) -> AResult<Epoch> {
    Ok(Epoch(u.arbitrary()?))
}

fn record(u: &mut Unstructured<'_>) -> AResult<Record> {
    let mut r = Record::new();
    r.status = Status::from_u8(u.int_in_range(0..=2)?).unwrap();
    r.version = version(u)?;
    r.last_event = if u.arbitrary()? { Some(eid(u)?) } else { None };
    for _ in 0..u.int_in_range(0..=3)? {
        r.fields.insert(
            u.arbitrary()?,
            Field {
                value: bytes(u)?,
                version: version(u)?,
                last_event: if u.arbitrary()? { Some(eid(u)?) } else { None },
            },
        );
    }
    for _ in 0..u.int_in_range(0..=2)? {
        r.tags.insert(u.arbitrary()?);
    }
    Ok(r)
}

fn bucket(u: &mut Unstructured<'_>) -> AResult<BucketContents> {
    Ok(BucketContents {
        bucket: u.arbitrary()?,
        records: vec_of(u, 3, |u| Ok((key(u)?, record(u)?)))?,
        card_events: vec_of(u, 3, |u| {
            Ok(CardEvent {
                id: eid(u)?,
                seq: u.arbitrary()?,
                card: rid(u)?,
                kind: CardEventKind::from_code(u.int_in_range(0..=4)?).unwrap(),
                time: u.arbitrary()?,
                grade: u.arbitrary()?,
                duration_ms: u.arbitrary()?,
                state_before: bytes(u)?,
                state: bytes(u)?,
                live: u.arbitrary()?,
            })
        })?,
        remaps: vec_of(u, 2, |u| {
            Ok(Remap {
                old: rid(u)?,
                new: rid(u)?,
                seq: u.arbitrary()?,
            })
        })?,
        rejections: vec_of(u, 2, |u| {
            Ok(Rejection {
                event: eid(u)?,
                seq: u.arbitrary()?,
                kind: u.arbitrary()?,
                reason: u.arbitrary()?,
            })
        })?,
    })
}

fn sync_ok(u: &mut Unstructured<'_>) -> AResult<SyncOk> {
    Ok(SyncOk {
        epoch: epoch(u)?,
        from_cursor: u.arbitrary()?,
        device_high_seq: u.arbitrary()?,
        retired_high: vec_of(u, 2, |u| Ok((dev(u)?, u.arbitrary()?)))?,
        results: vec_of(u, 4, |u| {
            let r = match u.int_in_range(0..=3)? {
                0 => EventResult::Stored {
                    seq: u.arbitrary()?,
                    outcome: outcome(u, 0)?,
                },
                1 => EventResult::Unsupported,
                2 => EventResult::Gap,
                _ => EventResult::DeviceIdClash,
            };
            Ok((eid(u)?, r))
        })?,
        events: vec_of(u, 4, |u| {
            let bytes = if u.arbitrary()? {
                Some(event(u)?.encode())
            } else {
                None
            };
            Ok(PulledEvent {
                seq: u.arbitrary()?,
                id: eid(u)?,
                body_hash: u.arbitrary()?,
                bytes,
                outcome: outcome(u, 0)?,
            })
        })?,
        head: u.arbitrary()?,
        digest: if u.arbitrary()? {
            Some(Digest(u.arbitrary()?))
        } else {
            None
        },
    })
}

/// A valid encoding of one message, event, or outcome.
fn valid(u: &mut Unstructured<'_>) -> AResult<Vec<u8>> {
    Ok(match u.int_in_range(0..=9)? {
        0 => SyncRequest {
            protocol: u.arbitrary()?,
            client_version: u.arbitrary()?,
            device_id: dev(u)?,
            epoch: if u.arbitrary()? { Some(epoch(u)?) } else { None },
            cursor: u.arbitrary()?,
            cursor_hash: u.arbitrary()?,
            batch: vec_of(u, 4, |u| Ok(event(u)?.encode()))?,
            full_bodies: u.arbitrary()?,
            retired: vec_of(u, 2, dev)?,
        }
        .to_cbor(),
        1 => SyncResponse::Ok(sync_ok(u)?).to_cbor(),
        2 => SyncResponse::Reset(ResetInfo {
            epoch: epoch(u)?,
            device_high_seq: u.arbitrary()?,
            head: u.arbitrary()?,
            reason: [ResetReason::Epoch, ResetReason::CursorHash, ResetReason::CursorAhead]
                [u.int_in_range(0..=2)?],
        })
        .to_cbor(),
        3 => SyncResponse::SnapshotRequired {
            epoch: epoch(u)?,
            head: u.arbitrary()?,
        }
        .to_cbor(),
        4 => SnapshotInfo {
            epoch: epoch(u)?,
            seq: u.arbitrary()?,
            cursor_hash: u.arbitrary()?,
            size: u.arbitrary()?,
            hash: u.arbitrary()?,
            digest: Digest(u.arbitrary()?),
        }
        .to_cbor(),
        5 => BucketDigests {
            epoch: epoch(u)?,
            head: u.arbitrary()?,
            digests: (0..256).map(|i| Digest([i as u8; 32])).collect(),
        }
        .to_cbor(),
        6 => BucketItems {
            epoch: epoch(u)?,
            head: u.arbitrary()?,
            buckets: vec_of(u, 3, bucket)?,
        }
        .to_cbor(),
        7 => RepairReport {
            device_id: dev(u)?,
            head: u.arbitrary()?,
            buckets: vec_of(u, 5, |u| u.arbitrary())?,
        }
        .to_cbor(),
        8 => outcome(u, 0)?.to_bytes(),
        _ => event(u)?.encode(),
    })
}

/// Flips, inserts, removes, or truncates bytes.
fn mutate(u: &mut Unstructured<'_>, b: &mut Vec<u8>) -> AResult<()> {
    for _ in 0..u.int_in_range(0..=4)? {
        if b.is_empty() {
            break;
        }
        let i = u.int_in_range(0..=b.len() - 1)?;
        match u.int_in_range(0..=4)? {
            0 => b[i] ^= u.arbitrary::<u8>()? | 1,
            1 => b.insert(i, u.arbitrary()?),
            2 => {
                b.remove(i);
            }
            3 => b.truncate(i),
            _ => b[i] = u.arbitrary()?,
        }
    }
    Ok(())
}

fn ct(u: &mut Unstructured<'_>) -> &'static str {
    if u.arbitrary().unwrap_or(false) {
        wire::CONTENT_TYPE_CBOR_ZSTD
    } else {
        wire::CONTENT_TYPE_CBOR
    }
}

fn run(data: &[u8]) -> AResult<()> {
    let Some((&mode, rest)) = data.split_first() else {
        return Ok(());
    };
    // Large bodies are slow to build; one mode byte value in 32 picks them.
    let mode = if mode % 32 == 31 { 7 } else { mode % 7 };
    match mode {
        // Raw bytes, plain.
        0 | 1 => check_wire(wire::CONTENT_TYPE_CBOR, rest),
        // Raw bytes as a zstd frame.
        2 => check_wire(wire::CONTENT_TYPE_CBOR_ZSTD, rest),
        // A CBOR tree.
        3 | 4 => {
            let mut u = Unstructured::new(rest);
            let mut out = Vec::new();
            tree(&mut u, &mut out, 0)?;
            if u.arbitrary()? {
                out.truncate(u.int_in_range(0..=out.len())?);
            }
            check_cbor(&out);
            let w = wire::encode_bytes(out);
            check_wire(w.content_type, &w.bytes);
        }
        // A valid message, mutated.
        5 | 6 => {
            let mut u = Unstructured::new(rest);
            let mut b = valid(&mut u)?;
            check_cbor(&b);
            mutate(&mut u, &mut b)?;
            check_cbor(&b);
            let w = wire::encode_bytes(b);
            let c = ct(&mut u);
            if c == w.content_type {
                check_wire(c, &w.bytes);
            } else {
                // The wrong content type for the bytes.
                let _ = wire::decode_bytes(c, &w.bytes);
            }
        }
        // A large body of a repeated pattern, compressed: decompression and
        // item bombs, oversized events and batches.
        _ => {
            let mut u = Unstructured::new(rest);
            let n = u.int_in_range(1..=8)?;
            let pattern = u.bytes(n)?.to_vec();
            let size: usize = match u.int_in_range(0..=3)? {
                0 => 512 * 1024 + u.int_in_range(0..=64)?,
                1 => 1024 * 1024 + u.int_in_range(0..=64)?,
                2 => wire::MAX_DECOMPRESSED_BYTES - 8 + u.int_in_range(0..=16)?,
                _ => u.int_in_range(0..=4096)?,
            };
            let mut prefix = Vec::new();
            tree(&mut u, &mut prefix, 5)?;
            let mut body = Vec::with_capacity(size + prefix.len() + 9);
            // A definite array that declares the whole body.
            head(&mut body, 4, (size / pattern.len().max(1)) as u64);
            body.extend_from_slice(&prefix);
            while body.len() < size {
                body.extend_from_slice(&pattern);
            }
            let z = zstd_frame(&body);
            // The server side: the decoders of requests refuse a body with
            // more items than the message can have, before they allocate.
            // (Device-side messages come from the server and have no item
            // limit; they run on small bodies in the other modes.)
            if let Ok(cbor) = wire::decode_bytes(wire::CONTENT_TYPE_CBOR_ZSTD, &z) {
                assert!(cbor.len() <= wire::MAX_DECOMPRESSED_BYTES);
                rt::<SyncRequest>(&cbor);
                rt::<RepairReport>(&cbor);
            }
        }
    }
    Ok(())
}

/// zstd through the crate's own encoder (it compresses at 256 bytes or
/// more).
fn zstd_frame(b: &[u8]) -> Vec<u8> {
    wire::encode_bytes(b.to_vec()).bytes
}

fuzz_target!(|data: &[u8]| {
    let _ = run(data);
});
