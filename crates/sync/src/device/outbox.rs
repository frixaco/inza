//! The write path (§5.4) and the outbox: commits, outbox rows, and their
//! acks.

use rusqlite::{Connection, OptionalExtension, params};

use super::local::apply_local;
use super::sqlite::SqliteState;
use super::{Device, load_state, save_state};
use crate::error::{Error, Result, decode_err};
use crate::event::{Body, Event, MAX_EVENT_BYTES, body_hash};
use crate::outcome::Outcome;
use crate::types::{
    DeviceId, Epoch, EventId, FieldId, GroupId, Hash, RecordKey, RecordType, Seq, Version,
};

/// An `outbox` row.
#[derive(Clone, Debug, PartialEq)]
pub struct OutboxRow {
    pub id: EventId,
    /// Outbox order (commit order). Batches follow it.
    pub ord: i64,
    pub bytes: Vec<u8>,
    pub body_hash: Hash,
    pub kind: u16,
    pub group_id: Option<GroupId>,
    pub group_end: bool,
    pub acked_at: Option<i64>,
    pub acked_epoch: Option<Epoch>,
    pub seq: Option<Seq>,
    pub outcome: Option<Outcome>,
    /// The event is in the confirmed state.
    pub in_confirmed: bool,
    pub unsupported_at: Option<i64>,
}

pub(super) const OUTBOX_COLS: &str = "device_id, device_seq, ord, bytes, body_hash, kind, group_id, group_end, acked_at, acked_epoch, seq, outcome, in_confirmed, unsupported_at";

pub(super) fn outbox_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxRaw> {
    Ok(OutboxRaw {
        device: r.get(0)?,
        dseq: r.get(1)?,
        ord: r.get(2)?,
        bytes: r.get(3)?,
        hash: r.get(4)?,
        kind: r.get(5)?,
        group: r.get(6)?,
        group_end: r.get(7)?,
        acked_at: r.get(8)?,
        acked_epoch: r.get(9)?,
        seq: r.get(10)?,
        outcome: r.get(11)?,
        in_confirmed: r.get(12)?,
        unsupported_at: r.get(13)?,
    })
}

pub(super) struct OutboxRaw {
    device: Vec<u8>,
    dseq: i64,
    ord: i64,
    bytes: Vec<u8>,
    hash: Vec<u8>,
    kind: u16,
    group: Option<Vec<u8>>,
    group_end: bool,
    acked_at: Option<i64>,
    acked_epoch: Option<Vec<u8>>,
    seq: Option<i64>,
    outcome: Option<Vec<u8>>,
    in_confirmed: bool,
    unsupported_at: Option<i64>,
}

impl OutboxRaw {
    pub(super) fn into_row(self) -> Result<OutboxRow> {
        Ok(OutboxRow {
            id: EventId::new(
                DeviceId::from_slice(&self.device).ok_or_else(|| decode_err("device id"))?,
                self.dseq as u64,
            ),
            ord: self.ord,
            bytes: self.bytes,
            body_hash: self.hash.try_into().map_err(|_| decode_err("hash"))?,
            kind: self.kind,
            group_id: self
                .group
                .map(|g| g.try_into().map_err(|_| decode_err("group")))
                .transpose()?,
            group_end: self.group_end,
            acked_at: self.acked_at,
            acked_epoch: self
                .acked_epoch
                .map(|e| e.try_into().map(Epoch).map_err(|_| decode_err("epoch")))
                .transpose()?,
            seq: self.seq.map(|s| s as u64),
            outcome: self.outcome.map(|o| Outcome::from_bytes(&o)).transpose()?,
            in_confirmed: self.in_confirmed,
            unsupported_at: self.unsupported_at,
        })
    }
}

pub(super) fn outbox_rows(
    c: &Connection,
    filter: &str,
    args: &[&dyn rusqlite::ToSql],
) -> Result<Vec<OutboxRow>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {OUTBOX_COLS} FROM outbox WHERE {filter} ORDER BY ord"
    ))?;
    let rows = st.query_map(args, outbox_from)?;
    rows.map(|r| r?.into_row()).collect()
}

pub(super) fn outbox_row(c: &Connection, id: &EventId) -> Result<Option<OutboxRow>> {
    let r = c
        .prepare_cached(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox WHERE device_id=?1 AND device_seq=?2"
        ))?
        .query_row(params![id.device.0.to_vec(), id.seq as i64], outbox_from)
        .optional()?;
    r.map(|r| r.into_row()).transpose()
}

pub(super) fn mark_acked(
    c: &Connection,
    id: &EventId,
    seq: Seq,
    out: &Outcome,
    now: i64,
    epoch: Option<Epoch>,
) -> Result<()> {
    c.prepare_cached(
        "UPDATE outbox SET acked_at=?3, acked_epoch=?4, seq=?5, outcome=?6, unsupported_at=NULL
         WHERE device_id=?1 AND device_seq=?2 AND acked_at IS NULL",
    )?
    .execute(params![
        id.device.0.to_vec(),
        id.seq as i64,
        now,
        epoch.map(|e| e.0.to_vec()),
        seq as i64,
        out.to_bytes()
    ])?;
    Ok(())
}

pub(super) fn set_confirmed(c: &Connection, id: &EventId) -> Result<()> {
    c.prepare_cached("UPDATE outbox SET in_confirmed=1 WHERE device_id=?1 AND device_seq=?2")?
        .execute(params![id.device.0.to_vec(), id.seq as i64])?;
    Ok(())
}

/// Every unconfirmed outbox event, decoded, in outbox order.
pub(super) fn unconfirmed_events(c: &Connection) -> Result<Vec<Event>> {
    outbox_rows(c, "in_confirmed=0", &[])?
        .into_iter()
        .map(|r| Event::decode(&r.bytes))
        .collect()
}

/// The transaction of [`Device::commit`]: its own (`BEGIN IMMEDIATE`, rolled
/// back unless committed), or the caller's.
pub(super) struct CommitTx<'a> {
    conn: &'a Connection,
    own: bool,
    done: bool,
}

impl<'a> CommitTx<'a> {
    fn begin(conn: &'a Connection) -> Result<CommitTx<'a>> {
        let own = conn.is_autocommit();
        if own {
            conn.execute_batch("BEGIN IMMEDIATE")?;
        }
        Ok(CommitTx {
            conn,
            own,
            done: false,
        })
    }

    fn commit(mut self) -> Result<()> {
        self.done = true;
        if self.own
            && let Err(e) = self.conn.execute_batch("COMMIT")
        {
            // SQLite may have rolled back already (a full disk); the
            // first error is the cause.
            if !self.conn.is_autocommit() {
                let _ = self.conn.execute_batch("ROLLBACK");
            }
            return Err(e.into());
        }
        Ok(())
    }
}

impl std::ops::Deref for CommitTx<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for CommitTx<'_> {
    fn drop(&mut self) {
        if self.own && !self.done && !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

/// Callers build every body of a commit from the state before it. A body
/// that names a record (or field) that an earlier body of the same commit
/// changed gets that earlier event as its base, so a commit never
/// conflicts with itself, for example an edit followed by a delete.
pub(super) fn chain_bases(
    bodies: &mut [Body],
    device: DeviceId,
    first_seq: u64,
    type_field: impl Fn(RecordType) -> Option<FieldId>,
) {
    use std::collections::HashMap;
    let mut rec: HashMap<RecordKey, EventId> = HashMap::new();
    let mut field: HashMap<(RecordKey, FieldId), EventId> = HashMap::new();
    for (i, body) in bodies.iter_mut().enumerate() {
        let id = EventId::new(device, first_seq + i as u64);
        match body {
            Body::RecordCreate { key, fields, .. } => {
                for (f, _) in fields.iter() {
                    field.insert((key.clone(), *f), id);
                }
                rec.insert(key.clone(), id);
            }
            Body::RecordEdit {
                key,
                type_base,
                fields,
            } => {
                if let Some(tb) = type_base
                    && let Some(tf) = type_field(key.rtype)
                    && let Some(e) = field.get(&(key.clone(), tf))
                {
                    *tb = Version::Event(*e);
                }
                for c in fields.iter_mut() {
                    if let Some(e) = field.get(&(key.clone(), c.field)) {
                        c.base = Version::Event(*e);
                    }
                    field.insert((key.clone(), c.field), id);
                }
                rec.insert(key.clone(), id);
            }
            Body::RecordDelete { key, base }
            | Body::RecordArchive { key, base }
            | Body::RecordRestore { key, base } => {
                if let Some(e) = rec.get(key) {
                    *base = Version::Event(*e);
                }
                rec.insert(key.clone(), id);
            }
            Body::TagsChange { key, .. } => {
                rec.insert(key.clone(), id);
            }
            _ => {}
        }
    }
}

impl Device {
    // ---- write path (§5.4) ----

    /// Commits local changes: encodes each body one time, writes the outbox
    /// rows, and applies them to the local view, in one SQLite transaction.
    /// With `group`, the events form one group (§5.3). With
    /// [`DeviceConfig::check_commits`], each event first passes the
    /// validator against the local view; a refused event fails the whole
    /// commit with [`Error::Rejected`].
    ///
    /// A caller can run it inside its own transaction together with writes
    /// to its own tables: the commit then writes in that transaction, and
    /// when it fails, the caller must roll the transaction back. It does not
    /// open a savepoint: with a savepoint open, SQLite keeps every changed
    /// page in a sub-journal, and releasing each statement journal walked
    /// that sub-journal, so a large commit (an import) took quadratic time.
    pub fn commit(&mut self, bodies: Vec<Body>, group: bool) -> Result<Vec<EventId>> {
        if bodies.is_empty() {
            return Ok(Vec::new());
        }
        for b in &bodies {
            let k = b.kind();
            if !self
                .cfg
                .supported
                .contains(&(k as u16, k.current_version()))
            {
                return Err(Error::Invalid(format!("this build cannot write {k:?}")));
            }
        }
        let now = self.env.now_ms();
        let gid: Option<GroupId> = group.then(|| {
            let mut g = [0u8; 16];
            g[..8].copy_from_slice(&self.env.random_u64().to_le_bytes());
            g[8..].copy_from_slice(&self.env.random_u64().to_le_bytes());
            g
        });
        let ct = self.hooks.schema.card_type;
        let tx = CommitTx::begin(&self.conn)?;
        let mut st = load_state(&tx)?;
        let mut bodies = bodies;
        chain_bases(&mut bodies, st.device_id, st.next_device_seq, |t| {
            self.hooks.schema.type_field(t)
        });
        let n = bodies.len();
        let mut events = Vec::with_capacity(n);
        for (i, body) in bodies.into_iter().enumerate() {
            let ev = Event {
                id: EventId::new(st.device_id, st.next_device_seq + i as u64),
                kind_version: body.kind().current_version(),
                device_time: now,
                group_id: gid,
                group_end: gid.is_some() && i + 1 == n,
                body,
            };
            let bytes = ev.encode();
            if bytes.len() > MAX_EVENT_BYTES {
                return Err(Error::Invalid(format!(
                    "event of {} bytes is larger than 512 KiB",
                    bytes.len()
                )));
            }
            events.push((ev, bytes));
        }
        let ord: i64 =
            tx.query_row("SELECT COALESCE(MAX(ord), 0) FROM outbox", [], |r| r.get(0))?;
        {
            let mut ins = tx.prepare_cached(
                "INSERT INTO outbox(device_id, device_seq, ord, bytes, body_hash, kind, group_id, group_end, in_confirmed)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0)",
            )?;
            for (i, (ev, bytes)) in events.iter().enumerate() {
                ins.execute(params![
                    ev.id.device.0.to_vec(),
                    ev.id.seq as i64,
                    ord + 1 + i as i64,
                    bytes,
                    body_hash(bytes).to_vec(),
                    ev.kind() as u16,
                    ev.group_id.map(|g| g.to_vec()),
                    ev.group_end
                ])?;
            }
        }
        self.faults.check("device.commit.mid")?;
        {
            let mut l = SqliteState::new(&tx, "l_", ct);
            for (ev, _) in &events {
                if self.cfg.check_commits {
                    self.hooks
                        .validator
                        .validate(ev, &mut l)
                        .map_err(Error::Rejected)?;
                }
                apply_local(&mut l, &self.hooks, ev)?;
            }
        }
        st.next_device_seq += n as u64;
        save_state(&tx, &st)?;
        self.faults.check("device.commit.before")?;
        tx.commit()?;
        self.faults.check("device.commit.after")?;
        Ok(events.into_iter().map(|(e, _)| e.id).collect())
    }

    pub fn outbox(&self) -> Result<Vec<OutboxRow>> {
        outbox_rows(&self.conn, "1", &[])
    }

    /// Number of outbox events not yet stored by the server.
    pub fn unacked(&self) -> Result<usize> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM outbox WHERE acked_at IS NULL",
            [],
            |r| r.get::<_, i64>(0),
        )? as usize)
    }

    /// Re-ID log rows `(old, new)` (§9.4).
    pub fn reid_log(&self) -> Result<Vec<(EventId, EventId)>> {
        let mut st = self.conn.prepare(
            "SELECT old_device, old_seq, new_device, new_seq FROM reid_log ORDER BY rowid",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (a, b, c, d) = r?;
            out.push((
                EventId::new(
                    DeviceId::from_slice(&a).ok_or_else(|| decode_err("id"))?,
                    b as u64,
                ),
                EventId::new(
                    DeviceId::from_slice(&c).ok_or_else(|| decode_err("id"))?,
                    d as u64,
                ),
            ));
        }
        Ok(out)
    }
}
