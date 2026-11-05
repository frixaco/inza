//! SQLite implementation of [`StateStore`]. The same tables, with a prefix,
//! hold a device's confirmed state (`c_`), its local view (`l_`), and a
//! snapshot file (no prefix).

use rusqlite::{Connection, OptionalExtension, params};

use crate::digest::{Digest, card_bucket, rejection_bucket};
use crate::error::{Result, decode_err};
use crate::record::{
    BucketContents, CardEvent, CardEventKind, CardState, Field, Record, Rejection, Remap,
};
use crate::state::{StateDump, StateRead, StateStore};
use crate::types::{EventId, RecordId, RecordKey, RecordType, Status, Version};

/// Creates the state tables with a prefix.
pub fn create_state_tables(conn: &Connection, p: &str) -> Result<()> {
    conn.execute_batch(&format!(
        "
CREATE TABLE IF NOT EXISTS {p}records(
  rtype INTEGER NOT NULL, id BLOB NOT NULL, bucket INTEGER NOT NULL,
  status INTEGER NOT NULL, ver INTEGER, ver_ev BLOB, last_ev BLOB,
  PRIMARY KEY(rtype, id)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS {p}fields(
  rtype INTEGER NOT NULL, id BLOB NOT NULL, field INTEGER NOT NULL, bucket INTEGER NOT NULL,
  value BLOB NOT NULL, ver INTEGER, ver_ev BLOB, last_ev BLOB,
  PRIMARY KEY(rtype, id, field)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS {p}tags(
  rtype INTEGER NOT NULL, id BLOB NOT NULL, tag TEXT NOT NULL, bucket INTEGER NOT NULL,
  PRIMARY KEY(rtype, id, tag)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS {p}card_events(
  event_id BLOB PRIMARY KEY NOT NULL, card BLOB NOT NULL, bucket INTEGER NOT NULL,
  seq INTEGER NOT NULL, kind INTEGER NOT NULL, time INTEGER NOT NULL, grade INTEGER NOT NULL,
  duration INTEGER NOT NULL, state_before BLOB NOT NULL, state BLOB NOT NULL, live INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS {p}card_events_card ON {p}card_events(card);
CREATE TABLE IF NOT EXISTS {p}remaps(
  old BLOB PRIMARY KEY NOT NULL, new BLOB NOT NULL, bucket INTEGER NOT NULL, seq INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS {p}card_state(
  card BLOB PRIMARY KEY NOT NULL, bucket INTEGER NOT NULL, schedule BLOB, memory BLOB,
  answered INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS {p}rejections(
  event_id BLOB PRIMARY KEY NOT NULL, bucket INTEGER NOT NULL, seq INTEGER NOT NULL,
  kind INTEGER NOT NULL, reason TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS {p}digest(bucket INTEGER PRIMARY KEY NOT NULL, digest BLOB NOT NULL);
"
    ))?;
    // Bucket reads (digests, repairs, snapshots) use only the confirmed
    // state and snapshots; the local view has no bucket indexes, so a
    // large commit writes less.
    let bucket_tables = ["records", "fields", "tags", "card_events"];
    for t in bucket_tables {
        let sql = if p == "l_" {
            format!("DROP INDEX IF EXISTS {p}{t}_bucket")
        } else {
            format!("CREATE INDEX IF NOT EXISTS {p}{t}_bucket ON {p}{t}(bucket)")
        };
        conn.execute_batch(&sql)?;
    }
    Ok(())
}

/// Names of the state tables, for bulk copies between prefixes.
pub const STATE_TABLES: [&str; 8] = [
    "records",
    "fields",
    "tags",
    "card_events",
    "remaps",
    "card_state",
    "rejections",
    "digest",
];

/// A [`StateStore`] over SQLite tables with a prefix.
pub struct SqliteState<'a> {
    conn: &'a Connection,
    p: &'static str,
    card_type: RecordType,
}

impl<'a> SqliteState<'a> {
    pub fn new(
        conn: &'a Connection,
        prefix: &'static str,
        card_type: RecordType,
    ) -> SqliteState<'a> {
        SqliteState {
            conn,
            p: prefix,
            card_type,
        }
    }

    fn cb(&self, card: &RecordId) -> u8 {
        card_bucket(self.card_type, &card.0)
    }

    fn sql(&self, s: &str) -> String {
        s.replace("{p}", self.p)
    }
}

fn ver_cols(v: &Version) -> (Option<i64>, Option<Vec<u8>>) {
    match v {
        Version::Seq(s) => (Some(*s as i64), None),
        Version::Event(e) => (None, Some(e.to_bytes().to_vec())),
    }
}

fn ver_from(seq: Option<i64>, ev: Option<Vec<u8>>) -> Result<Version> {
    match (seq, ev) {
        (Some(s), None) => Ok(Version::Seq(s as u64)),
        (None, Some(e)) => Ok(Version::Event(
            EventId::from_bytes(&e).ok_or_else(|| decode_err("version event"))?,
        )),
        _ => Err(decode_err("version columns")),
    }
}

fn ev_from(b: Option<Vec<u8>>) -> Result<Option<EventId>> {
    b.map(|b| EventId::from_bytes(&b).ok_or_else(|| decode_err("event id")))
        .transpose()
}

fn ev_col(e: &Option<EventId>) -> Option<Vec<u8>> {
    e.map(|e| e.to_bytes().to_vec())
}

const CARD_EVENT_COLS: &str =
    "event_id, card, seq, kind, time, grade, duration, state_before, state, live";

fn card_event_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CardEventCols> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
    ))
}

type CardEventCols = (
    Vec<u8>,
    Vec<u8>,
    i64,
    u8,
    i64,
    u8,
    u32,
    Vec<u8>,
    Vec<u8>,
    bool,
);

fn card_event_from(c: CardEventCols) -> Result<CardEvent> {
    Ok(CardEvent {
        id: EventId::from_bytes(&c.0).ok_or_else(|| decode_err("event id"))?,
        card: RecordId(c.1),
        seq: c.2 as u64,
        kind: CardEventKind::from_code(c.3).ok_or_else(|| decode_err("card event kind"))?,
        time: c.4,
        grade: c.5,
        duration_ms: c.6,
        state_before: c.7,
        state: c.8,
        live: c.9,
    })
}

impl SqliteState<'_> {
    /// All records of one type, with versions and last events, in three queries.
    pub fn records(
        &self,
        rtype: RecordType,
    ) -> Result<std::collections::BTreeMap<RecordId, Record>> {
        let mut out = std::collections::BTreeMap::new();
        let mut st = self.conn.prepare_cached(
            &self.sql("SELECT id, status, ver, ver_ev, last_ev FROM {p}records WHERE rtype=?1"),
        )?;
        let rows = st.query_map(params![rtype], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, u8>(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
            ))
        })?;
        for row in rows {
            let (id, status, ver, ver_ev, last) = row?;
            let rec = Record {
                status: Status::from_u8(status).ok_or_else(|| decode_err("status"))?,
                version: ver_from(ver, ver_ev)?,
                last_event: ev_from(last)?,
                ..Record::new()
            };
            out.insert(RecordId(id), rec);
        }
        let mut st =
            self.conn.prepare_cached(&self.sql(
                "SELECT id, field, value, ver, ver_ev, last_ev FROM {p}fields WHERE rtype=?1",
            ))?;
        let rows = st.query_map(params![rtype], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?;
        for row in rows {
            let (id, f, value, ver, ver_ev, last) = row?;
            if let Some(rec) = out.get_mut(&RecordId(id)) {
                rec.fields.insert(
                    f,
                    Field {
                        value,
                        version: ver_from(ver, ver_ev)?,
                        last_event: ev_from(last)?,
                    },
                );
            }
        }
        let mut st = self
            .conn
            .prepare_cached(&self.sql("SELECT id, tag FROM {p}tags WHERE rtype=?1"))?;
        let rows = st.query_map(params![rtype], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, t) = row?;
            if let Some(rec) = out.get_mut(&RecordId(id)) {
                rec.tags.insert(t);
            }
        }
        Ok(out)
    }
}

impl SqliteState<'_> {
    /// [`crate::state::dump`] in one ordered scan of each table. The local
    /// view has no bucket indexes, so 256 reads by bucket scanned each table
    /// 256 times.
    pub fn dump(&self) -> Result<StateDump> {
        let mut buckets: Vec<BucketContents> = (0..=255u8)
            .map(|bucket| BucketContents {
                bucket,
                records: Vec::new(),
                card_events: Vec::new(),
                remaps: Vec::new(),
                rejections: Vec::new(),
            })
            .collect();
        let rtypes: Vec<RecordType> = self
            .conn
            .prepare(&self.sql("SELECT DISTINCT rtype FROM {p}records ORDER BY rtype"))?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for rtype in rtypes {
            for (id, rec) in self.records(rtype)? {
                let key = RecordKey { rtype, id };
                buckets[usize::from(key.bucket())].records.push((key, rec));
            }
        }
        let mut st = self.conn.prepare(&self.sql(&format!(
            "SELECT {CARD_EVENT_COLS}, bucket FROM {{p}}card_events ORDER BY event_id"
        )))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let b: u8 = r.get(10)?;
            buckets[usize::from(b)]
                .card_events
                .push(card_event_from(card_event_row(r)?)?);
        }
        let mut st = self
            .conn
            .prepare(&self.sql("SELECT old, new, seq, bucket FROM {p}remaps ORDER BY old"))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let b: u8 = r.get(3)?;
            buckets[usize::from(b)].remaps.push(Remap {
                old: RecordId(r.get(0)?),
                new: RecordId(r.get(1)?),
                seq: r.get::<_, i64>(2)? as u64,
            });
        }
        let mut st = self.conn.prepare(&self.sql(
            "SELECT event_id, seq, kind, reason, bucket FROM {p}rejections ORDER BY event_id",
        ))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let b: u8 = r.get(4)?;
            let event: Vec<u8> = r.get(0)?;
            buckets[usize::from(b)].rejections.push(Rejection {
                event: EventId::from_bytes(&event).ok_or_else(|| decode_err("event id"))?,
                seq: r.get::<_, i64>(1)? as u64,
                kind: r.get(2)?,
                reason: r.get(3)?,
            });
        }
        let mut st = self.conn.prepare(
            &self.sql("SELECT card, schedule, memory, answered FROM {p}card_state ORDER BY card"),
        )?;
        let card_states = st
            .query_map([], |r| {
                Ok((
                    RecordId(r.get(0)?),
                    CardState {
                        schedule: r.get(1)?,
                        memory: r.get(2)?,
                        answered: r.get(3)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(StateDump {
            buckets,
            card_states,
        })
    }
}

impl StateRead for SqliteState<'_> {
    fn record(&mut self, key: &RecordKey) -> Result<Option<Record>> {
        type RecordCols = (u8, Option<i64>, Option<Vec<u8>>, Option<Vec<u8>>);
        let row: Option<RecordCols> = self
            .conn
            .prepare_cached(&self.sql(
                "SELECT status, ver, ver_ev, last_ev FROM {p}records WHERE rtype=?1 AND id=?2",
            ))?
            .query_row(params![key.rtype, key.id.0], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        let Some((status, ver, ver_ev, last)) = row else {
            return Ok(None);
        };
        let mut rec = Record {
            status: Status::from_u8(status).ok_or_else(|| decode_err("status"))?,
            version: ver_from(ver, ver_ev)?,
            last_event: ev_from(last)?,
            ..Record::new()
        };
        let mut st = self.conn.prepare_cached(&self.sql(
            "SELECT field, value, ver, ver_ev, last_ev FROM {p}fields WHERE rtype=?1 AND id=?2",
        ))?;
        let rows = st.query_map(params![key.rtype, key.id.0], |r| {
            Ok((
                r.get::<_, u32>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
            ))
        })?;
        for row in rows {
            let (f, value, ver, ver_ev, last) = row?;
            rec.fields.insert(
                f,
                Field {
                    value,
                    version: ver_from(ver, ver_ev)?,
                    last_event: ev_from(last)?,
                },
            );
        }
        let mut st = self
            .conn
            .prepare_cached(&self.sql("SELECT tag FROM {p}tags WHERE rtype=?1 AND id=?2"))?;
        for t in st.query_map(params![key.rtype, key.id.0], |r| r.get::<_, String>(0))? {
            rec.tags.insert(t?);
        }
        Ok(Some(rec))
    }

    fn card_event(&mut self, id: &EventId) -> Result<Option<CardEvent>> {
        let c = self
            .conn
            .prepare_cached(&self.sql(&format!(
                "SELECT {CARD_EVENT_COLS} FROM {{p}}card_events WHERE event_id=?1"
            )))?
            .query_row(params![id.to_bytes().to_vec()], card_event_row)
            .optional()?;
        c.map(card_event_from).transpose()
    }

    fn card_events(&mut self, card: &RecordId) -> Result<Vec<CardEvent>> {
        let mut st = self.conn.prepare_cached(&self.sql(&format!(
            "SELECT {CARD_EVENT_COLS} FROM {{p}}card_events WHERE card=?1 ORDER BY event_id"
        )))?;
        let rows = st.query_map(params![card.0], card_event_row)?;
        rows.map(|r| card_event_from(r?)).collect()
    }

    fn remap(&mut self, old: &RecordId) -> Result<Option<Remap>> {
        Ok(self
            .conn
            .prepare_cached(&self.sql("SELECT new, seq FROM {p}remaps WHERE old=?1"))?
            .query_row(params![old.0], |r| {
                Ok(Remap {
                    old: old.clone(),
                    new: RecordId(r.get(0)?),
                    seq: r.get::<_, i64>(1)? as u64,
                })
            })
            .optional()?)
    }

    fn card_state(&mut self, card: &RecordId) -> Result<Option<CardState>> {
        Ok(self
            .conn
            .prepare_cached(
                &self.sql("SELECT schedule, memory, answered FROM {p}card_state WHERE card=?1"),
            )?
            .query_row(params![card.0], |r| {
                Ok(CardState {
                    schedule: r.get(0)?,
                    memory: r.get(1)?,
                    answered: r.get(2)?,
                })
            })
            .optional()?)
    }
}

impl StateStore for SqliteState<'_> {
    fn put_record(&mut self, key: &RecordKey, rec: Option<&Record>) -> Result<()> {
        let c = self.conn;
        c.prepare_cached(&self.sql("DELETE FROM {p}fields WHERE rtype=?1 AND id=?2"))?
            .execute(params![key.rtype, key.id.0])?;
        c.prepare_cached(&self.sql("DELETE FROM {p}tags WHERE rtype=?1 AND id=?2"))?
            .execute(params![key.rtype, key.id.0])?;
        match rec {
            Some(r) => self.insert_record(key, r),
            None => {
                c.prepare_cached(&self.sql("DELETE FROM {p}records WHERE rtype=?1 AND id=?2"))?
                    .execute(params![key.rtype, key.id.0])?;
                Ok(())
            }
        }
    }

    /// No fields or tags to remove first. The `records` row is written
    /// last, after the fields and tags: a trigger on it can read them (the
    /// core's queue table, `inza_core::index`).
    fn insert_record(&mut self, key: &RecordKey, r: &Record) -> Result<()> {
        let b = key.bucket();
        let c = self.conn;
        let mut ins = c.prepare_cached(&self.sql(
            "INSERT INTO {p}fields(rtype, id, field, bucket, value, ver, ver_ev, last_ev) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        ))?;
        for (f, x) in &r.fields {
            let (v, ve) = ver_cols(&x.version);
            ins.execute(params![
                key.rtype,
                key.id.0,
                f,
                b,
                x.value,
                v,
                ve,
                ev_col(&x.last_event)
            ])?;
        }
        let mut ins = c.prepare_cached(
            &self.sql("INSERT INTO {p}tags(rtype, id, tag, bucket) VALUES (?1,?2,?3,?4)"),
        )?;
        for t in &r.tags {
            ins.execute(params![key.rtype, key.id.0, t, b])?;
        }
        let (v, ve) = ver_cols(&r.version);
        c.prepare_cached(&self.sql(
            "INSERT OR REPLACE INTO {p}records(rtype, id, bucket, status, ver, ver_ev, last_ev) VALUES (?1,?2,?3,?4,?5,?6,?7)",
        ))?
        .execute(params![key.rtype, key.id.0, b, r.status as u8, v, ve, ev_col(&r.last_event)])?;
        Ok(())
    }

    fn put_card_event(&mut self, e: &CardEvent) -> Result<()> {
        self.conn
            .prepare_cached(&self.sql(
                "INSERT OR REPLACE INTO {p}card_events(event_id, card, bucket, seq, kind, time, grade, duration, state_before, state, live)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            ))?
            .execute(params![
                e.id.to_bytes().to_vec(),
                e.card.0,
                self.cb(&e.card),
                e.seq as i64,
                e.kind.code(),
                e.time,
                e.grade,
                e.duration_ms,
                e.state_before,
                e.state,
                e.live
            ])?;
        Ok(())
    }

    fn delete_card_event(&mut self, id: &EventId) -> Result<()> {
        self.conn
            .prepare_cached(&self.sql("DELETE FROM {p}card_events WHERE event_id=?1"))?
            .execute(params![id.to_bytes().to_vec()])?;
        Ok(())
    }

    fn put_remap(&mut self, old: &RecordId, r: Option<&Remap>) -> Result<()> {
        match r {
            Some(r) => self
                .conn
                .prepare_cached(&self.sql(
                    "INSERT OR REPLACE INTO {p}remaps(old, new, bucket, seq) VALUES (?1,?2,?3,?4)",
                ))?
                .execute(params![old.0, r.new.0, self.cb(old), r.seq as i64])?,
            None => self
                .conn
                .prepare_cached(&self.sql("DELETE FROM {p}remaps WHERE old=?1"))?
                .execute(params![old.0])?,
        };
        Ok(())
    }

    fn put_rejection(&mut self, r: &Rejection) -> Result<()> {
        self.conn
            .prepare_cached(&self.sql(
                "INSERT OR REPLACE INTO {p}rejections(event_id, bucket, seq, kind, reason) VALUES (?1,?2,?3,?4,?5)",
            ))?
            .execute(params![r.event.to_bytes().to_vec(), rejection_bucket(&r.event), r.seq as i64, r.kind, r.reason])?;
        Ok(())
    }

    fn put_card_state(&mut self, card: &RecordId, s: Option<&CardState>) -> Result<()> {
        match s {
            Some(s) => self
                .conn
                .prepare_cached(&self.sql(
                    "INSERT OR REPLACE INTO {p}card_state(card, bucket, schedule, memory, answered) VALUES (?1,?2,?3,?4,?5)",
                ))?
                .execute(params![card.0, self.cb(card), s.schedule, s.memory, s.answered])?,
            None => self
                .conn
                .prepare_cached(&self.sql("DELETE FROM {p}card_state WHERE card=?1"))?
                .execute(params![card.0])?,
        };
        Ok(())
    }

    fn bucket_digest(&mut self, b: u8) -> Result<Digest> {
        let d: Option<Vec<u8>> = self
            .conn
            .prepare_cached(&self.sql("SELECT digest FROM {p}digest WHERE bucket=?1"))?
            .query_row(params![b], |r| r.get(0))
            .optional()?;
        match d {
            None => Ok(Digest::ZERO),
            Some(d) => Ok(Digest(d.try_into().map_err(|_| decode_err("digest"))?)),
        }
    }

    fn put_bucket_digest(&mut self, b: u8, d: &Digest) -> Result<()> {
        if *d == Digest::ZERO {
            self.conn
                .prepare_cached(&self.sql("DELETE FROM {p}digest WHERE bucket=?1"))?
                .execute(params![b])?;
        } else {
            self.conn
                .prepare_cached(
                    &self.sql("INSERT OR REPLACE INTO {p}digest(bucket, digest) VALUES (?1,?2)"),
                )?
                .execute(params![b, d.0.to_vec()])?;
        }
        Ok(())
    }

    fn bucket_contents(&mut self, b: u8) -> Result<BucketContents> {
        let keys: Vec<RecordKey> = {
            let mut st =
                self.conn
                    .prepare_cached(&self.sql(
                        "SELECT rtype, id FROM {p}records WHERE bucket=?1 ORDER BY rtype, id",
                    ))?;
            st.query_map(params![b], |r| {
                Ok(RecordKey {
                    rtype: r.get(0)?,
                    id: RecordId(r.get(1)?),
                })
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        let mut records = Vec::with_capacity(keys.len());
        for k in keys {
            let r = self
                .record(&k)?
                .ok_or_else(|| decode_err("record vanished"))?;
            records.push((k, r));
        }
        let card_events = {
            let mut st = self.conn.prepare_cached(&self.sql(&format!(
                "SELECT {CARD_EVENT_COLS} FROM {{p}}card_events WHERE bucket=?1 ORDER BY event_id"
            )))?;
            st.query_map(params![b], card_event_row)?
                .map(|r| card_event_from(r?))
                .collect::<Result<Vec<_>>>()?
        };
        let remaps = {
            let mut st = self.conn.prepare_cached(
                &self.sql("SELECT old, new, seq FROM {p}remaps WHERE bucket=?1 ORDER BY old"),
            )?;
            st.query_map(params![b], |r| {
                Ok(Remap {
                    old: RecordId(r.get(0)?),
                    new: RecordId(r.get(1)?),
                    seq: r.get::<_, i64>(2)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let rejections = {
            let mut st = self
                .conn
                .prepare_cached(&self.sql("SELECT event_id, seq, kind, reason FROM {p}rejections WHERE bucket=?1 ORDER BY event_id"))?;
            let rows = st.query_map(params![b], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, u16>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            let mut v = Vec::new();
            for row in rows {
                let (e, seq, kind, reason) = row?;
                v.push(Rejection {
                    event: EventId::from_bytes(&e).ok_or_else(|| decode_err("event id"))?,
                    seq: seq as u64,
                    kind,
                    reason,
                });
            }
            v
        };
        Ok(BucketContents {
            bucket: b,
            records,
            card_events,
            remaps,
            rejections,
        })
    }

    fn card_states(&mut self, b: u8) -> Result<Vec<(RecordId, CardState)>> {
        let mut st = self
            .conn
            .prepare_cached(&self.sql("SELECT card, schedule, memory, answered FROM {p}card_state WHERE bucket=?1 ORDER BY card"))?;
        let rows = st.query_map(params![b], |r| {
            Ok((
                RecordId(r.get(0)?),
                CardState {
                    schedule: r.get(1)?,
                    memory: r.get(2)?,
                    answered: r.get(3)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn clear_bucket(&mut self, b: u8) -> Result<()> {
        for t in STATE_TABLES {
            self.conn
                .prepare_cached(&format!("DELETE FROM {}{t} WHERE bucket=?1", self.p))?
                .execute(params![b])?;
        }
        Ok(())
    }
}
