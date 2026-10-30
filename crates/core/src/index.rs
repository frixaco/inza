//! The study index: what the queue, the counts, search, and load balancing
//! need of every card, kept in memory by the [`Store`](crate::Store).
//!
//! Reading every card and note record for each call cost about 0.5 s at
//! 50 000 notes. The index reads them one time, with only the columns it
//! needs, and then reads again only the records that changed.
//!
//! Changes on the store's own connection: every writer changes the local
//! view through the `l_records` and `l_card_state` tables (commits, pulled
//! events, local view rebuilds, snapshots, repairs). A change of a record's
//! fields or tags always writes its `l_records` row again
//! (`SqliteState::put_record`, and the rebuilds copy all three tables).
//! Temporary triggers on this connection write the key of each changed card
//! and note to `temp.core_dirty`, and the index reads those records again.
//! The triggers are temporary: they are not part of the database file.
//!
//! Changes on another connection (a sync worker, the CLI): temporary
//! triggers do not see them, but SQLite's `data_version` changes when
//! another connection commits. The index then reads everything again.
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

/// Creates the change triggers on a connection.
pub(crate) fn install(conn: &Connection) -> Result<()> {
    let (n, c) = (NOTE, CARD);
    conn.execute_batch(&format!(
        "
CREATE TEMP TABLE IF NOT EXISTS core_dirty(
  rtype INTEGER NOT NULL, id BLOB NOT NULL, PRIMARY KEY(rtype, id)) WITHOUT ROWID;
CREATE TEMP TRIGGER IF NOT EXISTS core_dirty_rec_ins AFTER INSERT ON main.l_records
  WHEN new.rtype IN ({n}, {c}) BEGIN INSERT OR IGNORE INTO core_dirty VALUES (new.rtype, new.id); END;
CREATE TEMP TRIGGER IF NOT EXISTS core_dirty_rec_upd AFTER UPDATE ON main.l_records
  WHEN new.rtype IN ({n}, {c}) BEGIN INSERT OR IGNORE INTO core_dirty VALUES (new.rtype, new.id); END;
CREATE TEMP TRIGGER IF NOT EXISTS core_dirty_rec_del AFTER DELETE ON main.l_records
  WHEN old.rtype IN ({n}, {c}) BEGIN INSERT OR IGNORE INTO core_dirty VALUES (old.rtype, old.id); END;
CREATE TEMP TRIGGER IF NOT EXISTS core_dirty_state_ins AFTER INSERT ON main.l_card_state
  BEGIN INSERT OR IGNORE INTO core_dirty VALUES ({c}, new.card); END;
CREATE TEMP TRIGGER IF NOT EXISTS core_dirty_state_upd AFTER UPDATE ON main.l_card_state
  BEGIN INSERT OR IGNORE INTO core_dirty VALUES ({c}, new.card); END;
CREATE TEMP TRIGGER IF NOT EXISTS core_dirty_state_del AFTER DELETE ON main.l_card_state
  BEGIN INSERT OR IGNORE INTO core_dirty VALUES ({c}, old.card); END;
"
    ))?;
    Ok(())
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
    /// Keys read inside a transaction. A rollback takes back their rows
    /// and their `core_dirty` rows, so they are read again after it.
    in_transaction: Vec<(u16, Vec<u8>)>,
    /// Loaded inside a transaction: loaded again after it.
    loaded_in_transaction: bool,
    /// SQLite's `data_version` at the load: it changes when another
    /// connection commits.
    data_version: i64,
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

    /// Reads the whole index.
    pub fn load(c: &Connection) -> Result<StudyIndex> {
        let mut ix = StudyIndex {
            loaded_in_transaction: !c.is_autocommit(),
            data_version: data_version(c)?,
            ..StudyIndex::default()
        };
        if c.is_autocommit() {
            c.prepare_cached("DELETE FROM temp.core_dirty")?
                .execute([])?;
        }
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
        // Three scans in key order, merged by card ID: one SQL join seeks
        // three times per card and took twice as long.
        let mut cards: Vec<(String, Status, CardColumns)> = Vec::new();
        let mut st = c.prepare("SELECT id, status FROM l_records WHERE rtype=?1 ORDER BY id")?;
        let mut rows = st.query(params![CARD])?;
        while let Some(r) = rows.next()? {
            if let Some(status) = Status::from_u8(r.get(1)?).filter(|s| *s != Status::Deleted) {
                cards.push((id_string(blob(r, 0)?), status, CardColumns::default()));
            }
        }
        // `+field`: a filter in the scan. As a key term, SQLite seeks each
        // card's fields.
        let mut st = c.prepare(
            "SELECT id, field, value FROM l_fields WHERE rtype=?1 AND +field IN (?2, ?3, ?4) ORDER BY id",
        )?;
        let mut rows = st.query(params![CARD, cf::SUSPENDED, cf::BURIED_UNTIL, cf::POSITION])?;
        let mut at = 0;
        while let Some(r) = rows.next()? {
            if let Some(i) = seek(&cards, &mut at, blob(r, 0)?) {
                cards[i].2.field(r.get(1)?, blob(r, 2)?);
            }
        }
        let mut st = c.prepare(
            "SELECT card, schedule FROM l_card_state WHERE schedule IS NOT NULL ORDER BY card",
        )?;
        let mut rows = st.query([])?;
        let mut at = 0;
        while let Some(r) = rows.next()? {
            if let Some(i) = seek(&cards, &mut at, blob(r, 0)?) {
                cards[i].2.schedule = codec::decode_schedule(blob(r, 1)?).ok();
            }
        }
        for (id, status, cols) in cards {
            if let Some(card) = ix.card(id, status, cols) {
                ix.cards.insert(card.queue.card_id.clone(), card);
            }
        }
        Ok(ix)
    }

    /// Reads again the records that changed since the last call. Returns
    /// false when the index must be loaded again: another connection
    /// committed, or so many records changed that a full
    /// [`StudyIndex::load`] is cheaper.
    pub fn refresh(&mut self, c: &Connection) -> Result<bool> {
        if self.loaded_in_transaction && c.is_autocommit() {
            return Ok(false);
        }
        if data_version(c)? != self.data_version {
            return Ok(false);
        }
        let mut dirty: Vec<(u16, Vec<u8>)> = {
            let mut st = c.prepare_cached("SELECT rtype, id FROM temp.core_dirty")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        if c.is_autocommit() {
            if !dirty.is_empty() {
                c.prepare_cached("DELETE FROM temp.core_dirty")?
                    .execute([])?;
            }
            dirty.append(&mut self.in_transaction);
        } else {
            self.in_transaction.extend(dirty.iter().cloned());
        }
        if dirty.is_empty() {
            return Ok(true);
        }
        if dirty.len() > 2_000 + self.cards.len() / 8 {
            return Ok(false);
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
        let status: Option<Status> = c
            .prepare_cached("SELECT status FROM l_records WHERE rtype=?1 AND id=?2")?
            .query_row(params![CARD, id], |r| r.get(0))
            .optional()?
            .and_then(Status::from_u8)
            .filter(|s| *s != Status::Deleted);
        let key = id_string(id);
        let Some(status) = status else {
            self.cards.remove(key.as_str());
            return Ok(());
        };
        let mut cols = CardColumns::default();
        let mut st = c.prepare_cached(
            "SELECT field, value FROM l_fields WHERE rtype=?1 AND id=?2 AND field IN (?3, ?4, ?5)",
        )?;
        let mut rows = st.query(params![
            CARD,
            id,
            cf::SUSPENDED,
            cf::BURIED_UNTIL,
            cf::POSITION
        ])?;
        while let Some(r) = rows.next()? {
            cols.field(r.get(0)?, blob(r, 1)?);
        }
        cols.schedule = c
            .prepare_cached("SELECT schedule FROM l_card_state WHERE card=?1")?
            .query_row(params![id], |r| r.get::<_, Option<Vec<u8>>>(0))
            .optional()?
            .flatten()
            .and_then(|b| codec::decode_schedule(&b).ok());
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
    /// One card field, read as [`crate::model::CardRecordView`] reads it: a
    /// value of the wrong type is the default.
    fn field(&mut self, f: u32, v: &[u8]) {
        match f {
            cf::SUSPENDED => self.suspended = small_bool(v).unwrap_or(false),
            cf::BURIED_UNTIL => {
                self.buried_until = small_int(v).and_then(|i| i32::try_from(i).ok());
            }
            cf::POSITION => {
                self.position = small_int(v)
                    .and_then(|i| u32::try_from(i).ok())
                    .unwrap_or(0);
            }
            _ => {}
        }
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

fn data_version(c: &Connection) -> Result<i64> {
    Ok(c.prepare_cached("PRAGMA data_version")?
        .query_row([], |r| r.get(0))?)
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
        _ => codec::dec(v).ok(),
    }
}

/// A CBOR integer (major types 0 and 1), else the slow decoder.
fn small_int(v: &[u8]) -> Option<i64> {
    let (&head, rest) = v.split_first()?;
    let (major, info) = (head >> 5, head & 0x1f);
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

    #[test]
    fn card_id_parts() {
        assert_eq!(id_parts("d/x:n1:"), Some((6, 3)));
        assert_eq!(id_parts("d:n:c1"), Some((3, 1)));
        assert_eq!(id_parts("d:n"), None);
    }
}
