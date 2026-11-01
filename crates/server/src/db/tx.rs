//! [`PgTx`]: one transaction on one account, with its read cache and its
//! buffered writes ([`flush`]).

mod flush;

use super::media::ADJUST_REF_SQL;
use super::*;

struct Saved {
    name: String,
    media: usize,
    row: Option<AccountRow>,
    digests: Option<HashMap<u8, Digest>>,
}

/// What a transaction has read and written so far (see [`PgTx`]). The
/// maps hold reads and writes; the `dirty` sets name the writes that are
/// not yet sent to Postgres.
#[derive(Default)]
struct Cache {
    records: HashMap<RecordKey, Option<Record>>,
    dirty_records: HashSet<RecordKey>,
    /// What Postgres holds for the dirty records that the transaction
    /// read before it changed them, so the flush writes only the rows
    /// that differ.
    stored_records: HashMap<RecordKey, Option<Record>>,
    card_events: HashMap<EventId, Option<CardEvent>>,
    dirty_card_events: HashSet<EventId>,
    remaps: HashMap<RecordId, Option<Remap>>,
    dirty_remaps: HashSet<RecordId>,
    card_states: HashMap<RecordId, Option<CardState>>,
    dirty_card_states: HashSet<RecordId>,
    rejections: HashMap<EventId, Rejection>,
    devices: HashMap<DeviceId, Option<DeviceRow>>,
    dirty_devices: HashSet<DeviceId>,
    /// New events, in insert order, and their index by ID.
    events: Vec<StoredEvent>,
    event_index: HashMap<EventId, usize>,
    groups_ended: HashMap<GroupId, bool>,
    dirty_digests: BTreeSet<u8>,
    account: bool,
}

impl Cache {
    fn dirty(&self) -> bool {
        !(self.dirty_records.is_empty()
            && self.dirty_card_events.is_empty()
            && self.dirty_remaps.is_empty()
            && self.dirty_card_states.is_empty()
            && self.rejections.is_empty()
            && self.dirty_devices.is_empty()
            && self.events.is_empty()
            && self.dirty_digests.is_empty()
            && !self.account)
    }
}

/// A transaction on one account. Dropping it without [`ServerTx::commit`]
/// rolls it back.
///
/// A sync request of 1000 events made about 13 statements per event, each
/// one round trip while the transaction holds the account lock; under load
/// a large push took tens of seconds. So the transaction caches what it
/// reads and buffers what it writes ([`Cache`]): a read of a record,
/// device, card event, remap or card state that the transaction already
/// read or wrote needs no statement. The caches are exact: a write
/// transaction holds the account lock, so no other transaction changes
/// the account's rows, and a read transaction sees one snapshot. The
/// buffered writes go to Postgres in one statement per table
/// ([`PgTx::flush`]) before any statement that could read them, at a
/// savepoint, and at commit.
pub struct PgTx {
    rt: Rt,
    /// The connection with the open transaction. `None` only after commit.
    conn: Option<PoolConnection<Postgres>>,
    /// Where the connection goes back to after the transaction: the store
    /// that opened it uses it for its next call.
    slot: Slot,
    /// A statement failed: the connection does not go back to the store.
    failed: bool,

    account: String,
    card_type: RecordType,
    write: bool,
    /// The account row (read once, then kept current by `put_account`).
    row: Option<AccountRow>,
    /// All bucket digests of the account, loaded on first use.
    digests: Option<HashMap<u8, Digest>>,
    /// Media reference changes, applied at commit in `sha256` order (one
    /// global row per blob; a fixed order avoids deadlocks between accounts).
    media: Vec<(Hash, i64, i64)>,
    saved: Vec<Saved>,
    c: Cache,
}

impl Drop for PgTx {
    fn drop(&mut self) {
        // An open transaction rolls back: the `ROLLBACK` is queued on the
        // connection and goes before its next statement.
        if let Some(mut c) = self.conn.take() {
            PgTransactionManager::start_rollback(&mut c);
            if self.failed {
                // It may still be busy with a statement that timed out.
                c.close_on_drop();
                let _g = self.rt.handle.enter();
                drop(c);
            } else {
                self.give_back(c);
            }
        }
    }
}

impl PgTx {
    /// A transaction that `conn` has open. `row`: the locked account row
    /// of a write transaction.
    pub(super) fn new(
        rt: Rt,
        conn: PoolConnection<Postgres>,
        slot: Slot,
        account: String,
        card_type: RecordType,
        write: bool,
        row: Option<AccountRow>,
    ) -> PgTx {
        PgTx {
            rt,
            conn: Some(conn),
            slot,
            failed: false,
            account,
            card_type,
            write,
            row,
            digests: None,
            media: Vec::new(),
            saved: Vec::new(),
            c: Cache::default(),
        }
    }

    /// Returns the connection to the store that opened the transaction,
    /// or to the pool if that store is gone.
    fn give_back(&self, c: PoolConnection<Postgres>) {
        if Arc::strong_count(&self.slot) > 1 {
            *self.slot.lock().unwrap() = Some(c);
        } else {
            let _g = self.rt.handle.enter();
            drop(c);
        }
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
            EventId::from_bytes(&e).ok_or_else(|| Error::Decode("version event".into()))?,
        )),
        _ => Err(Error::Decode("version columns".into())),
    }
}

fn ev_from(b: Option<Vec<u8>>) -> Result<Option<EventId>> {
    b.map(|b| EventId::from_bytes(&b).ok_or_else(|| Error::Decode("event id".into())))
        .transpose()
}

fn ev_col(e: &Option<EventId>) -> Option<Vec<u8>> {
    e.map(|e| e.to_bytes().to_vec())
}

fn event_id_from(b: Vec<u8>) -> Result<EventId> {
    EventId::from_bytes(&b).ok_or_else(|| Error::Decode("event id".into()))
}

const EVENT_COLS: &str = "seq, device_id, device_seq, kind, kind_version, group_id, group_end, device_time, server_time, body_hash, body, outcome";

fn stored_event_from(r: &PgRow) -> Result<StoredEvent> {
    let g = |e| pg(e);
    let device: Vec<u8> = r.try_get(1).map_err(g)?;
    let group: Option<Vec<u8>> = r.try_get(5).map_err(g)?;
    let hash: Vec<u8> = r.try_get(9).map_err(g)?;
    let body: Option<Vec<u8>> = r.try_get(10).map_err(g)?;
    let outcome: Vec<u8> = r.try_get(11).map_err(g)?;
    Ok(StoredEvent {
        seq: r.try_get::<i64, _>(0).map_err(g)? as u64,
        id: EventId::new(
            DeviceId::from_slice(&device).ok_or_else(|| Error::Decode("device id".into()))?,
            r.try_get::<i64, _>(2).map_err(g)? as u64,
        ),
        kind: r.try_get::<i32, _>(3).map_err(g)? as u16,
        kind_version: r.try_get::<i16, _>(4).map_err(g)? as u8,
        group_id: group
            .map(|g| GroupId::try_from(g.as_slice()).map_err(|_| Error::Decode("group id".into())))
            .transpose()?,
        group_end: r.try_get(6).map_err(g)?,
        device_time: r.try_get(7).map_err(g)?,
        server_time: r.try_get(8).map_err(g)?,
        body_hash: hash
            .try_into()
            .map_err(|_| Error::Decode("body hash".into()))?,
        bytes: body.map(Into::into),
        outcome: Outcome::from_bytes(&outcome)?,
    })
}

/// `groups(id)`: the distinct group IDs of account `$1`, one index probe
/// each (a loose index scan of `events_group`), so a query for the open
/// groups does not read every member of every closed group. The last row
/// is `NULL`.
const GROUP_IDS: &str = "WITH RECURSIVE groups(id) AS (
       (SELECT group_id FROM events WHERE account_id = $1 AND group_id IS NOT NULL
        ORDER BY group_id LIMIT 1)
       UNION ALL
       SELECT (SELECT e.group_id FROM events e
               WHERE e.account_id = $1 AND e.group_id > groups.id
               ORDER BY e.group_id LIMIT 1)
       FROM groups WHERE groups.id IS NOT NULL)";

const CARD_EVENT_COLS: &str =
    "event_id, card, seq, kind, time, grade, duration, state_before, state, live";

fn card_event_from(r: &PgRow) -> Result<CardEvent> {
    let g = |e| pg(e);
    Ok(CardEvent {
        id: event_id_from(r.try_get(0).map_err(g)?)?,
        card: RecordId(r.try_get(1).map_err(g)?),
        seq: r.try_get::<i64, _>(2).map_err(g)? as u64,
        kind: CardEventKind::from_code(r.try_get::<i16, _>(3).map_err(g)? as u8)
            .ok_or_else(|| Error::Decode("card event kind".into()))?,
        time: r.try_get(4).map_err(g)?,
        grade: r.try_get::<i16, _>(5).map_err(g)? as u8,
        duration_ms: r.try_get::<i64, _>(6).map_err(g)? as u32,
        state_before: r.try_get(7).map_err(g)?,
        state: r.try_get(8).map_err(g)?,
        live: r.try_get(9).map_err(g)?,
    })
}

fn record_head_from(r: &PgRow, off: usize) -> Result<Record> {
    let g = |e| pg(e);
    Ok(Record {
        status: Status::from_u8(r.try_get::<i16, _>(off).map_err(g)? as u8)
            .ok_or_else(|| Error::Decode("status".into()))?,
        version: ver_from(
            r.try_get(off + 1).map_err(g)?,
            r.try_get(off + 2).map_err(g)?,
        )?,
        last_event: ev_from(r.try_get(off + 3).map_err(g)?)?,
        ..Record::new()
    })
}

fn field_from(r: &PgRow, off: usize) -> Result<(u32, Field)> {
    let g = |e| pg(e);
    Ok((
        r.try_get::<i64, _>(off).map_err(g)? as u32,
        Field {
            value: r.try_get(off + 1).map_err(g)?,
            version: ver_from(
                r.try_get(off + 2).map_err(g)?,
                r.try_get(off + 3).map_err(g)?,
            )?,
            last_event: ev_from(r.try_get(off + 4).map_err(g)?)?,
        },
    ))
}

impl PgTx {
    fn check_write(&self) -> Result<()> {
        if self.write {
            Ok(())
        } else {
            Err(Error::Storage("write in a read-only transaction".into()))
        }
    }

    fn cb(&self, card: &RecordId) -> i16 {
        card_bucket(self.card_type, &card.0) as i16
    }

    fn conn(&mut self) -> &mut sqlx_postgres::PgConnection {
        self.conn.as_mut().expect("open transaction")
    }

    /// Runs one call on the connection; a failure keeps the connection
    /// from going back to the store.
    fn on_conn<T>(
        &mut self,
        f: impl AsyncFnOnce(
            &mut sqlx_postgres::PgConnection,
        ) -> std::result::Result<T, sqlx_core::Error>,
    ) -> Result<T> {
        let rt = self.rt.clone();
        let r = run(&rt, f(self.conn()));
        self.failed |= r.is_err();
        r
    }

    /// One statement, without flushing the buffered writes first.
    fn q_exec(&mut self, q: PgQuery<'_>) -> Result<u64> {
        self.on_conn(async |c| q.execute(c).await)
            .map(|r| r.rows_affected())
    }

    fn q_all(&mut self, q: PgQuery<'_>) -> Result<Vec<PgRow>> {
        self.on_conn(async |c| q.fetch_all(c).await)
    }

    fn q_opt(&mut self, q: PgQuery<'_>) -> Result<Option<PgRow>> {
        self.on_conn(async |c| q.fetch_optional(c).await)
    }

    /// Runs one statement in this transaction. Returns the rows affected.
    /// For the tables that the server keeps next to the replica
    /// (snapshots), which must change in the same transaction. The
    /// buffered writes go first, and the caches are dropped after.
    pub fn execute(&mut self, q: PgQuery<'_>) -> Result<u64> {
        self.flush()?;
        let n = self.q_exec(q)?;
        self.invalidate();
        Ok(n)
    }

    pub fn fetch_optional(&mut self, q: PgQuery<'_>) -> Result<Option<PgRow>> {
        self.flush()?;
        let r = self.q_opt(q)?;
        self.invalidate();
        Ok(r)
    }

    /// The account ID of this transaction.
    pub fn account_id(&self) -> &str {
        &self.account
    }

    /// Drops the read caches. Only after a flush: nothing may be dirty.
    fn invalidate(&mut self) {
        debug_assert!(!self.c.dirty());
        self.c = Cache::default();
    }

    /// True when the event cannot be stored: its device has no row, or a
    /// lower `high_seq` (an event is stored only with `high_seq + 1`,
    /// §8.3). Only from what the transaction already knows.
    fn known_absent(&self, id: &EventId) -> bool {
        match self.c.devices.get(&id.device) {
            Some(None) => true,
            Some(Some(d)) => id.seq > d.high_seq,
            None => false,
        }
    }

    fn load_digests(&mut self) -> Result<&mut HashMap<u8, Digest>> {
        if self.digests.is_none() {
            let rows = self.q_all(
                query::<Postgres>(
                    "SELECT bucket, digest FROM digest_buckets WHERE account_id = $1",
                )
                .bind(self.account.clone()),
            )?;
            let mut m = HashMap::new();
            for r in rows {
                let b: i16 = r.try_get(0).map_err(pg)?;
                let d: Vec<u8> = r.try_get(1).map_err(pg)?;
                m.insert(
                    b as u8,
                    Digest(d.try_into().map_err(|_| Error::Decode("digest".into()))?),
                );
            }
            self.digests = Some(m);
        }
        Ok(self.digests.as_mut().expect("loaded"))
    }

    /// Reads records into the cache in one statement. A key without a row
    /// is cached as absent.
    pub(super) fn load_records(&mut self, mut keys: Vec<RecordKey>) -> Result<()> {
        keys.sort();
        keys.dedup();
        keys.retain(|k| !self.c.records.contains_key(k));
        if keys.is_empty() {
            return Ok(());
        }
        let rows = self.q_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "{} AND (r.rtype, r.id) IN (SELECT * FROM UNNEST($2::int4[], $3::bytea[]))",
                RECORD_SQL
                    .replacen("t.tags", "t.tags, r.rtype, r.id", 1)
                    .replace(" AND r.rtype = $2 AND r.id = $3", "")
            )))
            .bind(self.account.clone())
            .bind(keys.iter().map(|k| k.rtype as i32).collect::<Vec<_>>())
            .bind(keys.iter().map(|k| k.id.0.clone()).collect::<Vec<_>>()),
        )?;
        for k in keys {
            self.c.records.insert(k, None);
        }
        for r in &rows {
            let key = RecordKey {
                rtype: r.try_get::<i32, _>(10).map_err(pg)? as RecordType,
                id: RecordId(r.try_get(11).map_err(pg)?),
            };
            self.c.records.insert(key, Some(record_from(r)?));
        }
        Ok(())
    }
}

/// A record with its fields and tags, in one statement.
const RECORD_SQL: &str = "SELECT r.status, r.ver, r.ver_ev, r.last_ev, f.fs, f.vals, f.vers, f.vevs, f.levs, t.tags
     FROM records r
     LEFT JOIN LATERAL (
       SELECT array_agg(field ORDER BY field) fs, array_agg(value ORDER BY field) vals,
              array_agg(ver ORDER BY field) vers, array_agg(ver_ev ORDER BY field) vevs,
              array_agg(last_ev ORDER BY field) levs
       FROM fields x WHERE x.account_id = r.account_id AND x.rtype = r.rtype AND x.id = r.id) f ON true
     LEFT JOIN LATERAL (
       SELECT array_agg(tag) tags FROM tags y
       WHERE y.account_id = r.account_id AND y.rtype = r.rtype AND y.id = r.id) t ON true
     WHERE r.account_id = $1 AND r.rtype = $2 AND r.id = $3";

fn record_from(r: &PgRow) -> Result<Record> {
    let g = |e| pg(e);
    let mut rec = record_head_from(r, 0)?;
    let fs: Option<Vec<i64>> = r.try_get(4).map_err(g)?;
    let vals: Option<Vec<Vec<u8>>> = r.try_get(5).map_err(g)?;
    let vers: Option<Vec<Option<i64>>> = r.try_get(6).map_err(g)?;
    let vevs: Option<Vec<Option<Vec<u8>>>> = r.try_get(7).map_err(g)?;
    let levs: Option<Vec<Option<Vec<u8>>>> = r.try_get(8).map_err(g)?;
    let tags: Option<Vec<String>> = r.try_get(9).map_err(g)?;
    let fields = fs
        .unwrap_or_default()
        .into_iter()
        .zip(vals.unwrap_or_default())
        .zip(vers.unwrap_or_default())
        .zip(vevs.unwrap_or_default())
        .zip(levs.unwrap_or_default());
    for ((((f, value), v), ve), le) in fields {
        rec.fields.insert(
            f as u32,
            Field {
                value,
                version: ver_from(v, ve)?,
                last_event: ev_from(le)?,
            },
        );
    }
    rec.tags.extend(tags.unwrap_or_default());
    Ok(rec)
}

impl StateRead for PgTx {
    fn record(&mut self, key: &RecordKey) -> Result<Option<Record>> {
        if let Some(r) = self.c.records.get(key) {
            return Ok(r.clone());
        }
        let r = self.q_opt(
            query::<Postgres>(RECORD_SQL)
                .bind(self.account.clone())
                .bind(key.rtype as i32)
                .bind(key.id.0.clone()),
        )?;
        let rec = r.as_ref().map(record_from).transpose()?;
        self.c.records.insert(key.clone(), rec.clone());
        Ok(rec)
    }

    fn card_event(&mut self, id: &EventId) -> Result<Option<CardEvent>> {
        if let Some(e) = self.c.card_events.get(id) {
            return Ok(e.clone());
        }
        // A card event has the ID of a stored event.
        if self.known_absent(id) {
            return Ok(None);
        }
        let r = self.q_opt(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {CARD_EVENT_COLS} FROM card_events WHERE account_id = $1 AND event_id = $2"
            )))
            .bind(self.account.clone())
            .bind(id.to_bytes().to_vec()),
        )?;
        let e = r.as_ref().map(card_event_from).transpose()?;
        self.c.card_events.insert(*id, e.clone());
        Ok(e)
    }

    fn card_events(&mut self, card: &RecordId) -> Result<Vec<CardEvent>> {
        let rows = self.q_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {CARD_EVENT_COLS} FROM card_events WHERE account_id = $1 AND card = $2 ORDER BY event_id"
            )))
            .bind(self.account.clone())
            .bind(card.0.clone()),
        )?;
        // Stored rows, with what this transaction wrote or read on top.
        let mut out: Vec<CardEvent> = rows
            .iter()
            .map(card_event_from)
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter(|e| !self.c.card_events.contains_key(&e.id))
            .collect();
        out.extend(
            self.c
                .card_events
                .values()
                .flatten()
                .filter(|e| e.card == *card)
                .cloned(),
        );
        out.sort_by_key(|e| e.id);
        Ok(out)
    }

    fn remap(&mut self, old: &RecordId) -> Result<Option<Remap>> {
        if let Some(r) = self.c.remaps.get(old) {
            return Ok(r.clone());
        }
        let r = self.q_opt(
            query::<Postgres>("SELECT new, seq FROM remaps WHERE account_id = $1 AND old = $2")
                .bind(self.account.clone())
                .bind(old.0.clone()),
        )?;
        let r = r
            .map(|r| {
                Ok::<_, Error>(Remap {
                    old: old.clone(),
                    new: RecordId(r.try_get(0).map_err(pg)?),
                    seq: r.try_get::<i64, _>(1).map_err(pg)? as u64,
                })
            })
            .transpose()?;
        self.c.remaps.insert(old.clone(), r.clone());
        Ok(r)
    }

    fn card_state(&mut self, card: &RecordId) -> Result<Option<CardState>> {
        if let Some(s) = self.c.card_states.get(card) {
            return Ok(s.clone());
        }
        let r = self.q_opt(
            query::<Postgres>("SELECT schedule, memory, answered FROM card_state WHERE account_id = $1 AND card = $2")
                .bind(self.account.clone())
                .bind(card.0.clone()),
        )?;
        let s = r
            .map(|r| {
                Ok::<_, Error>(CardState {
                    schedule: r.try_get(0).map_err(pg)?,
                    memory: r.try_get(1).map_err(pg)?,
                    answered: r.try_get(2).map_err(pg)?,
                })
            })
            .transpose()?;
        self.c.card_states.insert(card.clone(), s.clone());
        Ok(s)
    }
}

impl StateStore for PgTx {
    fn put_record(&mut self, key: &RecordKey, rec: Option<&Record>) -> Result<()> {
        self.check_write()?;
        let c = &mut self.c;
        if let Some(old) = c.records.insert(key.clone(), rec.cloned())
            && !c.dirty_records.contains(key)
        {
            c.stored_records.insert(key.clone(), old);
        }
        c.dirty_records.insert(key.clone());
        Ok(())
    }

    fn put_card_event(&mut self, e: &CardEvent) -> Result<()> {
        self.check_write()?;
        self.c.card_events.insert(e.id, Some(e.clone()));
        self.c.dirty_card_events.insert(e.id);
        Ok(())
    }

    fn delete_card_event(&mut self, id: &EventId) -> Result<()> {
        self.check_write()?;
        self.c.card_events.insert(*id, None);
        self.c.dirty_card_events.insert(*id);
        Ok(())
    }

    fn put_remap(&mut self, old: &RecordId, r: Option<&Remap>) -> Result<()> {
        self.check_write()?;
        self.c.remaps.insert(old.clone(), r.cloned());
        self.c.dirty_remaps.insert(old.clone());
        Ok(())
    }

    fn put_rejection(&mut self, r: &Rejection) -> Result<()> {
        self.check_write()?;
        self.c.rejections.insert(r.event, r.clone());
        Ok(())
    }

    fn put_card_state(&mut self, card: &RecordId, s: Option<&CardState>) -> Result<()> {
        self.check_write()?;
        self.c.card_states.insert(card.clone(), s.cloned());
        self.c.dirty_card_states.insert(card.clone());
        Ok(())
    }

    fn bucket_digest(&mut self, b: u8) -> Result<Digest> {
        Ok(self.load_digests()?.get(&b).copied().unwrap_or_default())
    }

    fn put_bucket_digest(&mut self, b: u8, d: &Digest) -> Result<()> {
        self.check_write()?;
        let m = self.load_digests()?;
        if *d == Digest::ZERO {
            m.remove(&b);
        } else {
            m.insert(b, *d);
        }
        self.c.dirty_digests.insert(b);
        Ok(())
    }

    fn bucket_contents(&mut self, b: u8) -> Result<BucketContents> {
        self.flush()?;
        let acc = self.account.clone();
        let bb = b as i16;
        // Records with fields and tags, in key order (rtype, then id bytes).
        let heads = self.q_all(
            query::<Postgres>(
                "SELECT rtype, id, status, ver, ver_ev, last_ev FROM records WHERE account_id = $1 AND bucket = $2 ORDER BY rtype, id",
            )
            .bind(acc.clone())
            .bind(bb),
        )?;
        let mut records: Vec<(RecordKey, Record)> = Vec::with_capacity(heads.len());
        let mut index: HashMap<(i32, Vec<u8>), usize> = HashMap::new();
        for r in &heads {
            let rtype: i32 = r.try_get(0).map_err(pg)?;
            let id: Vec<u8> = r.try_get(1).map_err(pg)?;
            index.insert((rtype, id.clone()), records.len());
            records.push((
                RecordKey {
                    rtype: rtype as RecordType,
                    id: RecordId(id),
                },
                record_head_from(r, 2)?,
            ));
        }
        for r in self.q_all(
            query::<Postgres>(
                "SELECT rtype, id, field, value, ver, ver_ev, last_ev FROM fields WHERE account_id = $1 AND bucket = $2",
            )
            .bind(acc.clone())
            .bind(bb),
        )? {
            let k = (r.try_get::<i32, _>(0).map_err(pg)?, r.try_get::<Vec<u8>, _>(1).map_err(pg)?);
            let (f, x) = field_from(&r, 2)?;
            let i = *index.get(&k).ok_or_else(|| Error::Storage("field without record".into()))?;
            records[i].1.fields.insert(f, x);
        }
        for r in self.q_all(
            query::<Postgres>(
                "SELECT rtype, id, tag FROM tags WHERE account_id = $1 AND bucket = $2",
            )
            .bind(acc.clone())
            .bind(bb),
        )? {
            let k = (
                r.try_get::<i32, _>(0).map_err(pg)?,
                r.try_get::<Vec<u8>, _>(1).map_err(pg)?,
            );
            let i = *index
                .get(&k)
                .ok_or_else(|| Error::Storage("tag without record".into()))?;
            records[i].1.tags.insert(r.try_get(2).map_err(pg)?);
        }
        let card_events = self
            .q_all(
                query::<Postgres>(AssertSqlSafe(format!(
                    "SELECT {CARD_EVENT_COLS} FROM card_events WHERE account_id = $1 AND bucket = $2 ORDER BY event_id"
                )))
                .bind(acc.clone())
                .bind(bb),
            )?
            .iter()
            .map(card_event_from)
            .collect::<Result<Vec<_>>>()?;
        let remaps = self
            .q_all(
                query::<Postgres>("SELECT old, new, seq FROM remaps WHERE account_id = $1 AND bucket = $2 ORDER BY old")
                    .bind(acc.clone())
                    .bind(bb),
            )?
            .iter()
            .map(|r| {
                Ok(Remap {
                    old: RecordId(r.try_get(0).map_err(pg)?),
                    new: RecordId(r.try_get(1).map_err(pg)?),
                    seq: r.try_get::<i64, _>(2).map_err(pg)? as u64,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let rejections = self
            .q_all(
                query::<Postgres>(
                    "SELECT event_id, seq, kind, reason FROM rejections WHERE account_id = $1 AND bucket = $2 ORDER BY event_id",
                )
                .bind(acc)
                .bind(bb),
            )?
            .iter()
            .map(|r| {
                Ok(Rejection {
                    event: event_id_from(r.try_get(0).map_err(pg)?)?,
                    seq: r.try_get::<i64, _>(1).map_err(pg)? as u64,
                    kind: r.try_get::<i32, _>(2).map_err(pg)? as u16,
                    reason: r.try_get(3).map_err(pg)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(BucketContents {
            bucket: b,
            records,
            card_events,
            remaps,
            rejections,
        })
    }

    fn card_states(&mut self, b: u8) -> Result<Vec<(RecordId, CardState)>> {
        self.flush()?;
        let rows = self.q_all(
            query::<Postgres>(
                "SELECT card, schedule, memory, answered FROM card_state WHERE account_id = $1 AND bucket = $2 ORDER BY card",
            )
            .bind(self.account.clone())
            .bind(b as i16),
        )?;
        rows.iter()
            .map(|r| {
                Ok((
                    RecordId(r.try_get(0).map_err(pg)?),
                    CardState {
                        schedule: r.try_get(1).map_err(pg)?,
                        memory: r.try_get(2).map_err(pg)?,
                        answered: r.try_get(3).map_err(pg)?,
                    },
                ))
            })
            .collect()
    }

    fn clear_bucket(&mut self, b: u8) -> Result<()> {
        self.check_write()?;
        self.flush()?;
        for t in [
            "records",
            "fields",
            "tags",
            "card_events",
            "remaps",
            "card_state",
            "rejections",
            "digest_buckets",
        ] {
            self.q_exec(
                query::<Postgres>(AssertSqlSafe(format!(
                    "DELETE FROM {t} WHERE account_id = $1 AND bucket = $2"
                )))
                .bind(self.account.clone())
                .bind(b as i16),
            )?;
        }
        self.invalidate();
        self.load_digests()?.remove(&b);
        Ok(())
    }
}

impl ServerTx for PgTx {
    fn account(&mut self) -> Result<AccountRow> {
        if let Some(r) = &self.row {
            return Ok(r.clone());
        }
        let r = self.q_opt(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {ACCOUNT_COLS} FROM accounts WHERE account_id = $1"
            )))
            .bind(self.account.clone()),
        )?;
        let row = r
            .as_ref()
            .map(account_from)
            .transpose()?
            .unwrap_or_default();
        self.row = Some(row.clone());
        Ok(row)
    }

    fn put_account(&mut self, row: &AccountRow) -> Result<()> {
        self.check_write()?;
        self.row = Some(row.clone());
        self.c.account = true;
        Ok(())
    }

    fn device(&mut self, id: &DeviceId) -> Result<Option<DeviceRow>> {
        if let Some(d) = self.c.devices.get(id) {
            return Ok(d.clone());
        }
        let r = self.q_opt(
            query::<Postgres>("SELECT high_seq, last_seen, push_token FROM devices WHERE account_id = $1 AND device_id = $2")
                .bind(self.account.clone())
                .bind(id.0.to_vec()),
        )?;
        let d = r
            .map(|r| {
                Ok::<_, Error>(DeviceRow {
                    device_id: *id,
                    high_seq: r.try_get::<i64, _>(0).map_err(pg)? as u64,
                    last_seen: r.try_get::<Option<i64>, _>(1).map_err(pg)?.unwrap_or(0),
                    push_token: r.try_get(2).map_err(pg)?,
                })
            })
            .transpose()?;
        self.c.devices.insert(*id, d.clone());
        Ok(d)
    }

    fn put_device(&mut self, row: &DeviceRow) -> Result<()> {
        self.check_write()?;
        self.c.devices.insert(row.device_id, Some(row.clone()));
        self.c.dirty_devices.insert(row.device_id);
        Ok(())
    }

    fn event_by_id(&mut self, id: &EventId) -> Result<Option<StoredEvent>> {
        if let Some(i) = self.c.event_index.get(id) {
            return Ok(Some(self.c.events[*i].clone()));
        }
        if self.known_absent(id) {
            return Ok(None);
        }
        let r = self.q_opt(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events WHERE account_id = $1 AND device_id = $2 AND device_seq = $3"
            )))
            .bind(self.account.clone())
            .bind(id.device.0.to_vec())
            .bind(id.seq as i64),
        )?;
        r.as_ref().map(stored_event_from).transpose()
    }

    fn event_at(&mut self, seq: Seq) -> Result<Option<StoredEvent>> {
        // New events have the highest seqs, in order.
        if let Some(first) = self.c.events.first()
            && seq >= first.seq
        {
            return Ok(self.c.events.get((seq - first.seq) as usize).cloned());
        }
        let r = self.q_opt(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events WHERE account_id = $1 AND seq = $2"
            )))
            .bind(self.account.clone())
            .bind(seq as i64),
        )?;
        r.as_ref().map(stored_event_from).transpose()
    }

    fn events_after(&mut self, after: Seq, max_bytes: usize) -> Result<(Vec<StoredEvent>, bool)> {
        const CHUNK: i64 = 256;
        self.flush()?;
        let mut out: Vec<StoredEvent> = Vec::new();
        let mut size = 0;
        let mut from = after;
        loop {
            let rows = self.q_all(
                query::<Postgres>(AssertSqlSafe(format!(
                    "SELECT {EVENT_COLS} FROM events WHERE account_id = $1 AND seq > $2 ORDER BY seq LIMIT $3"
                )))
                .bind(self.account.clone())
                .bind(from as i64)
                .bind(CHUNK),
            )?;
            let n = rows.len() as i64;
            for r in &rows {
                let e = stored_event_from(r)?;
                if !out.is_empty() && size + e.size() > max_bytes {
                    return Ok((out, true));
                }
                size += e.size();
                from = e.seq;
                out.push(e);
            }
            if n < CHUNK {
                return Ok((out, false));
            }
        }
    }

    fn group_members(&mut self, group: &GroupId) -> Result<Vec<StoredEvent>> {
        self.flush()?;
        let rows = self.q_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events e
                 WHERE account_id = $1 AND group_id = $2 AND pending
                   AND NOT EXISTS (SELECT 1 FROM events x WHERE x.account_id = $1
                                   AND x.group_id = $2 AND x.group_end)
                 ORDER BY seq"
            )))
            .bind(self.account.clone())
            .bind(group.to_vec()),
        )?;
        let members: Vec<StoredEvent> =
            rows.iter().map(stored_event_from).collect::<Result<_>>()?;
        // The group is decided next, member by member (§5.3): read the
        // records that they name in one statement, not one each.
        let bodies: Vec<&[u8]> = members.iter().filter_map(|m| m.bytes.as_deref()).collect();
        self.load_records(batch_keys(&bodies, self.card_type))?;
        Ok(members)
    }

    fn group_ended(&mut self, group: &GroupId) -> Result<bool> {
        if let Some(e) = self.c.groups_ended.get(group) {
            return Ok(*e);
        }
        let row = self.q_opt(
            query::<Postgres>("SELECT 1 AS one FROM events WHERE account_id = $1 AND group_id = $2 AND group_end LIMIT 1")
                .bind(self.account.clone())
                .bind(group.to_vec()),
        )?;
        self.c.groups_ended.insert(*group, row.is_some());
        Ok(row.is_some())
    }

    /// The open groups first, one index probe per group, then the members
    /// of those only. In one statement, the planner joined every member
    /// of every group (members stay `pending` after their group ends) and
    /// only then dropped those of closed groups: the time grew with all
    /// grouped events of the account.
    fn open_group_members(&mut self) -> Result<Vec<StoredEvent>> {
        self.flush()?;
        let open: Vec<Vec<u8>> = self
            .q_all(
                query::<Postgres>(AssertSqlSafe(format!(
                    "{GROUP_IDS} SELECT g.id FROM groups g
                     WHERE g.id IS NOT NULL
                       AND NOT EXISTS (SELECT 1 FROM events x WHERE x.account_id = $1
                                       AND x.group_id = g.id AND x.group_end)"
                )))
                .bind(self.account.clone()),
            )?
            .iter()
            .map(|r| r.try_get(0).map_err(pg))
            .collect::<Result<_>>()?;
        if open.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.q_all(
            query::<Postgres>(AssertSqlSafe(format!(
                "SELECT {EVENT_COLS} FROM events
                 WHERE account_id = $1 AND group_id = ANY($2) AND pending
                 ORDER BY seq"
            )))
            .bind(self.account.clone())
            .bind(open),
        )?;
        rows.iter().map(stored_event_from).collect()
    }

    fn insert_event(&mut self, ev: &StoredEvent) -> Result<()> {
        self.check_write()?;
        if let Some(last) = self.c.events.last()
            && ev.seq != last.seq + 1
        {
            return Err(Error::Storage(format!(
                "event seq {} after {}",
                ev.seq, last.seq
            )));
        }
        if let (Some(g), true) = (ev.group_id, ev.group_end) {
            self.c.groups_ended.insert(g, true);
        }
        self.c.event_index.insert(ev.id, self.c.events.len());
        self.c.events.push(ev.clone());
        Ok(())
    }

    fn drop_body(&mut self, seq: Seq) -> Result<()> {
        self.check_write()?;
        self.flush()?;
        self.q_exec(
            query::<Postgres>("UPDATE events SET body = NULL WHERE account_id = $1 AND seq = $2")
                .bind(self.account.clone())
                .bind(seq as i64),
        )
        .map(|_| ())
    }

    fn adjust_media_ref(&mut self, sha: &Hash, delta: i64, now: i64) -> Result<()> {
        self.check_write()?;
        self.media.push((*sha, delta, now));
        Ok(())
    }

    fn savepoint(&mut self) -> Result<()> {
        self.flush()?;
        let name = format!("sp{}", self.saved.len());
        self.q_exec(query::<Postgres>(AssertSqlSafe(format!(
            "SAVEPOINT {name}"
        ))))?;
        self.saved.push(Saved {
            name,
            media: self.media.len(),
            row: self.row.clone(),
            digests: self.digests.clone(),
        });
        Ok(())
    }

    fn rollback_to_savepoint(&mut self) -> Result<()> {
        let s = self
            .saved
            .pop()
            .ok_or_else(|| Error::Storage("no savepoint".into()))?;
        // Writes since the savepoint: unsent ones are dropped, sent ones
        // roll back; the caches may hold either, so they go too.
        self.c = Cache::default();
        self.q_exec(query::<Postgres>(AssertSqlSafe(format!(
            "ROLLBACK TO SAVEPOINT {}",
            s.name
        ))))?;
        self.q_exec(query::<Postgres>(AssertSqlSafe(format!(
            "RELEASE SAVEPOINT {}",
            s.name
        ))))?;
        self.media.truncate(s.media);
        self.row = s.row;
        self.digests = s.digests;
        Ok(())
    }

    fn release_savepoint(&mut self) -> Result<()> {
        let s = self
            .saved
            .pop()
            .ok_or_else(|| Error::Storage("no savepoint".into()))?;
        self.q_exec(query::<Postgres>(AssertSqlSafe(format!(
            "RELEASE SAVEPOINT {}",
            s.name
        ))))
        .map(|_| ())
    }

    fn commit(mut self) -> Result<()> {
        self.flush()?;
        let mut media = std::mem::take(&mut self.media);
        // Stable: the changes of one blob keep their order.
        media.sort_by_key(|m| m.0);
        for (sha, delta, now) in media {
            let q = query_scalar::<Postgres, i64>(ADJUST_REF_SQL)
                .bind(sha.to_vec())
                .bind(delta)
                .bind(now);
            let count: i64 = self.on_conn(async |c| q.fetch_one(c).await)?;
            if count < 0 {
                return Err(Error::Storage(format!(
                    "negative ref count for {}",
                    inza_sync::types::hex(&sha)
                )));
            }
            // The same change for this account: download access (§10).
            let account = self.account.clone();
            self.q_exec(
                query::<Postgres>(
                    "INSERT INTO account_media (account_id, sha256, ref_count) VALUES ($1, $2, $3)
                     ON CONFLICT (account_id, sha256) DO UPDATE SET ref_count = account_media.ref_count + EXCLUDED.ref_count",
                )
                .bind(account)
                .bind(sha.to_vec())
                .bind(delta),
            )?;
        }
        self.on_conn(async |c| PgTransactionManager::commit(c).await)?;
        // Back to the store: Drop sees no open transaction.
        let c = self.conn.take().expect("open transaction");
        self.give_back(c);
        Ok(())
    }
}
