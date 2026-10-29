//! Replica state storage and the one function that applies an event with its
//! outcome to a replica state.
//!
//! The server and every device call [`apply_event`] with the server's
//! outcome, in `seq` order, so all confirmed states are the same function of
//! the log (§6.4, §8.4). A device builds its local view with the same
//! function and an optimistic outcome for its own unconfirmed events.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::cbor;
use crate::digest::{self, Digest, card_bucket, rejection_bucket};
use crate::error::{Result, decode_err};
use crate::event::{Body, Event};
use crate::hooks::{Hooks, ReplayReview};
use crate::outcome::{
    Outcome, OutcomeStatus, conflict_field, conflict_record_values, parse_conflict,
};
use crate::record::{
    BucketContents, CardEvent, CardEventKind, CardState, Field, Record, Rejection, Remap,
};
use crate::types::{
    CONFLICT_TYPE, EventId, FSRS_PARAMS_TYPE, Hash, RecordId, RecordKey, RecordType, Seq, Status,
    Version,
};

/// Read access to a replica state.
pub trait StateRead {
    fn record(&mut self, key: &RecordKey) -> Result<Option<Record>>;
    fn card_event(&mut self, id: &EventId) -> Result<Option<CardEvent>>;
    /// All events of a card, in any order.
    fn card_events(&mut self, card: &RecordId) -> Result<Vec<CardEvent>>;
    fn remap(&mut self, old: &RecordId) -> Result<Option<Remap>>;
    fn card_state(&mut self, card: &RecordId) -> Result<Option<CardState>>;
}

/// Write access to a replica state. Implementations store rows; they do not
/// maintain digests or derived state ([`Tracked`] does).
pub trait StateStore: StateRead {
    /// Writes a record with all its fields and tags. `None` removes it (only
    /// bucket repair and snapshot install remove records).
    fn put_record(&mut self, key: &RecordKey, rec: Option<&Record>) -> Result<()>;
    /// Writes a record that the store does not hold yet.
    fn insert_record(&mut self, key: &RecordKey, rec: &Record) -> Result<()> {
        self.put_record(key, Some(rec))
    }
    /// Inserts or replaces a card event by event ID.
    fn put_card_event(&mut self, ev: &CardEvent) -> Result<()>;
    fn delete_card_event(&mut self, id: &EventId) -> Result<()>;
    fn put_remap(&mut self, old: &RecordId, r: Option<&Remap>) -> Result<()>;
    fn put_rejection(&mut self, r: &Rejection) -> Result<()>;
    fn put_card_state(&mut self, card: &RecordId, s: Option<&CardState>) -> Result<()>;
    fn bucket_digest(&mut self, b: u8) -> Result<Digest>;
    fn put_bucket_digest(&mut self, b: u8, d: &Digest) -> Result<()>;
    fn bucket_contents(&mut self, b: u8) -> Result<BucketContents>;
    fn card_states(&mut self, b: u8) -> Result<Vec<(RecordId, CardState)>>;
    /// Removes every item of bucket `b`, its card states, and its digest.
    fn clear_bucket(&mut self, b: u8) -> Result<()>;
}

/// Follows `card_remap` entries from `card` to the card that owns its
/// events now.
pub fn resolve_card(st: &mut dyn StateRead, card: &RecordId) -> Result<RecordId> {
    let mut c = card.clone();
    for _ in 0..64 {
        match st.remap(&c)? {
            Some(r) => c = r.new,
            None => return Ok(c),
        }
    }
    Ok(c)
}

/// Computes a card's derived state from its events (§7).
pub fn compute_card_state(
    hooks: &Hooks,
    card: &RecordId,
    events: &[CardEvent],
) -> Option<CardState> {
    let mut live: Vec<&CardEvent> = events.iter().filter(|e| e.live).collect();
    if live.is_empty() {
        return None;
    }
    live.sort_by_key(|e| e.order_key());
    let schedule = live.last().map(|e| e.state.clone());
    let reset = live
        .iter()
        .rev()
        .find(|e| matches!(e.kind, CardEventKind::Schedule(op) if op.resets_memory()))
        .map(|e| e.order_key());
    let reviews: Vec<ReplayReview<'_>> = live
        .iter()
        .filter(|e| e.kind == CardEventKind::Review)
        .filter(|e| reset.is_none_or(|r| e.order_key() > r))
        .map(|e| ReplayReview {
            id: e.id,
            time: e.time,
            grade: e.grade,
            duration_ms: e.duration_ms,
            state_before: &e.state_before,
            state_after: &e.state,
        })
        .collect();
    let memory = if reviews.is_empty() {
        None
    } else {
        hooks.replay.replay(card, &reviews)
    };
    let answered = live.iter().any(|e| e.kind == CardEventKind::Review);
    Some(CardState {
        schedule,
        memory,
        answered,
    })
}

/// Media references of a record (the blob IDs that its values name).
pub fn record_media_refs(hooks: &Hooks, key: &RecordKey, rec: &Record) -> BTreeSet<Hash> {
    let mut out = BTreeSet::new();
    if key.rtype == CONFLICT_TYPE {
        if let Ok(c) = parse_conflict(&key.id, rec) {
            for f in &c.fields {
                if let Some(v) = &f.current {
                    out.extend(hooks.media.refs(c.target.rtype, f.field, v));
                }
                out.extend(hooks.media.refs(c.target.rtype, f.field, &f.proposed));
            }
        }
    } else {
        for (fid, f) in &rec.fields {
            out.extend(hooks.media.refs(key.rtype, *fid, &f.value));
        }
    }
    out
}

/// A state store wrapper that maintains bucket digests, recomputes the
/// derived card state, and collects media reference changes.
pub struct Tracked<'a> {
    st: &'a mut dyn StateStore,
    hooks: &'a Hooks,
    digests: Option<BTreeMap<u8, Digest>>,
    dirty_cards: BTreeSet<RecordId>,
    media: Option<BTreeMap<Hash, i64>>,
}

impl<'a> Tracked<'a> {
    pub fn new(st: &'a mut dyn StateStore, hooks: &'a Hooks, digest: bool, media: bool) -> Self {
        Tracked {
            st,
            hooks,
            digests: digest.then(BTreeMap::new),
            dirty_cards: BTreeSet::new(),
            media: media.then(BTreeMap::new),
        }
    }

    pub fn st(&mut self) -> &mut dyn StateStore {
        &mut *self.st
    }

    pub fn hooks(&self) -> &Hooks {
        self.hooks
    }

    fn card_type(&self) -> RecordType {
        self.hooks.schema.card_type
    }

    fn change(&mut self, b: u8, add: &[Hash], sub: &[Hash]) -> Result<()> {
        if let Some(map) = self.digests.as_mut() {
            let d = match map.get_mut(&b) {
                Some(d) => d,
                None => {
                    let cur = self.st.bucket_digest(b)?;
                    map.entry(b).or_insert(cur)
                }
            };
            for t in sub {
                d.sub(t);
            }
            for t in add {
                d.add(t);
            }
        }
        Ok(())
    }

    pub fn set_record(
        &mut self,
        key: &RecordKey,
        old: Option<&Record>,
        new: Option<&Record>,
    ) -> Result<()> {
        if self.digests.is_some() {
            let sub = old
                .map(|r| digest::record_terms(key, r))
                .unwrap_or_default();
            let add = new
                .map(|r| digest::record_terms(key, r))
                .unwrap_or_default();
            self.change(key.bucket(), &add, &sub)?;
        }
        if let Some(m) = &mut self.media {
            let o = old
                .map(|r| record_media_refs(self.hooks, key, r))
                .unwrap_or_default();
            let n = new
                .map(|r| record_media_refs(self.hooks, key, r))
                .unwrap_or_default();
            for h in o.difference(&n) {
                *m.entry(*h).or_default() -= 1;
            }
            for h in n.difference(&o) {
                *m.entry(*h).or_default() += 1;
            }
        }
        match (old, new) {
            (None, Some(n)) => self.st.insert_record(key, n),
            _ => self.st.put_record(key, new),
        }
    }

    pub fn set_card_event(
        &mut self,
        old: Option<&CardEvent>,
        new: Option<&CardEvent>,
    ) -> Result<()> {
        let ct = self.card_type();
        if let Some(o) = old {
            self.change(
                card_bucket(ct, &o.card.0),
                &[],
                &[digest::card_event_term(ct, o)],
            )?;
            self.dirty_cards.insert(o.card.clone());
        }
        if let Some(n) = new {
            self.change(
                card_bucket(ct, &n.card.0),
                &[digest::card_event_term(ct, n)],
                &[],
            )?;
            self.dirty_cards.insert(n.card.clone());
            self.st.put_card_event(n)
        } else if let Some(o) = old {
            self.st.delete_card_event(&o.id)
        } else {
            Ok(())
        }
    }

    pub fn set_remap(
        &mut self,
        old_card: &RecordId,
        old: Option<&Remap>,
        new: Option<&Remap>,
    ) -> Result<()> {
        let ct = self.card_type();
        let b = card_bucket(ct, &old_card.0);
        let sub: Vec<Hash> = old.iter().map(|r| digest::remap_term(ct, r)).collect();
        let add: Vec<Hash> = new.iter().map(|r| digest::remap_term(ct, r)).collect();
        self.change(b, &add, &sub)?;
        self.st.put_remap(old_card, new)
    }

    pub fn add_rejection(&mut self, r: &Rejection) -> Result<()> {
        self.change(
            rejection_bucket(&r.event),
            &[digest::rejection_term(r)],
            &[],
        )?;
        self.st.put_rejection(r)
    }

    pub fn mark_card(&mut self, card: &RecordId) {
        self.dirty_cards.insert(card.clone());
    }

    /// Writes the bucket digests and the derived card states. Returns the
    /// media reference changes (blob ID to delta), if tracked.
    pub fn finish(self) -> Result<BTreeMap<Hash, i64>> {
        if let Some(map) = &self.digests {
            for (b, d) in map {
                self.st.put_bucket_digest(*b, d)?;
            }
        }
        for card in &self.dirty_cards {
            let evs = self.st.card_events(card)?;
            let s = compute_card_state(self.hooks, card, &evs);
            self.st.put_card_state(card, s.as_ref())?;
        }
        Ok(self
            .media
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, d)| *d != 0)
            .collect())
    }
}

fn set_field(rec: &mut Record, f: u32, value: &[u8], ver: Version, last: EventId) {
    rec.fields.insert(
        f,
        Field {
            value: value.to_vec(),
            version: ver,
            last_event: Some(last),
        },
    );
}

/// Applies an event and its outcome to a state.
///
/// - `ver`: the version that changes get. `Version::Seq(seq)` in a confirmed
///   state (for a group member: the `seq` of the group's last event);
///   `Version::Event(id)` in a local view.
/// - `seq`: the event's own `seq` (0 in a local view).
pub fn apply_event(
    t: &mut Tracked<'_>,
    ev: &Event,
    out: &Outcome,
    ver: Version,
    seq: Seq,
) -> Result<()> {
    match &out.status {
        OutcomeStatus::Rejected(reason) => {
            if seq > 0 {
                t.add_rejection(&Rejection {
                    event: ev.id,
                    seq,
                    kind: ev.kind() as u16,
                    reason: reason.clone(),
                })?;
            }
            return Ok(());
        }
        OutcomeStatus::Pending => return Err(decode_err("apply_event: pending outcome")),
        OutcomeStatus::Applied => {}
    }
    let last = ev.id;
    let card_type = t.card_type();
    let time = out.device_time.unwrap_or(ev.device_time);
    match &ev.body {
        Body::RecordCreate { key, fields, tags } => {
            let old = t.st().record(key)?;
            let mut rec = old.clone().unwrap_or_default();
            let mut changed = old.is_none();
            for f in &out.applied {
                if let Some((_, v)) = fields.iter().find(|(id, _)| id == f) {
                    set_field(&mut rec, *f, v, ver, last);
                    changed = true;
                }
            }
            for tag in tags {
                changed |= rec.tags.insert(tag.clone());
            }
            if let Some(s) = out.status_change {
                rec.status = s;
                changed = true;
            }
            if changed {
                rec.version = ver;
                rec.last_event = Some(last);
                t.set_record(key, old.as_ref(), Some(&rec))?;
            }
        }
        Body::RecordEdit { key, fields, .. } => {
            if let Some(old) = t.st().record(key)? {
                let mut rec = old.clone();
                let mut changed = false;
                for f in &out.applied {
                    if let Some(c) = fields.iter().find(|c| c.field == *f) {
                        set_field(&mut rec, *f, &c.value, ver, last);
                        changed = true;
                    }
                }
                if let Some(s) = out.status_change {
                    rec.status = s;
                    changed = true;
                }
                if changed {
                    rec.version = ver;
                    rec.last_event = Some(last);
                    t.set_record(key, Some(&old), Some(&rec))?;
                }
            }
        }
        Body::RecordDelete { key, .. }
        | Body::RecordArchive { key, .. }
        | Body::RecordRestore { key, .. } => {
            if let Some(s) = out.status_change
                && let Some(old) = t.st().record(key)?
            {
                let mut rec = old.clone();
                rec.status = s;
                rec.version = ver;
                rec.last_event = Some(last);
                t.set_record(key, Some(&old), Some(&rec))?;
            }
        }
        Body::TagsChange { key, add, remove } => {
            if let Some(old) = t.st().record(key)? {
                let mut rec = old.clone();
                let mut changed = false;
                for tag in add {
                    changed |= rec.tags.insert(tag.clone());
                }
                for tag in remove {
                    changed |= rec.tags.remove(tag);
                }
                if changed {
                    rec.version = ver;
                    rec.last_event = Some(last);
                    t.set_record(key, Some(&old), Some(&rec))?;
                }
            }
        }
        Body::ConflictResolve {
            conflict, fields, ..
        } => {
            let ckey = RecordKey {
                rtype: CONFLICT_TYPE,
                id: conflict.clone(),
            };
            if let Some(crec) = t.st().record(&ckey)? {
                let view = parse_conflict(conflict, &crec)?;
                if let Some(old) = t.st().record(&view.target)? {
                    let mut rec = old.clone();
                    let mut changed = false;
                    if let Some(s) = out.status_change {
                        rec.status = s;
                        changed = true;
                    }
                    for f in &out.applied {
                        if let Some(c) = fields.iter().find(|c| c.field == *f) {
                            set_field(&mut rec, *f, &c.value, ver, last);
                            changed = true;
                        }
                    }
                    if changed {
                        rec.version = ver;
                        rec.last_event = Some(last);
                        t.set_record(&view.target, Some(&old), Some(&rec))?;
                    }
                }
                if out.conflict_closed {
                    let mut c2 = crec.clone();
                    set_field(
                        &mut c2,
                        conflict_field::RESOLVED,
                        &cbor::enc(cbor::event_id_value(&last)),
                        ver,
                        last,
                    );
                    c2.version = ver;
                    c2.last_event = Some(last);
                    t.set_record(&ckey, Some(&crec), Some(&c2))?;
                }
            }
        }
        Body::Review {
            card,
            grade,
            duration_ms,
            state_before,
            state_after,
        } => {
            let card = resolve_card(t.st(), card)?;
            let old = t.st().card_event(&ev.id)?;
            let ce = CardEvent {
                id: ev.id,
                seq,
                card: card.clone(),
                kind: CardEventKind::Review,
                time,
                grade: *grade,
                duration_ms: *duration_ms,
                state_before: state_before.clone(),
                state: state_after.clone(),
                live: true,
            };
            t.set_card_event(old.as_ref(), Some(&ce))?;
            if let Some(s) = out.status_change {
                let key = RecordKey {
                    rtype: card_type,
                    id: card,
                };
                if let Some(old) = t.st().record(&key)? {
                    let mut rec = old.clone();
                    rec.status = s;
                    rec.version = ver;
                    rec.last_event = Some(last);
                    t.set_record(&key, Some(&old), Some(&rec))?;
                }
            }
        }
        Body::ReviewUndo { review } => {
            if let Some(old) = t.st().card_event(review)?
                && old.kind == CardEventKind::Review
                && old.live
            {
                let mut n = old.clone();
                n.live = false;
                t.set_card_event(Some(&old), Some(&n))?;
            }
        }
        Body::ScheduleSet { card, op, state } => {
            let card = resolve_card(t.st(), card)?;
            let old = t.st().card_event(&ev.id)?;
            let ce = CardEvent {
                id: ev.id,
                seq,
                card,
                kind: CardEventKind::Schedule(*op),
                time,
                grade: 0,
                duration_ms: 0,
                state_before: Vec::new(),
                state: state.clone(),
                live: true,
            };
            t.set_card_event(old.as_ref(), Some(&ce))?;
        }
        Body::CardRemap { old, new } => {
            for e in t.st().card_events(old)? {
                let mut n = e.clone();
                n.card = new.clone();
                t.set_card_event(Some(&e), Some(&n))?;
            }
            let prev = t.st().remap(old)?;
            let r = Remap {
                old: old.clone(),
                new: new.clone(),
                seq,
            };
            t.set_remap(old, prev.as_ref(), Some(&r))?;
            if let Some(p) = t.st().remap(new)? {
                t.set_remap(new, Some(&p), None)?;
            }
            t.mark_card(old);
            t.mark_card(new);
        }
        Body::ReviewHistoryDelete { cards } => {
            for c in cards {
                let rc = resolve_card(t.st(), c)?;
                for e in t.st().card_events(&rc)? {
                    t.set_card_event(Some(&e), None)?;
                }
                t.mark_card(&rc);
            }
        }
        Body::FsrsParamsSet {
            preset,
            params,
            fsrs_version,
        } => {
            let key = RecordKey {
                rtype: FSRS_PARAMS_TYPE,
                id: preset.clone(),
            };
            let old = t.st().record(&key)?;
            let mut rec = old.clone().unwrap_or_default();
            set_field(&mut rec, 0, params, ver, last);
            set_field(
                &mut rec,
                1,
                &cbor::enc(ciborium::value::Value::Text(fsrs_version.clone())),
                ver,
                last,
            );
            rec.status = Status::Live;
            rec.version = ver;
            rec.last_event = Some(last);
            t.set_record(&key, old.as_ref(), Some(&rec))?;
        }
    }
    for c in &out.conflicts {
        let key = RecordKey {
            rtype: CONFLICT_TYPE,
            id: crate::event::conflict_id(&ev.id, c.index),
        };
        let old = t.st().record(&key)?;
        // The fields of a conflict are not applied, so the target holds the
        // values the server kept.
        let target = t.st().record(&c.target)?;
        let values = conflict_record_values(c, &ev.id, target.as_ref(), |f| ev.body.proposed(f))?;
        let mut rec = Record::new();
        for (f, v) in values {
            set_field(&mut rec, f, &v, ver, last);
        }
        rec.version = ver;
        rec.last_event = Some(last);
        t.set_record(&key, old.as_ref(), Some(&rec))?;
    }
    Ok(())
}

/// Writes bucket contents into an empty bucket, with its digest. Card
/// states are not written; call [`recompute_cards`].
pub fn write_bucket(
    st: &mut dyn StateStore,
    card_type: RecordType,
    c: &BucketContents,
) -> Result<()> {
    for (k, r) in &c.records {
        st.put_record(k, Some(r))?;
    }
    for e in &c.card_events {
        st.put_card_event(e)?;
    }
    for r in &c.remaps {
        st.put_remap(&r.old, Some(r))?;
    }
    for r in &c.rejections {
        st.put_rejection(r)?;
    }
    st.put_bucket_digest(c.bucket, &c.digest(card_type))
}

/// Recomputes the derived state of the given cards.
pub fn recompute_cards<'a>(
    st: &mut dyn StateStore,
    hooks: &Hooks,
    cards: impl IntoIterator<Item = &'a RecordId>,
) -> Result<()> {
    for c in cards {
        let evs = st.card_events(c)?;
        st.put_card_state(c, compute_card_state(hooks, c, &evs).as_ref())?;
    }
    Ok(())
}

/// The account digest of a state: the sum of its 256 stored bucket digests.
pub fn state_digest(st: &mut dyn StateStore) -> Result<Digest> {
    let mut d = Digest::ZERO;
    for b in 0..=255u8 {
        d.add_digest(&st.bucket_digest(b)?);
    }
    Ok(d)
}

/// A full, canonical dump of a state, for comparisons in tests.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct StateDump {
    pub buckets: Vec<BucketContents>,
    pub card_states: Vec<(RecordId, CardState)>,
}

impl StateDump {
    /// The digests recomputed from the items.
    pub fn digests(&self, card_type: RecordType) -> Vec<Digest> {
        self.buckets.iter().map(|b| b.digest(card_type)).collect()
    }

    /// Describes the first difference to `other`, for failure messages.
    pub fn diff(&self, other: &StateDump) -> Option<String> {
        for (a, b) in self.buckets.iter().zip(&other.buckets) {
            if a != b {
                let ra: BTreeMap<_, _> = a.records.iter().cloned().collect();
                let rb: BTreeMap<_, _> = b.records.iter().cloned().collect();
                for k in ra.keys().chain(rb.keys()) {
                    if ra.get(k) != rb.get(k) {
                        return Some(format!(
                            "bucket {} record {:?}:\n  left:  {:?}\n  right: {:?}",
                            a.bucket,
                            k,
                            ra.get(k),
                            rb.get(k)
                        ));
                    }
                }
                let ea: BTreeMap<_, _> = a.card_events.iter().map(|e| (e.id, e)).collect();
                let eb: BTreeMap<_, _> = b.card_events.iter().map(|e| (e.id, e)).collect();
                for k in ea.keys().chain(eb.keys()) {
                    if ea.get(k) != eb.get(k) {
                        return Some(format!(
                            "bucket {} card event {:?}:\n  left:  {:?}\n  right: {:?}",
                            a.bucket,
                            k,
                            ea.get(k),
                            eb.get(k)
                        ));
                    }
                }
                if a.remaps != b.remaps {
                    return Some(format!(
                        "bucket {} remaps: {:?} vs {:?}",
                        a.bucket, a.remaps, b.remaps
                    ));
                }
                return Some(format!(
                    "bucket {} rejections: {:?} vs {:?}",
                    a.bucket, a.rejections, b.rejections
                ));
            }
        }
        if self.card_states != other.card_states {
            let ca: BTreeMap<_, _> = self.card_states.iter().cloned().collect();
            let cb: BTreeMap<_, _> = other.card_states.iter().cloned().collect();
            for k in ca.keys().chain(cb.keys()) {
                if ca.get(k) != cb.get(k) {
                    return Some(format!(
                        "card state {:?}:\n  left:  {:?}\n  right: {:?}",
                        k,
                        ca.get(k),
                        cb.get(k)
                    ));
                }
            }
        }
        None
    }

    /// Removes rejections (a local view has none).
    pub fn without_rejections(mut self) -> StateDump {
        for b in &mut self.buckets {
            b.rejections.clear();
        }
        self
    }
}

pub fn dump(st: &mut dyn StateStore) -> Result<StateDump> {
    let mut out = StateDump::default();
    for b in 0..=255u8 {
        out.buckets.push(st.bucket_contents(b)?);
        out.card_states.extend(st.card_states(b)?);
    }
    out.card_states.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// An in-memory state. The in-memory server store and the tests use it.
/// Values are behind `Arc`, so a clone (a transaction snapshot) is cheap.
#[derive(Clone)]
pub struct MemState {
    card_type: RecordType,
    records: BTreeMap<(u8, RecordKey), Arc<Record>>,
    card_events: BTreeMap<(u8, RecordId, EventId), Arc<CardEvent>>,
    event_cards: BTreeMap<EventId, RecordId>,
    remaps: BTreeMap<(u8, RecordId), Remap>,
    rejections: BTreeMap<(u8, EventId), Rejection>,
    card_states: BTreeMap<(u8, RecordId), CardState>,
    digests: BTreeMap<u8, Digest>,
}

impl MemState {
    pub fn new(card_type: RecordType) -> MemState {
        MemState {
            card_type,
            records: BTreeMap::new(),
            card_events: BTreeMap::new(),
            event_cards: BTreeMap::new(),
            remaps: BTreeMap::new(),
            rejections: BTreeMap::new(),
            card_states: BTreeMap::new(),
            digests: BTreeMap::new(),
        }
    }

    fn cb(&self, card: &RecordId) -> u8 {
        card_bucket(self.card_type, &card.0)
    }

    /// Builds a state from a dump.
    pub fn from_dump(card_type: RecordType, d: &StateDump) -> Result<MemState> {
        let mut m = MemState::new(card_type);
        for b in &d.buckets {
            write_bucket(&mut m, card_type, b)?;
        }
        for (c, s) in &d.card_states {
            m.put_card_state(c, Some(s))?;
        }
        Ok(m)
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }
}

const EV_MIN: EventId = EventId {
    device: crate::types::DeviceId([0; 16]),
    seq: 0,
};
const EV_MAX: EventId = EventId {
    device: crate::types::DeviceId([0xff; 16]),
    seq: u64::MAX,
};

impl StateRead for MemState {
    fn record(&mut self, key: &RecordKey) -> Result<Option<Record>> {
        Ok(self
            .records
            .get(&(key.bucket(), key.clone()))
            .map(|r| (**r).clone()))
    }

    fn card_event(&mut self, id: &EventId) -> Result<Option<CardEvent>> {
        let Some(card) = self.event_cards.get(id) else {
            return Ok(None);
        };
        let b = self.cb(card);
        Ok(self
            .card_events
            .get(&(b, card.clone(), *id))
            .map(|e| (**e).clone()))
    }

    fn card_events(&mut self, card: &RecordId) -> Result<Vec<CardEvent>> {
        let b = self.cb(card);
        Ok(self
            .card_events
            .range((b, card.clone(), EV_MIN)..=(b, card.clone(), EV_MAX))
            .map(|(_, e)| (**e).clone())
            .collect())
    }

    fn remap(&mut self, old: &RecordId) -> Result<Option<Remap>> {
        let b = self.cb(old);
        Ok(self.remaps.get(&(b, old.clone())).cloned())
    }

    fn card_state(&mut self, card: &RecordId) -> Result<Option<CardState>> {
        let b = self.cb(card);
        Ok(self.card_states.get(&(b, card.clone())).cloned())
    }
}

impl StateStore for MemState {
    fn put_record(&mut self, key: &RecordKey, rec: Option<&Record>) -> Result<()> {
        let k = (key.bucket(), key.clone());
        match rec {
            Some(r) => {
                self.records.insert(k, Arc::new(r.clone()));
            }
            None => {
                self.records.remove(&k);
            }
        }
        Ok(())
    }

    fn put_card_event(&mut self, ev: &CardEvent) -> Result<()> {
        self.delete_card_event(&ev.id)?;
        let b = self.cb(&ev.card);
        self.card_events
            .insert((b, ev.card.clone(), ev.id), Arc::new(ev.clone()));
        self.event_cards.insert(ev.id, ev.card.clone());
        Ok(())
    }

    fn delete_card_event(&mut self, id: &EventId) -> Result<()> {
        if let Some(card) = self.event_cards.remove(id) {
            let b = self.cb(&card);
            self.card_events.remove(&(b, card, *id));
        }
        Ok(())
    }

    fn put_remap(&mut self, old: &RecordId, r: Option<&Remap>) -> Result<()> {
        let k = (self.cb(old), old.clone());
        match r {
            Some(r) => {
                self.remaps.insert(k, r.clone());
            }
            None => {
                self.remaps.remove(&k);
            }
        }
        Ok(())
    }

    fn put_rejection(&mut self, r: &Rejection) -> Result<()> {
        self.rejections
            .insert((rejection_bucket(&r.event), r.event), r.clone());
        Ok(())
    }

    fn put_card_state(&mut self, card: &RecordId, s: Option<&CardState>) -> Result<()> {
        let k = (self.cb(card), card.clone());
        match s {
            Some(s) => {
                self.card_states.insert(k, s.clone());
            }
            None => {
                self.card_states.remove(&k);
            }
        }
        Ok(())
    }

    fn bucket_digest(&mut self, b: u8) -> Result<Digest> {
        Ok(self.digests.get(&b).copied().unwrap_or_default())
    }

    fn put_bucket_digest(&mut self, b: u8, d: &Digest) -> Result<()> {
        if *d == Digest::ZERO {
            self.digests.remove(&b);
        } else {
            self.digests.insert(b, *d);
        }
        Ok(())
    }

    fn bucket_contents(&mut self, b: u8) -> Result<BucketContents> {
        let lo_key = RecordKey {
            rtype: 0,
            id: RecordId(Vec::new()),
        };
        let records = self
            .records
            .range((b, lo_key)..)
            .take_while(|((bb, _), _)| *bb == b)
            .map(|((_, k), r)| (k.clone(), (**r).clone()))
            .collect();
        let mut card_events: Vec<CardEvent> = self
            .card_events
            .range((b, RecordId(Vec::new()), EV_MIN)..)
            .take_while(|((bb, _, _), _)| *bb == b)
            .map(|(_, e)| (**e).clone())
            .collect();
        card_events.sort_by_key(|e| e.id);
        let remaps = self
            .remaps
            .range((b, RecordId(Vec::new()))..)
            .take_while(|((bb, _), _)| *bb == b)
            .map(|(_, r)| r.clone())
            .collect();
        let rejections = self
            .rejections
            .range((b, EV_MIN)..=(b, EV_MAX))
            .map(|(_, r)| r.clone())
            .collect();
        Ok(BucketContents {
            bucket: b,
            records,
            card_events,
            remaps,
            rejections,
        })
    }

    fn card_states(&mut self, b: u8) -> Result<Vec<(RecordId, CardState)>> {
        Ok(self
            .card_states
            .range((b, RecordId(Vec::new()))..)
            .take_while(|((bb, _), _)| *bb == b)
            .map(|((_, c), s)| (c.clone(), s.clone()))
            .collect())
    }

    fn clear_bucket(&mut self, b: u8) -> Result<()> {
        self.records.retain(|(bb, _), _| *bb != b);
        let gone: Vec<EventId> = self
            .card_events
            .keys()
            .filter(|(bb, _, _)| *bb == b)
            .map(|(_, _, id)| *id)
            .collect();
        for id in gone {
            self.delete_card_event(&id)?;
        }
        self.remaps.retain(|(bb, _), _| *bb != b);
        self.rejections.retain(|(bb, _), _| *bb != b);
        self.card_states.retain(|(bb, _), _| *bb != b);
        self.digests.remove(&b);
        Ok(())
    }
}
