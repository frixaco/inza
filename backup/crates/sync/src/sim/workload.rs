//! Random workload of the simulation: creates, edits, deletes, archives,
//! restores, tag changes, reviews, undos, schedule changes, remaps, history
//! deletes, FSRS parameters, groups, invalid events, and conflict
//! resolutions. Small ID pools make devices touch the same records often.

use ciborium::value::Value;

use super::{CARD, DECK, NOTE, NOTE_TYPE_FIELD, PRIVATE, bad_value, media_value};
use crate::builder;
use crate::cbor;
use crate::device::Device;
use crate::error::Result;
use crate::event::{Body, FieldChange, ScheduleOp};
use crate::fault::Rng;
use crate::hooks::Hooks;
use crate::outcome::ConflictKind;
use crate::record::CardEventKind;
use crate::state::{MemState, StateRead};
use crate::types::{RecordId, RecordKey, RecordType, Status, Version};

fn text(s: &str) -> Vec<u8> {
    cbor::enc(Value::Text(s.into()))
}

fn val(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.03) {
        return bad_value();
    }
    if rng.chance(0.05) {
        // One of a few media blobs (§10 reference counts).
        let mut sha = [0u8; 32];
        sha[0] = rng.below(4) as u8;
        return media_value(&sha);
    }
    if rng.chance(0.01) {
        // A large value: up to 120 KB, so a note with three of them stays
        // under the 512 KiB event limit while batches and responses split
        // at 1 MiB (§8.6).
        let n = rng.range(20_000, 120_000) as usize;
        let mut b = Vec::with_capacity(n + 8);
        while b.len() < n {
            b.extend_from_slice(&rng.next_u64().to_le_bytes());
        }
        return cbor::enc(Value::Bytes(b));
    }
    text(rng.pick(&["a", "b", "c", "d", "e", "f"]).unwrap())
}

fn note_type(rng: &mut Rng) -> Vec<u8> {
    text(rng.pick(&["basic", "cloze"]).unwrap())
}

fn pool(rtype: RecordType) -> (&'static str, u64) {
    match rtype {
        NOTE => ("n", 10),
        CARD => ("c", 8),
        _ => ("d", 4),
    }
}

fn random_id(rng: &mut Rng, rtype: RecordType) -> RecordId {
    let (p, n) = pool(rtype);
    RecordId::from(format!("{p}{}", rng.below(n)))
}

fn random_type(rng: &mut Rng) -> RecordType {
    *rng.pick(&[NOTE, NOTE, CARD, DECK]).unwrap()
}

fn fields_for(rng: &mut Rng, rtype: RecordType) -> Vec<(u32, Vec<u8>)> {
    match rtype {
        NOTE => {
            let mut f = vec![(NOTE_TYPE_FIELD, note_type(rng)), (1, val(rng))];
            if rng.chance(0.6) {
                f.push((2, val(rng)));
            }
            if rng.chance(0.3) {
                f.push((3, val(rng)));
            }
            f
        }
        CARD => vec![(0, val(rng))],
        _ => vec![(0, val(rng)), (1, val(rng))],
    }
}

fn tags(rng: &mut Rng) -> Vec<String> {
    ["t1", "t2", "t3", "jlpt/n5"]
        .iter()
        .filter(|_| rng.chance(0.3))
        .map(|s| s.to_string())
        .collect()
}

fn existing(rng: &mut Rng, dev: &Device, rtype: RecordType) -> Result<Option<RecordKey>> {
    let ids = dev.record_ids(rtype)?;
    Ok(rng.pick(&ids).map(|id| RecordKey {
        rtype,
        id: id.clone(),
    }))
}

fn edit_changes(rng: &mut Rng, rtype: RecordType) -> Vec<(u32, Vec<u8>)> {
    let pool: &[u32] = match rtype {
        NOTE => &[1, 2, 3],
        CARD => &[0, 1],
        _ => &[0, 1, 2],
    };
    let mut fields: Vec<u32> = pool.iter().copied().filter(|_| rng.chance(0.5)).collect();
    if fields.is_empty() {
        fields.push(*rng.pick(pool).unwrap());
    }
    let mut out: Vec<(u32, Vec<u8>)> = fields.into_iter().map(|f| (f, val(rng))).collect();
    if rtype == NOTE && rng.chance(0.15) {
        out.push((NOTE_TYPE_FIELD, note_type(rng)));
    }
    out
}

fn one(rng: &mut Rng, dev: &Device, now: i64) -> Result<Option<Body>> {
    let me = dev.device_id()?;
    let some_type = random_type(rng);
    let cards: Vec<RecordId> = (0..pool(CARD).1)
        .map(|i| RecordId::from(format!("c{i}")))
        .collect();
    Ok(match rng.below(100) {
        0..=19 => {
            let rtype = random_type(rng);
            let key = RecordKey {
                rtype,
                id: random_id(rng, rtype),
            };
            Some(Body::RecordCreate {
                key,
                fields: fields_for(rng, rtype),
                tags: tags(rng),
            })
        }
        20..=39 => {
            let rtype = random_type(rng);
            match existing(rng, dev, rtype)? {
                Some(k) => Some(dev.edit_body(&k, edit_changes(rng, rtype))?),
                None => None,
            }
        }
        40..=44 => match existing(rng, dev, some_type)? {
            Some(k) => Some(dev.delete_body(&k)?),
            None => None,
        },
        45..=48 => match existing(rng, dev, some_type)? {
            Some(k) => Some(dev.archive_body(&k)?),
            None => None,
        },
        49..=52 => match existing(rng, dev, some_type)? {
            Some(k) => Some(dev.restore_body(&k)?),
            None => None,
        },
        53..=59 => match existing(rng, dev, some_type)? {
            Some(key) => {
                let add = tags(rng);
                let remove: Vec<String> =
                    tags(rng).into_iter().filter(|t| !add.contains(t)).collect();
                if add.is_empty() && remove.is_empty() {
                    None
                } else {
                    Some(Body::TagsChange { key, add, remove })
                }
            }
            None => None,
        },
        60..=74 => Some(Body::Review {
            card: rng.pick(&cards).unwrap().clone(),
            grade: 1 + rng.below(4) as u8,
            duration_ms: rng.below(60_000) as u32,
            state_before: rng.bytes::<2>().to_vec(),
            state_after: rng.bytes::<3>().to_vec(),
        }),
        75..=79 => {
            let mut mine = Vec::new();
            let mut any = Vec::new();
            for c in &cards {
                for e in dev.card_events(c)? {
                    if e.kind == CardEventKind::Review && e.live {
                        if e.id.device == me {
                            mine.push(e.id);
                        }
                        any.push(e.id);
                    }
                }
            }
            let pick = if rng.chance(0.1) {
                rng.pick(&any)
            } else {
                rng.pick(&mine)
            };
            pick.map(|r| Body::ReviewUndo { review: *r })
        }
        80..=83 => Some(Body::ScheduleSet {
            card: rng.pick(&cards).unwrap().clone(),
            op: ScheduleOp::from_u8(rng.below(4) as u8).unwrap(),
            state: rng.bytes::<3>().to_vec(),
        }),
        84 => {
            let old = rng.pick(&cards).unwrap().clone();
            let new = rng.pick(&cards).unwrap().clone();
            Some(Body::CardRemap { old, new })
        }
        85 => Some(Body::ReviewHistoryDelete {
            cards: vec![rng.pick(&cards).unwrap().clone()],
        }),
        86..=88 => Some(Body::FsrsParamsSet {
            preset: RecordId::from(format!("p{}", rng.below(2))),
            params: rng.bytes::<8>().to_vec(),
            fsrs_version: "5.1.0".into(),
        }),
        89..=96 => {
            let open = dev.conflicts(true)?;
            match rng.pick(&open) {
                None => None,
                Some(c) => {
                    let mut choices = Vec::new();
                    for f in &c.fields {
                        let v = match rng.below(3) {
                            0 => f.current.clone().unwrap_or_else(|| text("x")),
                            1 => f.proposed.clone(),
                            _ => val(rng),
                        };
                        choices.push((f.field, v));
                    }
                    let restore = matches!(c.kind, ConflictKind::EditOnDeleted) && rng.chance(0.5);
                    match dev.record(&c.target)? {
                        Some(_) => Some(dev.resolve_body(&c.id, choices, restore)?),
                        None => None,
                    }
                }
            }
        }
        _ => {
            if rng.chance(0.5) {
                // An edit of a record that does not exist: rejected.
                Some(Body::RecordEdit {
                    key: RecordKey::new(DECK, format!("zz{}", now % 7)),
                    type_base: None,
                    fields: vec![FieldChange {
                        field: 0,
                        base: Version::ZERO,
                        value: val(rng),
                    }],
                })
            } else {
                let rtype = random_type(rng);
                let key = RecordKey {
                    rtype,
                    id: random_id(rng, rtype),
                };
                let mut fields = fields_for(rng, rtype);
                fields.last_mut().unwrap().1 = bad_value();
                Some(Body::RecordCreate {
                    key,
                    fields,
                    tags: Vec::new(),
                })
            }
        }
    })
}

/// Bodies for one local commit, and whether they form a group.
pub fn generate(rng: &mut Rng, dev: &Device, now: i64) -> Result<(Vec<Body>, bool)> {
    if rng.chance(0.12) {
        let n = 2 + rng.below(3);
        let mut v = Vec::new();
        for _ in 0..n {
            if let Some(b) = one(rng, dev, now)? {
                v.push(b);
            }
        }
        return Ok((v, true));
    }
    Ok((one(rng, dev, now)?.into_iter().collect(), false))
}

/// Bodies written by the server device (MCP, CLI, API), with bases from
/// the server state.
pub fn gen_server(rng: &mut Rng, st: &mut MemState, hooks: &Hooks) -> Result<Vec<Body>> {
    let rtype = random_type(rng);
    let key = RecordKey {
        rtype,
        id: random_id(rng, rtype),
    };
    let rec = st.record(&key)?;
    Ok(match (rec, rng.below(4)) {
        (None, _) => vec![Body::RecordCreate {
            key: key.clone(),
            fields: fields_for(rng, rtype),
            tags: tags(rng),
        }],
        (Some(r), 0) if r.status != Status::Deleted => vec![builder::delete(&key, &r)],
        (Some(_), 1) => {
            let add = tags(rng);
            if add.is_empty() {
                vec![]
            } else {
                vec![Body::TagsChange {
                    key,
                    add,
                    remove: vec![],
                }]
            }
        }
        (Some(r), _) => vec![builder::edit(
            &hooks.schema,
            &key,
            &r,
            edit_changes(rng, rtype),
        )],
    })
}

fn good(rng: &mut Rng) -> Vec<u8> {
    text(rng.pick(&["a", "b", "c", "d"]).unwrap())
}

/// The create of a private record (see [`PRIVATE`]).
pub fn private_create(rng: &mut Rng, key: &RecordKey) -> Vec<Body> {
    vec![Body::RecordCreate {
        key: key.clone(),
        fields: vec![(0, good(rng)), (1, good(rng))],
        tags: vec!["t1".into()],
    }]
}

/// One change of a private record, with bases from the local view, as one
/// commit (sometimes a group with a filler create). A delete only comes
/// last, so nothing edits a deleted record.
pub fn private_change(
    rng: &mut Rng,
    dev: &Device,
    key: &RecordKey,
    last: bool,
) -> Result<Option<(Vec<Body>, bool)>> {
    let Some(rec) = dev.record(key)? else {
        return Ok(None);
    };
    if rec.status == Status::Deleted {
        return Ok(None);
    }
    let body = match rng.below(if last { 6 } else { 5 }) {
        0 | 1 => {
            let mut f: Vec<(u32, Vec<u8>)> = Vec::new();
            for field in [0u32, 1, 2] {
                if rng.chance(0.5) {
                    f.push((field, good(rng)));
                }
            }
            if f.is_empty() {
                f.push((0, good(rng)));
            }
            builder::edit(&dev.hooks().schema, key, &rec, f)
        }
        2 => builder::archive(key, &rec),
        3 => builder::restore(key, &rec),
        4 => {
            let t = rng.pick(&["t1", "t2", "t3"]).unwrap().to_string();
            if rec.tags.contains(&t) {
                Body::TagsChange {
                    key: key.clone(),
                    add: vec![],
                    remove: vec![t],
                }
            } else {
                Body::TagsChange {
                    key: key.clone(),
                    add: vec![t],
                    remove: vec![],
                }
            }
        }
        _ => builder::delete(key, &rec),
    };
    if rng.chance(0.3) {
        let filler = RecordKey::new(PRIVATE, format!("p{:016x}", rng.next_u64()));
        let mut v = vec![body];
        v.extend(private_create(rng, &filler));
        if rng.chance(0.5) {
            v.reverse();
        }
        return Ok(Some((v, true)));
    }
    Ok(Some((vec![body], false)))
}

/// The record that a body names, if any.
pub fn body_key(b: &Body) -> Option<&RecordKey> {
    match b {
        Body::RecordCreate { key, .. }
        | Body::RecordEdit { key, .. }
        | Body::RecordDelete { key, .. }
        | Body::RecordArchive { key, .. }
        | Body::RecordRestore { key, .. }
        | Body::TagsChange { key, .. } => Some(key),
        _ => None,
    }
}

/// A short description of bodies, for traces.
pub fn describe(bodies: &[Body]) -> String {
    let v: Vec<String> = bodies
        .iter()
        .map(|b| match b {
            Body::RecordCreate { key, .. } => format!("create {:?}", key.id),
            Body::RecordEdit { key, fields, .. } => {
                format!(
                    "edit {:?} {:?}",
                    key.id,
                    fields.iter().map(|f| f.field).collect::<Vec<_>>()
                )
            }
            Body::RecordDelete { key, .. } => format!("delete {:?}", key.id),
            Body::RecordArchive { key, .. } => format!("archive {:?}", key.id),
            Body::RecordRestore { key, .. } => format!("restore {:?}", key.id),
            Body::TagsChange { key, .. } => format!("tags {:?}", key.id),
            Body::Review { card, .. } => format!("review {card:?}"),
            Body::ReviewUndo { review } => format!("undo {review:?}"),
            Body::ScheduleSet { card, op, .. } => format!("schedule {card:?} {op:?}"),
            Body::CardRemap { old, new } => format!("remap {old:?}->{new:?}"),
            Body::ReviewHistoryDelete { cards } => format!("history delete {cards:?}"),
            Body::ConflictResolve { conflict, .. } => format!("resolve {conflict:?}"),
            Body::FsrsParamsSet { preset, .. } => format!("fsrs {preset:?}"),
        })
        .collect();
    v.join(", ")
}
