//! The server's decisions (§6.1, §6.3, §7) and the device's optimistic
//! outcome for its local view.
//!
//! Only the server calls [`decide`]. Every replica applies its result with
//! [`apply_event`](crate::state::apply_event); no replica runs the check
//! again (§6.4).

use std::collections::{BTreeSet, HashSet};

use crate::error::Result;
use crate::event::{Body, Event, FieldChange, MAX_EVENT_BYTES};
use crate::hooks::Hooks;
use crate::outcome::{ConflictInfo, ConflictKind, Outcome, parse_conflict};
use crate::record::{CardEventKind, Field, Record};
use crate::state::{StateRead, StateStore, resolve_card};
use crate::types::{
    CONFLICT_TYPE, DeviceId, FSRS_PARAMS_TYPE, FieldId, RESERVED_TYPES_START, RecordKey, Status,
    Version,
};

/// The clock guard limit: 5 minutes (§7).
pub const CLOCK_GUARD_MS: i64 = 5 * 60 * 1000;
/// Maximum length of one tag, in bytes.
pub const MAX_TAG_BYTES: usize = 1024;

/// True when a field's version is the base version.
fn field_matches(cur: Option<&Field>, base: &Version) -> bool {
    match base {
        Version::Seq(s) => cur.map_or(Version::ZERO, |f| f.version) == Version::Seq(*s),
        Version::Event(e) => cur.and_then(|f| f.last_event) == Some(*e),
    }
}

fn record_matches(rec: &Record, base: &Version) -> bool {
    match base {
        Version::Seq(s) => rec.version == Version::Seq(*s),
        Version::Event(e) => rec.last_event == Some(*e),
    }
}

/// A conflicting field with the version of the value that stays.
fn conflict_field(rec: &Record, f: FieldId) -> (FieldId, Version) {
    (f, rec.fields.get(&f).map_or(Version::ZERO, |x| x.version))
}

/// The per-field check of §6.1. Returns the fields to apply and the fields
/// that conflict.
fn field_check<'a>(
    rec: &Record,
    changes: impl Iterator<Item = (FieldId, Version, &'a [u8])>,
) -> (Vec<FieldId>, Vec<(FieldId, Version)>) {
    let mut applied = Vec::new();
    let mut conflicts = Vec::new();
    for (f, base, value) in changes {
        let cur = rec.fields.get(&f);
        if field_matches(cur, &base) {
            applied.push(f);
        } else if cur.map(|c| c.value.as_slice()) == Some(value) {
            // Newer, but the same value: no change and no conflict.
        } else {
            conflicts.push(conflict_field(rec, f));
        }
    }
    (applied, conflicts)
}

/// Fields of `changes` whose value differs from the record.
fn differing<'a>(
    rec: &Record,
    changes: impl Iterator<Item = (FieldId, &'a [u8])>,
) -> Vec<(FieldId, Version)> {
    changes
        .filter(|(f, v)| rec.value(*f) != Some(*v))
        .map(|(f, _)| conflict_field(rec, f))
        .collect()
}

fn push_conflict(
    out: &mut Outcome,
    target: &RecordKey,
    kind: ConflictKind,
    fields: Vec<(FieldId, Version)>,
) {
    let index = out.conflicts.len() as u16;
    out.conflicts.push(ConflictInfo {
        index,
        target: target.clone(),
        kind,
        fields,
    });
}

fn dup_fields(ids: impl Iterator<Item = FieldId>) -> bool {
    let mut seen = HashSet::new();
    ids.into_iter().any(|f| !seen.insert(f))
}

fn check_tags(tags: &[String]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for t in tags {
        if t.is_empty() || t.len() > MAX_TAG_BYTES {
            return Err("invalid tag".into());
        }
        if !seen.insert(t) {
            return Err("duplicate tag".into());
        }
    }
    Ok(())
}

fn user_type(key: &RecordKey) -> Result<(), String> {
    if key.rtype >= RESERVED_TYPES_START {
        Err(format!("record type {} is reserved", key.rtype))
    } else {
        Ok(())
    }
}

fn must_exist(st: &mut dyn StateRead, key: &RecordKey) -> Result<Result<Record, String>> {
    Ok(st.record(key)?.ok_or_else(|| "no such record".to_string()))
}

/// Structural validation done by the sync crate before the [`Validator`]
/// hook (§9.5). `Ok(Err(reason))` rejects the event. `retired`: device IDs
/// that the sender held before (§9.4); its reviews under them are its own.
///
/// [`Validator`]: crate::hooks::Validator
pub fn structural(
    st: &mut dyn StateRead,
    ev: &Event,
    retired: &BTreeSet<DeviceId>,
) -> Result<Result<(), String>> {
    macro_rules! tryr {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(r) => return Ok(Err(r)),
            }
        };
    }
    match &ev.body {
        Body::RecordCreate { key, fields, tags } => {
            tryr!(user_type(key));
            if dup_fields(fields.iter().map(|f| f.0)) {
                return Ok(Err("duplicate field".into()));
            }
            tryr!(check_tags(tags));
        }
        Body::RecordEdit { key, fields, .. } => {
            tryr!(user_type(key));
            if fields.is_empty() {
                return Ok(Err("empty edit".into()));
            }
            if dup_fields(fields.iter().map(|f| f.field)) {
                return Ok(Err("duplicate field".into()));
            }
            tryr!(must_exist(st, key)?);
        }
        Body::RecordDelete { key, .. }
        | Body::RecordArchive { key, .. }
        | Body::RecordRestore { key, .. } => {
            tryr!(user_type(key));
            tryr!(must_exist(st, key)?);
        }
        Body::TagsChange { key, add, remove } => {
            tryr!(user_type(key));
            tryr!(check_tags(add));
            tryr!(check_tags(remove));
            if add.iter().any(|t| remove.contains(t)) {
                return Ok(Err("tag both added and removed".into()));
            }
            tryr!(must_exist(st, key)?);
        }
        Body::ConflictResolve {
            conflict, fields, ..
        } => {
            let ckey = RecordKey {
                rtype: CONFLICT_TYPE,
                id: conflict.clone(),
            };
            let crec = tryr!(must_exist(st, &ckey)?);
            let Ok(view) = parse_conflict(conflict, &crec) else {
                return Ok(Err("not a conflict".into()));
            };
            if dup_fields(fields.iter().map(|f| f.field)) {
                return Ok(Err("duplicate field".into()));
            }
            tryr!(must_exist(st, &view.target)?);
        }
        Body::ReviewUndo { review } => match st.card_event(review)? {
            Some(e) if e.kind == CardEventKind::Review => {
                if review.device != ev.id.device && !retired.contains(&review.device) {
                    return Ok(Err("a device can undo only its own reviews".into()));
                }
            }
            _ => return Ok(Err("no such review".into())),
        },
        Body::CardRemap { old, new } => {
            if old == new {
                return Ok(Err("remap to the same card".into()));
            }
        }
        Body::ReviewHistoryDelete { cards } => {
            if cards.is_empty() {
                return Ok(Err("no cards".into()));
            }
        }
        Body::Review { .. } | Body::ScheduleSet { .. } | Body::FsrsParamsSet { .. } => {}
    }
    Ok(Ok(()))
}

/// Computes the server outcome of an event against the current server
/// state (§6.1, §6.3, §7). `size` is the encoded size of the event.
/// `retired`: as for [`structural`].
pub fn decide(
    st: &mut dyn StateStore,
    hooks: &Hooks,
    ev: &Event,
    size: usize,
    server_time: i64,
    retired: &BTreeSet<DeviceId>,
) -> Result<Outcome> {
    let mut out = Outcome::applied();
    if ev.device_time > server_time.saturating_add(CLOCK_GUARD_MS) {
        out.device_time = Some(server_time);
    }
    let schema = &hooks.schema;
    if let Body::Review { card, .. } = &ev.body {
        // A review is never rejected. A review of a deleted card restores the
        // card as archived and answered.
        let card = resolve_card(st, card)?;
        if let Some(rec) = st.record(&RecordKey {
            rtype: schema.card_type,
            id: card,
        })? && rec.status == Status::Deleted
        {
            out.status_change = Some(Status::Archived);
        }
        return Ok(out);
    }
    let reject = |out: Outcome, r: String| Outcome {
        status: crate::outcome::OutcomeStatus::Rejected(r),
        ..out
    };
    if size > MAX_EVENT_BYTES {
        return Ok(reject(out, "event too large".into()));
    }
    if let Err(r) = structural(st, ev, retired)? {
        return Ok(reject(out, r));
    }
    // Without a type base the whole-record rule of §6.1 cannot apply, and
    // an edit could merge into a record whose type changed under it.
    if let Body::RecordEdit {
        key,
        type_base: None,
        ..
    } = &ev.body
        && schema.type_field(key.rtype).is_some()
    {
        return Ok(reject(out, "edit without a type base".into()));
    }
    if let Err(r) = hooks.validator.validate(ev, st) {
        return Ok(reject(out, r));
    }
    match &ev.body {
        Body::RecordCreate { key, fields, .. } => {
            let Some(rec) = st.record(key)? else {
                out.applied = fields.iter().map(|f| f.0).collect();
                return Ok(out);
            };
            let vals = || fields.iter().map(|(f, v)| (*f, v.as_slice()));
            if rec.status == Status::Deleted {
                let d = differing(&rec, vals());
                if !d.is_empty() {
                    push_conflict(&mut out, key, ConflictKind::EditOnDeleted, d);
                }
                return Ok(out);
            }
            if let Some(tf) = schema.type_field(key.rtype)
                && let (Some(cur), Some((_, new))) =
                    (rec.value(tf), fields.iter().find(|f| f.0 == tf))
                && cur != new.as_slice()
            {
                push_conflict(
                    &mut out,
                    key,
                    ConflictKind::WholeRecord,
                    differing(&rec, vals()),
                );
                return Ok(out);
            }
            let (applied, conflicts) = field_check(
                &rec,
                fields
                    .iter()
                    .map(|(f, v)| (*f, Version::ZERO, v.as_slice())),
            );
            out.applied = applied;
            if !conflicts.is_empty() {
                push_conflict(&mut out, key, ConflictKind::Field, conflicts);
            }
        }
        Body::RecordEdit {
            key,
            type_base,
            fields,
        } => {
            let rec = st.record(key)?.expect("checked by structural");
            let vals = || fields.iter().map(|c| (c.field, c.value.as_slice()));
            if rec.status == Status::Deleted {
                let d = differing(&rec, vals());
                if !d.is_empty() {
                    push_conflict(&mut out, key, ConflictKind::EditOnDeleted, d);
                }
                return Ok(out);
            }
            if let (Some(tf), Some(tb)) = (schema.type_field(key.rtype), type_base)
                && !field_matches(rec.fields.get(&tf), tb)
            {
                let d = differing(&rec, vals());
                if !d.is_empty() {
                    push_conflict(&mut out, key, ConflictKind::WholeRecord, d);
                }
                return Ok(out);
            }
            let (applied, conflicts) = field_check(&rec, changes(fields));
            out.applied = applied;
            if !conflicts.is_empty() {
                push_conflict(&mut out, key, ConflictKind::Field, conflicts);
            }
        }
        Body::RecordDelete { key, base } => {
            let rec = st.record(key)?.expect("checked by structural");
            if rec.status != Status::Deleted {
                if record_matches(&rec, base) {
                    out.status_change = Some(Status::Deleted);
                } else {
                    push_conflict(&mut out, key, ConflictKind::StaleDelete, Vec::new());
                }
            }
        }
        Body::RecordArchive { key, .. } => {
            let rec = st.record(key)?.expect("checked by structural");
            if rec.status == Status::Live {
                out.status_change = Some(Status::Archived);
            }
        }
        Body::RecordRestore { key, .. } => {
            let rec = st.record(key)?.expect("checked by structural");
            if rec.status != Status::Live {
                out.status_change = Some(Status::Live);
            }
        }
        Body::ConflictResolve {
            conflict,
            fields,
            restore,
        } => {
            let ckey = RecordKey {
                rtype: CONFLICT_TYPE,
                id: conflict.clone(),
            };
            let crec = st.record(&ckey)?.expect("checked by structural");
            let view = parse_conflict(conflict, &crec)?;
            let target = st.record(&view.target)?.expect("checked by structural");
            out.conflict_closed = view.is_open();
            let mut deleted = target.status == Status::Deleted;
            if *restore && deleted {
                out.status_change = Some(Status::Live);
                deleted = false;
            }
            if deleted {
                let d = differing(
                    &target,
                    fields.iter().map(|c| (c.field, c.value.as_slice())),
                );
                if !d.is_empty() {
                    push_conflict(&mut out, &view.target, ConflictKind::EditOnDeleted, d);
                }
            } else {
                let (applied, conflicts) = field_check(&target, changes(fields));
                out.applied = applied;
                if !conflicts.is_empty() {
                    push_conflict(&mut out, &view.target, ConflictKind::Field, conflicts);
                }
            }
        }
        Body::FsrsParamsSet { .. } => out.applied = vec![0, 1],
        Body::TagsChange { .. }
        | Body::ReviewUndo { .. }
        | Body::ScheduleSet { .. }
        | Body::CardRemap { .. }
        | Body::ReviewHistoryDelete { .. }
        | Body::Review { .. } => {}
    }
    Ok(out)
}

fn changes(fields: &[FieldChange]) -> impl Iterator<Item = (FieldId, Version, &[u8])> {
    fields.iter().map(|c| (c.field, c.base, c.value.as_slice()))
}

/// The outcome that a device assumes for its own unconfirmed event in its
/// local view: everything applies.
pub fn optimistic(st: &mut dyn StateRead, hooks: &Hooks, ev: &Event) -> Result<Outcome> {
    let mut out = Outcome::applied();
    match &ev.body {
        Body::RecordCreate { fields, .. } => out.applied = fields.iter().map(|f| f.0).collect(),
        Body::RecordEdit { fields, .. } => out.applied = fields.iter().map(|c| c.field).collect(),
        Body::RecordDelete { key, .. } => {
            if st.record(key)?.is_some_and(|r| r.status != Status::Deleted) {
                out.status_change = Some(Status::Deleted);
            }
        }
        Body::RecordArchive { key, .. } => {
            if st.record(key)?.is_some_and(|r| r.status == Status::Live) {
                out.status_change = Some(Status::Archived);
            }
        }
        Body::RecordRestore { key, .. } => {
            if st.record(key)?.is_some_and(|r| r.status != Status::Live) {
                out.status_change = Some(Status::Live);
            }
        }
        Body::ConflictResolve {
            conflict,
            fields,
            restore,
        } => {
            out.applied = fields.iter().map(|c| c.field).collect();
            let ckey = RecordKey {
                rtype: CONFLICT_TYPE,
                id: conflict.clone(),
            };
            if let Some(crec) = st.record(&ckey)?
                && let Ok(view) = parse_conflict(conflict, &crec)
            {
                out.conflict_closed = view.is_open();
                if *restore
                    && st
                        .record(&view.target)?
                        .is_some_and(|r| r.status == Status::Deleted)
                {
                    out.status_change = Some(Status::Live);
                }
            }
        }
        Body::Review { card, .. } => {
            let card = resolve_card(st, card)?;
            if st
                .record(&RecordKey {
                    rtype: hooks.schema.card_type,
                    id: card,
                })?
                .is_some_and(|r| r.status == Status::Deleted)
            {
                out.status_change = Some(Status::Archived);
            }
        }
        Body::FsrsParamsSet { .. } => out.applied = vec![0, 1],
        _ => {}
    }
    Ok(out)
}

/// The record keys that an event reads or writes in a state, for the
/// partial rebuild of a local view (§8.4). Card events count under the
/// card's record key. `states` are looked up for conflict targets, remap
/// chains, and undo targets.
pub fn touched_keys(
    ev: &Event,
    out: Option<&Outcome>,
    hooks: &Hooks,
    states: &mut [&mut dyn StateRead],
) -> Result<BTreeSet<RecordKey>> {
    let ct = hooks.schema.card_type;
    let mut s = BTreeSet::new();
    let card_keys = |s: &mut BTreeSet<RecordKey>,
                     states: &mut [&mut dyn StateRead],
                     card: &crate::types::RecordId|
     -> Result<()> {
        s.insert(RecordKey {
            rtype: ct,
            id: card.clone(),
        });
        for st in states.iter_mut() {
            let r = resolve_card(*st, card)?;
            s.insert(RecordKey { rtype: ct, id: r });
        }
        Ok(())
    };
    match &ev.body {
        Body::RecordCreate { key, .. }
        | Body::RecordEdit { key, .. }
        | Body::RecordDelete { key, .. }
        | Body::RecordArchive { key, .. }
        | Body::RecordRestore { key, .. }
        | Body::TagsChange { key, .. } => {
            s.insert(key.clone());
        }
        Body::ConflictResolve { conflict, .. } => {
            let ckey = RecordKey {
                rtype: CONFLICT_TYPE,
                id: conflict.clone(),
            };
            for st in states.iter_mut() {
                if let Some(c) = st.record(&ckey)?
                    && let Ok(v) = parse_conflict(conflict, &c)
                {
                    s.insert(v.target);
                }
            }
            s.insert(ckey);
        }
        Body::Review { card, .. } | Body::ScheduleSet { card, .. } => {
            card_keys(&mut s, states, card)?;
            // The event may already sit on another card in a state (after
            // a remap that one state applied in another order).
            for st in states.iter_mut() {
                if let Some(e) = st.card_event(&ev.id)? {
                    s.insert(RecordKey {
                        rtype: ct,
                        id: e.card,
                    });
                }
            }
        }
        Body::ReviewUndo { review } => {
            for st in states.iter_mut() {
                if let Some(e) = st.card_event(review)? {
                    s.insert(RecordKey {
                        rtype: ct,
                        id: e.card,
                    });
                }
            }
        }
        Body::CardRemap { old, new } => {
            card_keys(&mut s, states, old)?;
            card_keys(&mut s, states, new)?;
        }
        Body::ReviewHistoryDelete { cards } => {
            for c in cards {
                card_keys(&mut s, states, c)?;
            }
        }
        Body::FsrsParamsSet { preset, .. } => {
            s.insert(RecordKey {
                rtype: FSRS_PARAMS_TYPE,
                id: preset.clone(),
            });
        }
    }
    if let Some(o) = out {
        for c in &o.conflicts {
            s.insert(RecordKey {
                rtype: CONFLICT_TYPE,
                id: crate::event::conflict_id(&ev.id, c.index),
            });
            s.insert(c.target.clone());
        }
    }
    Ok(s)
}
