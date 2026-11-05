//! The local view (§8.4): applying outbox events on top of the confirmed
//! state, reads, body builders with bases from it, and the checks of §14.

use std::collections::BTreeSet;

use rusqlite::{Connection, params};

use super::outbox::{outbox_row, unconfirmed_events};
use super::sqlite::SqliteState;
use super::{Device, Issue};
use crate::builder;
use crate::check::{optimistic, touched_keys};
use crate::error::{Error, Result};
use crate::event::{Body, Event, Kind};
use crate::hooks::Hooks;
use crate::outcome::{ConflictView, parse_conflict};
use crate::record::{CardEvent, CardState, Record, Rejection};
use crate::state::{
    MemState, StateDump, StateRead, StateStore, Tracked, apply_event, dump, recompute_cards,
};
use crate::types::{CONFLICT_TYPE, FieldId, RecordId, RecordKey, RecordType, Version};

/// Tables that the local view copies from the confirmed state. `records`
/// is last: a record's row is written after its fields, tags, and card
/// state, so that a trigger on it can read them (the core's queue table).
pub(super) const LOCAL_TABLES: [&str; 6] = [
    "fields",
    "tags",
    "card_events",
    "remaps",
    "card_state",
    "records",
];

pub(super) fn apply_local(st: &mut dyn StateStore, hooks: &Hooks, ev: &Event) -> Result<()> {
    let out = optimistic(st, hooks, ev)?;
    let mut t = Tracked::new(st, hooks, false, false);
    apply_event(&mut t, ev, &out, Version::Event(ev.id), 0)?;
    t.finish()?;
    Ok(())
}

/// Rebuilds the local view: all of it (`keys = None`), or the given
/// records plus everything that the outbox events touching them touch
/// (§8.4).
pub(super) fn rebuild_local(
    c: &Connection,
    hooks: &Hooks,
    keys: Option<BTreeSet<RecordKey>>,
) -> Result<()> {
    let ct = hooks.schema.card_type;
    // Nothing in the confirmed state changed: the local view, the
    // confirmed state plus the outbox, is still right. (A pull of the
    // pending events of a large group touches nothing, and decoding the
    // whole outbox for each such round made a push quadratic.)
    if keys.as_ref().is_some_and(|k| k.is_empty()) {
        return Ok(());
    }
    let events = unconfirmed_events(c)?;
    let full = keys.is_none() || events.iter().any(|e| e.kind() == Kind::CardRemap);
    if full {
        for t in LOCAL_TABLES {
            c.execute_batch(&format!(
                "DELETE FROM l_{t}; INSERT INTO l_{t} SELECT * FROM c_{t};"
            ))?;
        }
        let mut l = SqliteState::new(c, "l_", ct);
        for e in &events {
            apply_local(&mut l, hooks, e)?;
        }
        return Ok(());
    }
    let mut keys = keys.unwrap_or_default();
    // Close the key set over the outbox events.
    let mut touched = Vec::with_capacity(events.len());
    {
        let mut cs = SqliteState::new(c, "c_", ct);
        let mut ls = SqliteState::new(c, "l_", ct);
        for e in &events {
            touched.push(touched_keys(e, None, hooks, &mut [&mut cs, &mut ls])?);
        }
    }
    let mut chosen = vec![false; events.len()];
    loop {
        let mut grew = false;
        for (i, t) in touched.iter().enumerate() {
            if !chosen[i] && t.iter().any(|k| keys.contains(k)) {
                chosen[i] = true;
                for k in t {
                    grew |= keys.insert(k.clone());
                }
            }
        }
        if !grew {
            break;
        }
    }
    // Rows equal in both layers stay as they are: a review that the
    // server confirmed leaves its card's record, fields, and state, so
    // they are not written again (each write is a page on the web).
    // The records row last, as in [`LOCAL_TABLES`].
    for k in &keys {
        let a = params![k.rtype, k.id.0];
        for (t, rest) in [("fields", Some("field")), ("tags", Some("tag"))] {
            copy_confirmed(c, t, "rtype=?1 AND id=?2", rest, a)?;
        }
        if k.rtype == ct {
            let a = params![k.id.0];
            copy_confirmed(c, "card_events", "card=?1", Some("event_id"), a)?;
            copy_confirmed(c, "remaps", "old=?1", None, a)?;
            copy_confirmed(c, "card_state", "card=?1", None, a)?;
        }
        copy_confirmed(c, "records", "rtype=?1 AND id=?2", None, a)?;
    }
    let mut l = SqliteState::new(c, "l_", ct);
    for (i, e) in events.iter().enumerate() {
        if chosen[i] {
            apply_local(&mut l, hooks, e)?;
        }
    }
    let cards: Vec<RecordId> = keys
        .iter()
        .filter(|k| k.rtype == ct)
        .map(|k| k.id.clone())
        .collect();
    recompute_cards(&mut l, hooks, &cards)?;
    Ok(())
}

/// Makes the rows of `l_{table}` that match `filter` equal to those of
/// `c_{table}`, writing only the rows that differ. `rest` is the key
/// column beyond the filter, if the filter is not the whole key.
fn copy_confirmed(
    c: &Connection,
    table: &str,
    filter: &str,
    rest: Option<&str>,
    args: &[&dyn rusqlite::ToSql],
) -> Result<()> {
    let gone = match rest {
        Some(col) => format!(
            "DELETE FROM l_{table} WHERE {filter} AND {col} NOT IN (SELECT {col} FROM c_{table} WHERE {filter})"
        ),
        None => format!(
            "DELETE FROM l_{table} WHERE {filter} AND NOT EXISTS (SELECT 1 FROM c_{table} WHERE {filter})"
        ),
    };
    c.prepare_cached(&gone)?.execute(args)?;
    c.prepare_cached(&format!(
        "INSERT OR REPLACE INTO l_{table} SELECT * FROM c_{table} WHERE {filter} EXCEPT SELECT * FROM l_{table} WHERE {filter}"
    ))?
    .execute(args)?;
    Ok(())
}

impl Device {
    // ---- local view reads ----

    /// A record of the local view.
    pub fn record(&self, key: &RecordKey) -> Result<Option<Record>> {
        SqliteState::new(&self.conn, "l_", self.ct()).record(key)
    }

    /// All records of one type in the local view, with real versions, so
    /// bodies built from them carry correct base versions.
    pub fn records(
        &self,
        rtype: RecordType,
    ) -> Result<std::collections::BTreeMap<RecordId, Record>> {
        SqliteState::new(&self.conn, "l_", self.ct()).records(rtype)
    }

    /// A record of the confirmed state.
    pub fn confirmed_record(&self, key: &RecordKey) -> Result<Option<Record>> {
        SqliteState::new(&self.conn, "c_", self.ct()).record(key)
    }

    /// IDs of the local view's records of one type.
    pub fn record_ids(&self, rtype: RecordType) -> Result<Vec<RecordId>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT id FROM l_records WHERE rtype=?1 ORDER BY id")?;
        let rows = st.query_map(params![rtype], |r| r.get::<_, Vec<u8>>(0))?;
        Ok(rows
            .map(|r| r.map(RecordId))
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn card_state(&self, card: &RecordId) -> Result<Option<CardState>> {
        SqliteState::new(&self.conn, "l_", self.ct()).card_state(card)
    }

    pub fn card_events(&self, card: &RecordId) -> Result<Vec<CardEvent>> {
        SqliteState::new(&self.conn, "l_", self.ct()).card_events(card)
    }

    /// Conflicts of the local view; `open_only` skips resolved ones.
    pub fn conflicts(&self, open_only: bool) -> Result<Vec<ConflictView>> {
        let mut out = Vec::new();
        for id in self.record_ids(CONFLICT_TYPE)? {
            if let Some(r) = self.record(&RecordKey {
                rtype: CONFLICT_TYPE,
                id: id.clone(),
            })? {
                let c = parse_conflict(&id, &r)?;
                if !open_only || c.is_open() {
                    out.push(c);
                }
            }
        }
        Ok(out)
    }

    /// Rejections in the confirmed state.
    pub fn rejections(&self) -> Result<Vec<Rejection>> {
        let mut st = SqliteState::new(&self.conn, "c_", self.ct());
        let mut out = Vec::new();
        for b in 0..=255u8 {
            out.extend(st.bucket_contents(b)?.rejections);
        }
        out.sort_by_key(|r| r.seq);
        Ok(out)
    }

    /// The sync issues list: rejections (with the lost event, if it was
    /// this device's) and open conflicts (§8.5).
    pub fn issues(&self) -> Result<Vec<Issue>> {
        let mut out = Vec::new();
        for r in self.rejections()? {
            let own_event = outbox_row(&self.conn, &r.event)?.map(|o| o.bytes);
            out.push(Issue::Rejected {
                rejection: r,
                own_event,
            });
        }
        for c in self.conflicts(true)? {
            out.push(Issue::Conflict(c));
        }
        Ok(out)
    }

    // ---- body builders with bases from the local view ----

    /// A `record_edit` with base versions from the local view.
    pub fn edit_body(&self, key: &RecordKey, changes: Vec<(FieldId, Vec<u8>)>) -> Result<Body> {
        let rec = self
            .record(key)?
            .ok_or_else(|| Error::Invalid("no such record".into()))?;
        Ok(builder::edit(&self.hooks.schema, key, &rec, changes))
    }

    pub fn delete_body(&self, key: &RecordKey) -> Result<Body> {
        let rec = self
            .record(key)?
            .ok_or_else(|| Error::Invalid("no such record".into()))?;
        Ok(builder::delete(key, &rec))
    }

    pub fn archive_body(&self, key: &RecordKey) -> Result<Body> {
        let rec = self
            .record(key)?
            .ok_or_else(|| Error::Invalid("no such record".into()))?;
        Ok(builder::archive(key, &rec))
    }

    pub fn restore_body(&self, key: &RecordKey) -> Result<Body> {
        let rec = self
            .record(key)?
            .ok_or_else(|| Error::Invalid("no such record".into()))?;
        Ok(builder::restore(key, &rec))
    }

    /// A `conflict_resolve` with base versions from the local view.
    pub fn resolve_body(
        &self,
        conflict: &RecordId,
        choices: Vec<(FieldId, Vec<u8>)>,
        restore: bool,
    ) -> Result<Body> {
        let ckey = RecordKey {
            rtype: CONFLICT_TYPE,
            id: conflict.clone(),
        };
        let rec = self
            .record(&ckey)?
            .ok_or_else(|| Error::Invalid("no such conflict".into()))?;
        let view = parse_conflict(conflict, &rec)?;
        let target = self
            .record(&view.target)?
            .ok_or_else(|| Error::Invalid("no conflict target".into()))?;
        Ok(builder::resolve(&view, &target, choices, restore))
    }

    // ---- checks for tests and the simulation (§14) ----

    pub fn confirmed_dump(&self) -> Result<StateDump> {
        SqliteState::new(&self.conn, "c_", self.ct()).dump()
    }

    pub fn local_dump(&self) -> Result<StateDump> {
        SqliteState::new(&self.conn, "l_", self.ct()).dump()
    }

    /// Invariant 3 of §14: the local view equals the confirmed state plus
    /// the unconfirmed outbox. Returns the first difference.
    pub fn check_local_view(&self) -> Result<Option<String>> {
        let ct = self.ct();
        let c = self.confirmed_dump()?;
        let mut m = MemState::from_dump(ct, &c)?;
        for ev in unconfirmed_events(&self.conn)? {
            apply_local(&mut m, &self.hooks, &ev)?;
        }
        let want = dump(&mut m)?.without_rejections();
        let have = self.local_dump()?;
        Ok(want
            .diff(&have)
            .map(|d| format!("local view differs from confirmed + outbox (left: expected): {d}")))
    }

    /// The stored bucket digests equal the digests recomputed from the
    /// confirmed items.
    pub fn check_digest(&self) -> Result<Option<String>> {
        let d = self.confirmed_dump()?;
        let want = d.digests(self.ct());
        let have = self.bucket_digests()?;
        for b in 0..256 {
            if want[b] != have[b] {
                return Ok(Some(format!(
                    "bucket {b}: stored digest {:?}, items give {:?}",
                    have[b], want[b]
                )));
            }
        }
        Ok(None)
    }
}
