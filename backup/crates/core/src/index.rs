//! The study index: what the queue, the counts, search, and load balancing
//! need of every card, kept in memory by the [`Store`](crate::Store).
//!
//! Reading every card and note record for each call cost about 0.5 s at
//! 50 000 notes. The index reads them one time, with only the columns it
//! needs, and then reads again only the records that changed.
//!
//! Every writer changes the local view through the `l_records` and
//! `l_card_state` tables (commits, pulled events, local view rebuilds,
//! snapshots, repairs). A change of a record's fields or tags always writes
//! its `l_records` row again (`SqliteState::put_record`, and the rebuilds
//! copy all three tables). Triggers in the database write the key of each
//! changed card and note to `core_changes`, in order, so the index of every
//! connection (an app's UI and its sync worker, the CLI) reads again only
//! what any connection changed since its last read. A full reload on every
//! commit of another connection made each sync of the worker cost the UI
//! one load (about 60 ms at 30 000 notes on a laptop, seconds on a phone).
//!
//! `core_changes` keeps the last [`KEEP`] keys; an index that is further
//! behind loads again. On a database with an exclusive lock (web), the log
//! and its triggers are temporary ([`install`]).
//!
//! A cold load reads the cards from `core_queue`, one narrow row per card
//! with what the index needs (status, the `suspended`, `buried_until` and
//! `position` fields as stored, and the schedule), kept by triggers on
//! `l_records` and `l_card_state` ([`install_queue`]). Reading those
//! columns from `l_records`, `l_fields` (every field of every card), and
//! `l_card_state` took 30 of the 41 ms of a cold start at 30 000 notes on a
//! laptop; with the table, the start takes 22 ms.
//!
//! Strings are shared: a card holds its note key, deck ID, and tags as
//! `Arc`s of its note's and deck's, and the map key is its own ID.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Bound::{Included, Unbounded};
use std::sync::Arc;

use inza_sched::{CardFlags, QueueCard, Schedule};
use inza_sync::types::Status;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::codec;
use crate::error::Result;
use crate::schema::{CARD, NOTE, card as cf};

/// The number of confirmed records and card events that another device's
/// events (or a snapshot or repair) wrote: `Store::undo_own` refuses when
/// it moved after the connection's own change (ABOUT, Sync and data).
pub(crate) fn foreign_changes(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT n FROM core_foreign", [], |r| r.get(0))?)
}

/// `core_changes` keeps this many of the newest keys.
const KEEP: i64 = 20_000;

/// Creates the change log, the foreign change count, and their triggers.
/// With an exclusive lock (web) no other connection can open the
/// database, so the log is temporary, in memory: it costs no writes to
/// the file.
pub(crate) fn install(conn: &Connection) -> Result<()> {
    let (n, c) = (NOTE, CARD);
    let mode: String = conn.query_row("PRAGMA locking_mode", [], |r| r.get(0))?;
    let (temp, main) = if mode.eq_ignore_ascii_case("exclusive") {
        ("TEMP ", "main.")
    } else {
        ("", "")
    };
    // The rows of a rolled back transaction go with it, and pruning
    // deletes only the oldest rows, so the sequence has no gaps.
    conn.execute_batch(&format!(
        "
CREATE {temp}TABLE IF NOT EXISTS core_changes(
  seq INTEGER PRIMARY KEY, rtype INTEGER NOT NULL, id BLOB NOT NULL);
CREATE {temp}TRIGGER IF NOT EXISTS core_changes_rec_ins AFTER INSERT ON {main}l_records
  WHEN new.rtype IN ({n}, {c}) BEGIN INSERT INTO core_changes(rtype, id) VALUES (new.rtype, new.id); END;
CREATE {temp}TRIGGER IF NOT EXISTS core_changes_rec_upd AFTER UPDATE ON {main}l_records
  WHEN new.rtype IN ({n}, {c}) BEGIN INSERT INTO core_changes(rtype, id) VALUES (new.rtype, new.id); END;
CREATE {temp}TRIGGER IF NOT EXISTS core_changes_rec_del AFTER DELETE ON {main}l_records
  WHEN old.rtype IN ({n}, {c}) BEGIN INSERT INTO core_changes(rtype, id) VALUES (old.rtype, old.id); END;
CREATE {temp}TRIGGER IF NOT EXISTS core_changes_state_ins AFTER INSERT ON {main}l_card_state
  BEGIN INSERT INTO core_changes(rtype, id) VALUES ({c}, new.card); END;
CREATE {temp}TRIGGER IF NOT EXISTS core_changes_state_upd AFTER UPDATE ON {main}l_card_state
  BEGIN INSERT INTO core_changes(rtype, id) VALUES ({c}, new.card); END;
CREATE {temp}TRIGGER IF NOT EXISTS core_changes_state_del AFTER DELETE ON {main}l_card_state
  BEGIN INSERT INTO core_changes(rtype, id) VALUES ({c}, old.card); END;
CREATE {temp}TRIGGER IF NOT EXISTS core_changes_prune AFTER INSERT ON core_changes
  WHEN new.seq % 1000 = 0 BEGIN DELETE FROM core_changes WHERE seq <= new.seq - {KEEP}; END;
"
    ))?;
    install_queue(conn)?;
    // The foreign change count is in the file on every platform: an undo
    // row keeps the count of its time, and a store opened again (a web
    // reload) must see a sync that came after it.
    conn.execute_batch(
        "
CREATE TABLE IF NOT EXISTS core_foreign(id INTEGER PRIMARY KEY CHECK (id = 1), n INTEGER NOT NULL);
INSERT OR IGNORE INTO core_foreign VALUES (1, 0);
CREATE TRIGGER IF NOT EXISTS core_foreign_rec_ins AFTER INSERT ON c_records
  WHEN substr(new.last_ev, 1, 16) IS NOT (SELECT device_id FROM sync_state)
  BEGIN UPDATE core_foreign SET n = n + 1; END;
CREATE TRIGGER IF NOT EXISTS core_foreign_rec_upd AFTER UPDATE ON c_records
  WHEN substr(new.last_ev, 1, 16) IS NOT (SELECT device_id FROM sync_state)
  BEGIN UPDATE core_foreign SET n = n + 1; END;
CREATE TRIGGER IF NOT EXISTS core_foreign_ev AFTER INSERT ON c_card_events
  WHEN substr(new.event_id, 1, 16) IS NOT (SELECT device_id FROM sync_state)
  BEGIN UPDATE core_foreign SET n = n + 1; END;
",
    )?;
    Ok(())
}

/// Creates `core_queue` and its triggers and fills it from the local view,
/// one time: a database from before it gets it on its first open.
fn install_queue(conn: &Connection) -> Result<()> {
    let has = |c: &Connection| -> rusqlite::Result<bool> {
        c.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='core_queue'",
            [],
            |r| r.get(0),
        )
    };
    if has(conn)? {
        return Ok(());
    }
    let c = CARD;
    let (s, b, p) = (cf::SUSPENDED, cf::BURIED_UNTIL, cf::POSITION);
    // A card's row is written with its `l_records` row. The sync device
    // writes that row after the record's fields and its card state
    // (`SqliteState::insert_record`, the local view rebuilds), and again
    // after any change of a field; a change of the card state alone
    // updates the schedule.
    let row = |id: &str| {
        format!(
            "{id}, (SELECT value FROM l_fields WHERE rtype={c} AND id={id} AND field={s}),
    (SELECT value FROM l_fields WHERE rtype={c} AND id={id} AND field={b}),
    (SELECT value FROM l_fields WHERE rtype={c} AND id={id} AND field={p}),
    (SELECT schedule FROM l_card_state WHERE card={id})"
        )
    };
    let (new_row, fill_row) = (row("new.id"), row("r.id"));
    let sql = format!(
        "
CREATE TABLE core_queue(
  card BLOB PRIMARY KEY NOT NULL, status INTEGER NOT NULL, suspended BLOB, buried BLOB,
  position BLOB, schedule BLOB) WITHOUT ROWID;
INSERT INTO core_queue(card, suspended, buried, position, schedule, status)
  SELECT {fill_row}, r.status FROM l_records r WHERE r.rtype={c};
CREATE TRIGGER core_queue_rec_ins AFTER INSERT ON l_records WHEN new.rtype = {c} BEGIN
  INSERT OR REPLACE INTO core_queue(card, suspended, buried, position, schedule, status)
    VALUES ({new_row}, new.status); END;
CREATE TRIGGER core_queue_rec_upd AFTER UPDATE ON l_records WHEN new.rtype = {c} BEGIN
  INSERT OR REPLACE INTO core_queue(card, suspended, buried, position, schedule, status)
    VALUES ({new_row}, new.status); END;
CREATE TRIGGER core_queue_rec_del AFTER DELETE ON l_records WHEN old.rtype = {c} BEGIN
  DELETE FROM core_queue WHERE card=old.id; END;
CREATE TRIGGER core_queue_state_ins AFTER INSERT ON l_card_state BEGIN
  UPDATE core_queue SET schedule=new.schedule WHERE card=new.card; END;
CREATE TRIGGER core_queue_state_upd AFTER UPDATE ON l_card_state BEGIN
  UPDATE core_queue SET schedule=new.schedule WHERE card=new.card; END;
CREATE TRIGGER core_queue_state_del AFTER DELETE ON l_card_state BEGIN
  UPDATE core_queue SET schedule=NULL WHERE card=old.card; END;
"
    );
    conn.execute_batch("BEGIN IMMEDIATE")?;
    // Another process may have made it while this one waited.
    let made = has(conn)
        .map_err(crate::Error::from)
        .and_then(|has| {
            if !has {
                conn.execute_batch(&sql)?;
            }
            Ok(())
        })
        .and_then(|()| Ok(conn.execute_batch("COMMIT")?));
    if made.is_err() && !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    made
}

/// A card whose `core_queue` row differs from the local view, if any
/// (tests: the triggers keep the two equal).
pub(crate) fn check_queue(conn: &Connection) -> Result<Option<String>> {
    let c = CARD;
    let f = |field| {
        format!("(SELECT value FROM l_fields WHERE rtype={c} AND id=r.id AND field={field})")
    };
    let sql = format!(
        "WITH want AS (SELECT r.id, r.status, {}, {}, {},
           (SELECT schedule FROM l_card_state WHERE card=r.id) FROM l_records r WHERE r.rtype={c})
         SELECT id FROM (SELECT * FROM want
           EXCEPT SELECT card, status, suspended, buried, position, schedule FROM core_queue)
         UNION ALL SELECT card FROM (SELECT card, status, suspended, buried, position, schedule
           FROM core_queue EXCEPT SELECT * FROM want)
         LIMIT 1",
        f(cf::SUSPENDED),
        f(cf::BURIED_UNTIL),
        f(cf::POSITION)
    );
    let card: Option<Vec<u8>> = conn.query_row(&sql, [], |r| r.get(0)).optional()?;
    Ok(card.map(|id| {
        format!(
            "core_queue differs from the local view for card {}",
            id_string(&id)
        )
    }))
}

/// One card that is not deleted.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct IndexedCard {
    pub status: Status,
    pub position: u32,
    /// The card has a schedule from its events (else it is new at
    /// `position`).
    pub has_schedule: bool,
    /// Card ID, note key (`<deck>:<note>`), deck, the note's tags, the
    /// current schedule, and the flags.
    pub queue: QueueCard,
}

#[derive(Clone, Debug, PartialEq)]
struct NoteEntry {
    status: Status,
    tags: Arc<[String]>,
}

#[derive(Default)]
pub(crate) struct StudyIndex {
    /// By card ID. Deleted cards are left out.
    cards: BTreeMap<Arc<str>, IndexedCard>,
    /// By note key. Deleted notes are kept: their cards may not be.
    notes: HashMap<Arc<str>, NoteEntry>,
    /// Deck IDs, so that the cards of a deck share one.
    decks: HashSet<Arc<str>>,
    /// The last `core_changes` row read outside a transaction.
    seen: i64,
    /// The last row read inside the current transaction.
    seen_in_transaction: i64,
    /// Keys read inside a transaction. A rollback takes back their rows
    /// and their `core_changes` rows, so they are read again after it.
    in_transaction: Vec<(u16, Vec<u8>)>,
    /// Loaded inside a transaction: loaded again after it.
    loaded_in_transaction: bool,
}

impl StudyIndex {
    /// Cards that are not deleted, by card ID.
    pub fn cards(&self) -> impl Iterator<Item = &IndexedCard> {
        self.cards.values()
    }

    /// The cards of a deck, by card ID.
    pub fn deck_cards<'a>(&'a self, deck: &str) -> impl Iterator<Item = &'a IndexedCard> + 'a {
        let prefix = format!("{deck}:");
        self.cards
            .range::<str, _>((Included(prefix.as_str()), Unbounded))
            .take_while(move |(id, _)| id.starts_with(&prefix))
            .map(|(_, c)| c)
    }

    /// The notes of a deck (deleted ones too): key, status, and tags.
    pub fn deck_notes<'a>(
        &'a self,
        deck: &str,
    ) -> impl Iterator<Item = (&'a str, Status, &'a [String])> + 'a {
        let prefix = format!("{deck}:");
        self.notes
            .iter()
            .filter(move |(k, _)| k.starts_with(&prefix))
            .map(|(k, n)| (&**k, n.status, &*n.tags))
    }

    /// The status of a note, if it exists.
    pub fn note_status(&self, key: &str) -> Option<Status> {
        self.notes.get(key).map(|n| n.status)
    }

    /// Live notes per deck ID.
    pub fn live_notes_per_deck(&self) -> BTreeMap<String, u32> {
        let mut out = BTreeMap::new();
        for (key, n) in &self.notes {
            if n.status == Status::Live
                && let Some((deck, _)) = key.split_once(':')
            {
                *out.entry(deck.to_string()).or_default() += 1;
            }
        }
        out
    }

    /// True when the card is live and its note is live: it can be studied.
    pub fn studyable(&self, c: &IndexedCard) -> bool {
        c.status == Status::Live && self.note_status(&c.queue.note_id) == Some(Status::Live)
    }

    /// Tags of live notes with their note count.
    pub fn tag_counts(&self) -> BTreeMap<String, u32> {
        let mut m: BTreeMap<String, u32> = BTreeMap::new();
        for n in self.notes.values() {
            if n.status == Status::Live {
                for t in n.tags.iter() {
                    *m.entry(t.clone()).or_default() += 1;
                }
            }
        }
        m
    }

    /// The first difference from `other` (a fresh load), if any.
    pub fn diff(&self, other: &StudyIndex) -> Option<String> {
        for (id, c) in &self.cards {
            match other.cards.get(id) {
                Some(o) if o == c => {}
                o => return Some(format!("card {id}: index {c:?}, records {o:?}")),
            }
        }
        if let Some(id) = other.cards.keys().find(|id| !self.cards.contains_key(*id)) {
            return Some(format!("card {id} is missing from the index"));
        }
        let sorted = |m: &HashMap<Arc<str>, NoteEntry>| -> BTreeMap<Arc<str>, NoteEntry> {
            m.iter().map(|(k, n)| (k.clone(), n.clone())).collect()
        };
        let (a, b) = (sorted(&self.notes), sorted(&other.notes));
        if let Some(k) = a.keys().chain(b.keys()).find(|k| a.get(*k) != b.get(*k)) {
            return Some(format!(
                "note {k}: index {:?}, records {:?}",
                a.get(k),
                b.get(k)
            ));
        }
        None
    }

    /// Reads the whole index, in one read transaction so that another
    /// connection's commit cannot fall between its scans.
    pub fn load(c: &Connection) -> Result<StudyIndex> {
        if !c.is_autocommit() {
            return StudyIndex::load_now(c);
        }
        c.execute_batch("BEGIN")?;
        let ix = StudyIndex::load_now(c);
        c.execute_batch("COMMIT")?;
        let mut ix = ix?;
        ix.loaded_in_transaction = false;
        Ok(ix)
    }

    /// Marks an index loaded inside a transaction as a load of the
    /// committed state: the caller knows that the transaction has not
    /// changed the database.
    pub fn loaded_committed(&mut self) {
        self.loaded_in_transaction = false;
    }

    fn load_now(c: &Connection) -> Result<StudyIndex> {
        let seen = last_change(c)?;
        let mut ix = StudyIndex {
            loaded_in_transaction: true,
            seen,
            seen_in_transaction: seen,
            ..StudyIndex::default()
        };
        // Notes and their tags in two scans, merged by note key.
        let mut notes: Vec<(String, Status, Vec<String>)> = Vec::new();
        let mut st = c.prepare("SELECT id, status FROM l_records WHERE rtype=?1 ORDER BY id")?;
        let mut rows = st.query(params![NOTE])?;
        while let Some(r) = rows.next()? {
            if let Some(status) = Status::from_u8(r.get(1)?) {
                notes.push((id_string(blob(r, 0)?), status, Vec::new()));
            }
        }
        let mut st = c.prepare("SELECT id, tag FROM l_tags WHERE rtype=?1 ORDER BY id, tag")?;
        let mut rows = st.query(params![NOTE])?;
        let mut at = 0;
        while let Some(r) = rows.next()? {
            if let Some(i) = seek(&notes, &mut at, blob(r, 0)?) {
                notes[i].2.push(r.get(1)?);
            }
        }
        ix.notes = notes
            .into_iter()
            .map(|(key, status, tags)| {
                let entry = NoteEntry {
                    status,
                    tags: tags.into(),
                };
                (key.into(), entry)
            })
            .collect();
        let mut cards: Vec<(String, Status, CardColumns)> = Vec::new();
        let mut st = c.prepare(
            "SELECT card, status, suspended, buried, position, schedule FROM core_queue ORDER BY card",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let Some(status) = Status::from_u8(r.get(1)?).filter(|s| *s != Status::Deleted) else {
                continue;
            };
            cards.push((id_string(blob(r, 0)?), status, CardColumns::of(r)?));
        }
        // The cards come in key order: the map is built in bulk, not by
        // one insert per card.
        let cards: Vec<(Arc<str>, IndexedCard)> = cards
            .into_iter()
            .filter_map(|(id, status, cols)| ix.card(id, status, cols))
            .map(|c| (c.queue.card_id.clone(), c))
            .collect();
        ix.cards = cards.into_iter().collect();
        Ok(ix)
    }

    /// Reads again the records that changed since the last call. Returns
    /// false when the index must be loaded again: it is more than [`KEEP`]
    /// changes behind, or so many records changed that a full
    /// [`StudyIndex::load`] is cheaper.
    pub fn refresh(&mut self, c: &Connection) -> Result<bool> {
        let autocommit = c.is_autocommit();
        if self.loaded_in_transaction && autocommit {
            return Ok(false);
        }
        let from = if autocommit {
            self.seen
        } else {
            self.seen_in_transaction
        };
        let limit = 2_000 + self.cards.len() as i64 / 8;
        let rows: Vec<(i64, u16, Vec<u8>)> = {
            let mut st = c.prepare_cached(
                "SELECT seq, rtype, id FROM core_changes WHERE seq > ?1 ORDER BY seq LIMIT ?2",
            )?;
            st.query_map(params![from, limit + 1], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        // Pruned rows that this index has not read.
        if rows.first().is_some_and(|r| r.0 != from + 1) || rows.len() as i64 > limit {
            return Ok(false);
        }
        let last = rows.last().map_or(from, |r| r.0);
        let mut dirty: Vec<(u16, Vec<u8>)> = rows.into_iter().map(|(_, t, id)| (t, id)).collect();
        if autocommit {
            self.seen = last;
            self.seen_in_transaction = last;
            dirty.append(&mut self.in_transaction);
        } else {
            self.seen_in_transaction = last;
            self.in_transaction.extend(dirty.iter().cloned());
        }
        if dirty.is_empty() {
            return Ok(true);
        }
        dirty.sort();
        dirty.dedup();
        // Notes first: a card takes its note's tags.
        for (_, id) in dirty.iter().filter(|(t, _)| *t == NOTE) {
            self.reload_note(c, id)?;
        }
        for (_, id) in dirty.iter().filter(|(t, _)| *t == CARD) {
            self.reload_card(c, id)?;
        }
        Ok(true)
    }

    fn reload_note(&mut self, c: &Connection, id: &[u8]) -> Result<()> {
        let key = id_string(id);
        let status: Option<Status> = c
            .prepare_cached("SELECT status FROM l_records WHERE rtype=?1 AND id=?2")?
            .query_row(params![NOTE, id], |r| r.get(0))
            .optional()?
            .and_then(Status::from_u8);
        let Some(status) = status else {
            self.notes.remove(key.as_str());
            return Ok(());
        };
        let tags: Vec<String> = c
            .prepare_cached("SELECT tag FROM l_tags WHERE rtype=?1 AND id=?2 ORDER BY tag")?
            .query_map(params![NOTE, id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let entry = NoteEntry {
            status,
            tags: tags.into(),
        };
        // The note's cards carry its tags.
        let prefix = format!("{key}:");
        for (_, card) in self
            .cards
            .range_mut::<str, _>((Included(prefix.as_str()), Unbounded))
            .take_while(|(id, _)| id.starts_with(&prefix))
        {
            card.queue.tags = entry.tags.clone();
        }
        self.notes.insert(key.into(), entry);
        Ok(())
    }

    fn reload_card(&mut self, c: &Connection, id: &[u8]) -> Result<()> {
        let key = id_string(id);
        let row = c
            .prepare_cached(
                "SELECT card, status, suspended, buried, position, schedule FROM core_queue WHERE card=?1",
            )?
            .query_row(params![id], |r| {
                Ok((Status::from_u8(r.get(1)?), CardColumns::of(r)?))
            })
            .optional()?;
        let Some((Some(status), cols)) = row.filter(|(s, _)| *s != Some(Status::Deleted)) else {
            self.cards.remove(key.as_str());
            return Ok(());
        };
        match self.card(key.clone(), status, cols) {
            Some(card) => self.cards.insert(card.queue.card_id.clone(), card),
            None => self.cards.remove(key.as_str()),
        };
        Ok(())
    }

    /// A card with shared strings; `None` for a malformed ID.
    fn card(&mut self, id: String, status: Status, cols: CardColumns) -> Option<IndexedCard> {
        let (note_len, deck_len) = id_parts(&id)?;
        let (note_id, tags) = match self.notes.get_key_value(&id[..note_len]) {
            Some((k, n)) => (k.clone(), n.tags.clone()),
            None => (Arc::from(&id[..note_len]), Arc::from([])),
        };
        let deck_id = match self.decks.get(&id[..deck_len]) {
            Some(k) => k.clone(),
            None => {
                let k: Arc<str> = Arc::from(&id[..deck_len]);
                self.decks.insert(k.clone());
                k
            }
        };
        Some(IndexedCard {
            status,
            position: cols.position,
            has_schedule: cols.schedule.is_some(),
            queue: QueueCard {
                schedule: cols
                    .schedule
                    .unwrap_or_else(|| Schedule::new(cols.position)),
                flags: CardFlags {
                    suspended: cols.suspended,
                    buried_until_day: cols.buried_until,
                },
                card_id: id.into(),
                note_id,
                deck_id,
                tags,
            },
        })
    }
}

/// The columns of one card as they are read.
#[derive(Default)]
struct CardColumns {
    suspended: bool,
    buried_until: Option<i32>,
    position: u32,
    schedule: Option<Schedule>,
}

impl CardColumns {
    /// Columns 2 to 5 of a `core_queue` row (`suspended`, `buried`,
    /// `position`, `schedule`), read as [`crate::model::CardRecordView`]
    /// reads the fields: a missing value, or one of the wrong type, is the
    /// default.
    fn of(r: &Row<'_>) -> rusqlite::Result<CardColumns> {
        let opt = |i| -> rusqlite::Result<Option<&[u8]>> {
            let v = r.get_ref(i)?;
            Ok(match v {
                rusqlite::types::ValueRef::Null => None,
                v => Some(v.as_blob().map_err(rusqlite::Error::from)?),
            })
        };
        Ok(CardColumns {
            suspended: opt(2)?.and_then(small_bool).unwrap_or(false),
            buried_until: opt(3)?
                .and_then(small_int)
                .and_then(|i| i32::try_from(i).ok()),
            position: opt(4)?
                .and_then(small_int)
                .and_then(|i| u32::try_from(i).ok())
                .unwrap_or(0),
            schedule: opt(5)?.and_then(|b| codec::decode_schedule(b).ok()),
        })
    }
}

/// The index in `rows` (sorted by ID) of `id`, moving `at` forward: the
/// IDs passed to it come in ascending order.
fn seek<T, U>(rows: &[(String, T, U)], at: &mut usize, id: &[u8]) -> Option<usize> {
    while *at < rows.len() && rows[*at].0.as_bytes() < id {
        *at += 1;
    }
    (rows.get(*at)?.0.as_bytes() == id).then_some(*at)
}

/// The lengths of the note key and the deck ID at the start of a card ID
/// `<deck>:<note>:<variant>`.
fn id_parts(id: &str) -> Option<(usize, usize)> {
    let deck = id.find(':')?;
    let note = deck + 1 + id[deck + 1..].find(':')?;
    Some((note, deck))
}

/// The last `core_changes` row, 0 when it is empty.
fn last_change(c: &Connection) -> Result<i64> {
    Ok(
        c.prepare_cached("SELECT coalesce(max(seq), 0) FROM core_changes")?
            .query_row([], |r| r.get(0))?,
    )
}

fn blob<'a>(r: &'a Row<'_>, i: usize) -> rusqlite::Result<&'a [u8]> {
    r.get_ref(i)?.as_blob().map_err(rusqlite::Error::from)
}

fn id_string(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A CBOR boolean, read as [`crate::model::CardRecordView`] reads it: a
/// value of another type is `None`.
fn small_bool(v: &[u8]) -> Option<bool> {
    match v {
        [0xf5] => Some(true),
        [0xf4] => Some(false),
        // Null, the common value of a cleared field: the slow decoder
        // builds and formats an error for it.
        [0xf6] => None,
        _ => codec::dec(v).ok(),
    }
}

/// A CBOR integer (major types 0 and 1), else the slow decoder.
fn small_int(v: &[u8]) -> Option<i64> {
    let (&head, rest) = v.split_first()?;
    let (major, info) = (head >> 5, head & 0x1f);
    if v == codec::NULL {
        // A cleared field, such as `buried_until` of every card that was
        // never buried: the slow decoder builds and formats an error.
        return None;
    }
    if major > 1 {
        return codec::dec::<i64>(v).ok();
    }
    let n: u64 = match (info, rest) {
        (0..=23, []) => u64::from(info),
        (24, [a]) => u64::from(*a),
        (25, [a, b]) => u64::from(u16::from_be_bytes([*a, *b])),
        (26, r) if r.len() == 4 => u64::from(u32::from_be_bytes(r.try_into().ok()?)),
        (27, r) if r.len() == 8 => u64::from_be_bytes(r.try_into().ok()?),
        _ => return None,
    };
    let n = i64::try_from(n).ok()?;
    Some(if major == 0 { n } else { -1 - n })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::enc;

    #[test]
    fn small_values_decode_like_cbor() {
        for v in [
            0i64,
            23,
            24,
            255,
            256,
            65_535,
            65_536,
            1 << 40,
            -1,
            -24,
            -25,
            -1_000_000,
        ] {
            assert_eq!(small_int(&enc(&v)), Some(v), "{v}");
        }
        assert_eq!(small_int(&codec::NULL), None);
        assert_eq!(small_bool(&enc(&true)), Some(true));
        assert_eq!(small_bool(&enc(&false)), Some(false));
        assert_eq!(small_bool(&codec::NULL), None);
    }
}
