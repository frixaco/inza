//! The account store: a sync [`Device`] with the core hooks, plus the core's
//! own tables (media blobs, undo log) in the same SQLite database.

use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use inza_sync::device::{Device, DeviceConfig, Env, SyncReport, Transport};
use inza_sync::event::Body;
use inza_sync::record::{CardEvent, CardEventKind, CardState, Record};
use inza_sync::types::{EventId, RecordId, RecordKey, RecordType, Status};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::codec;
use crate::error::{Error, Result, not_found};
use crate::hooks::core_hooks;
use crate::index::StudyIndex;
use crate::model::{
    self, CardRecordView, DeckView, NoteView, PresetView, Reader, UserSettingsView,
};
use crate::schema::{self, CARD, DECK, NOTE, PRESET, USER};

/// Media status codes in the sync crate's `media_local` table: the blob is
/// on this device.
pub const MEDIA_PRESENT: u8 = 1;
/// The blob is on this device and on the server (uploaded, or downloaded
/// from it; [`crate::media`]).
pub const MEDIA_UPLOADED: u8 = 3;
/// The undo log keeps this many operations.
pub const UNDO_LIMIT: i64 = 200;

/// One account replica on a device.
pub struct Store {
    pub(crate) device: Device,
    /// The study index, read on first use ([`crate::index`]).
    index: RefCell<Option<StudyIndex>>,
    /// Full loads of the study index (tests).
    index_loads: Cell<u32>,
    /// In a transaction of [`Store::atomically`]: the connection's
    /// `total_changes` when it began.
    tx_start: Cell<Option<u64>>,
    /// This connection's own changes, for [`Store::undo_own`].
    own: Own,
}

/// What [`Store::undo_own`] needs to know about this connection's changes.
/// Every process (an app window, a CLI run) opens its own `Store`, so this
/// tells its changes from those of another process on the same database.
#[derive(Clone, Debug, Default)]
struct Own {
    /// The device ID and next `device_seq` after this connection's last
    /// commit, and [`crate::index::foreign_changes`] then. When the
    /// database has others, another connection committed since, or a sync
    /// applied another device's change.
    mark: Option<(inza_sync::types::DeviceId, u64, i64)>,
    /// The `core_undo` rows that this connection wrote.
    rows: Vec<i64>,
}

/// All live (and archived, and deleted) records of one type, read in bulk.
pub(crate) type Records = BTreeMap<RecordId, Record>;

/// A live review: `(card, time, grade, state before, state after)`.
pub(crate) type ReviewRow = (RecordId, i64, u8, Vec<u8>, Vec<u8>);

impl Store {
    /// Opens (or creates) the store in a database connection.
    pub fn open(conn: Connection, env: Box<dyn Env>) -> Result<Store> {
        // Statement journals and savepoint journals in memory: in a file,
        // writing them took three quarters of an import. A larger page
        // cache keeps a large commit from spilling pages to the file in
        // the middle of the transaction.
        conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA cache_size = -16384;")?;
        // Every query of the store and the sync device is cached; the
        // default cache (16) is smaller than the set of queries one study
        // step runs, so each call prepared most of them again.
        conn.set_prepared_statement_cache_capacity(256);
        // `core_undo` IDs only order the operations, so they need no
        // AUTOINCREMENT, which writes `sqlite_sequence` on each operation.
        // A database from before that gets the table again.
        let autoincrement: bool = conn.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='core_undo' AND sql LIKE '%AUTOINCREMENT%'",
            [],
            |r| r.get(0),
        )?;
        // `foreign_n`: the foreign change count when the row was written
        // (`index::foreign_changes`); NULL in older rows.
        let undo = "CREATE TABLE IF NOT EXISTS core_undo(
  id INTEGER PRIMARY KEY, label TEXT NOT NULL, ops BLOB NOT NULL, time INTEGER NOT NULL,
  foreign_n INTEGER);";
        if autoincrement {
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; ALTER TABLE core_undo RENAME TO core_undo_old; {undo}
INSERT INTO core_undo(id, label, ops, time) SELECT id, label, ops, time FROM core_undo_old;
DROP TABLE core_undo_old; COMMIT;"
            ))?;
        }
        // `core_media` has rowids: a blob is written and read in chunks
        // (incremental blob I/O, which needs a rowid), so a large file is
        // never whole in memory. A database from before has a WITHOUT
        // ROWID table; it gets the table again, once.
        let media = "CREATE TABLE IF NOT EXISTS core_media(sha256 BLOB PRIMARY KEY NOT NULL, bytes BLOB NOT NULL);";
        let without_rowid = |c: &Connection| -> rusqlite::Result<bool> {
            c.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name='core_media' AND sql LIKE '%WITHOUT ROWID%'",
                [],
                |r| r.get(0),
            )
        };
        if without_rowid(&conn)? {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            // Another process may have moved it while this one waited.
            let moved = without_rowid(&conn)
                .map_err(Error::from)
                .and_then(|old| {
                    if old {
                        move_media(&conn, media)
                    } else {
                        Ok(())
                    }
                })
                .and_then(|()| Ok(conn.execute_batch("COMMIT")?));
            if let Err(e) = moved {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        conn.execute_batch(&format!("{media} {undo}"))?;
        let has_foreign_n = |c: &Connection| -> rusqlite::Result<bool> {
            c.query_row(
                "SELECT count(*) FROM pragma_table_info('core_undo') WHERE name='foreign_n'",
                [],
                |r| r.get(0),
            )
        };
        if !has_foreign_n(&conn)? {
            // Another process may add it while this one waits.
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let added = has_foreign_n(&conn).and_then(|has| {
                if !has {
                    conn.execute_batch("ALTER TABLE core_undo ADD COLUMN foreign_n INTEGER")?;
                }
                conn.execute_batch("COMMIT")
            });
            if let Err(e) = added {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e.into());
            }
        }
        let cfg = DeviceConfig {
            check_commits: true,
            ..DeviceConfig::default()
        };
        let device = Device::open(conn, core_hooks(), cfg, env)?;
        crate::index::install(device.connection())?;
        Ok(Store {
            device,
            index: RefCell::new(None),
            index_loads: Cell::new(0),
            tx_start: Cell::new(None),
            own: Own::default(),
        })
    }

    /// An in-memory store (tests, previews).
    pub fn open_in_memory(env: Box<dyn Env>) -> Result<Store> {
        Store::open(Connection::open_in_memory()?, env)
    }

    /// Opens a database file with the operating system's clock and entropy.
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    pub fn open_path(path: impl AsRef<std::path::Path>) -> Result<Store> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Store::open(conn, Box::new(inza_sync::device::SystemEnv::default()))
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn device_mut(&mut self) -> &mut Device {
        &mut self.device
    }

    pub(crate) fn now(&mut self) -> i64 {
        self.device.env_mut().now_ms()
    }

    pub(crate) fn random_hex(&mut self, bytes: usize) -> String {
        let mut s = String::new();
        while s.len() < bytes * 2 {
            s.push_str(&format!("{:016x}", self.device.env_mut().random_u64()));
        }
        s.truncate(bytes * 2);
        s
    }

    /// Runs `f` in one SQLite transaction: its commits and its writes to
    /// the core tables (media, undo log) all land, or none does.
    ///
    /// The error is the first one. SQLite rolls back by itself after some
    /// errors (a full disk, an I/O error), so the rollback here is only for
    /// a transaction that is still open, and its own error never hides the
    /// cause.
    ///
    /// It takes the write lock before `f` reads anything, so an operation
    /// that reads the store and then writes what it computed sees every
    /// commit of other connections (another process, a sync worker)
    /// before its reads, and none between its reads and its commit. Inside
    /// a transaction it only runs `f`; the outer call commits or rolls
    /// back.
    pub(crate) fn atomically<T>(&mut self, f: impl FnOnce(&mut Store) -> Result<T>) -> Result<T> {
        if !self.device.connection().is_autocommit() {
            return f(self);
        }
        self.device.connection().execute_batch("BEGIN IMMEDIATE")?;
        self.tx_start
            .set(Some(self.device.connection().total_changes()));
        let own = self.own.clone();
        let result = f(self).and_then(|v| {
            self.device.connection().execute_batch("COMMIT")?;
            Ok(v)
        });
        self.tx_start.set(None);
        if result.is_err() {
            self.own = own;
        }
        let c = self.device.connection();
        if result.is_err() && !c.is_autocommit() {
            let _ = c.execute_batch("ROLLBACK");
        }
        result
    }

    /// Runs the reads of `f` in one read transaction, so that they see one
    /// state and SQLite takes its file locks once, not for each query
    /// (with many queries, the locks took most of the time). Inside a
    /// transaction it only runs `f`.
    pub(crate) fn reading<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let c = self.device.connection();
        if !c.is_autocommit() {
            return f();
        }
        c.execute_batch("BEGIN")?;
        let result = f();
        // A read transaction has nothing to keep: end it either way.
        c.execute_batch("COMMIT")?;
        result
    }

    /// Commits local changes in one SQLite transaction (§5.4). With `group`,
    /// they form one sync group (§5.3).
    pub(crate) fn commit(&mut self, bodies: Vec<Body>, group: bool) -> Result<Vec<EventId>> {
        if bodies.is_empty() {
            return Ok(Vec::new());
        }
        let group = group && bodies.len() > 1;
        let ids = self.device.commit(bodies, group)?;
        if let (Some(first), Some(last)) = (ids.first(), ids.last()) {
            // Another connection committed, or a sync applied another
            // device's change, since this one's last commit: its earlier
            // changes can no longer be undone as its own.
            let foreign = crate::index::foreign_changes(self.device.connection())?;
            if self.own.mark != Some((first.device, first.seq, foreign)) {
                self.own.rows.clear();
            }
            self.own.mark = Some((last.device, last.seq + 1, foreign));
        }
        Ok(ids)
    }

    /// Syncs with the server until up to date (§8.5).
    pub fn sync(&mut self, t: &mut dyn Transport) -> Result<SyncReport> {
        Ok(self.device.sync(t)?)
    }

    // ---- reads ----

    /// The study index, up to date with the local view.
    pub(crate) fn index(&self) -> Result<Ref<'_, StudyIndex>> {
        {
            let c = self.device.connection();
            let mut ix = self.index.borrow_mut();
            let fresh = match ix.as_mut() {
                Some(i) => i.refresh(c)?,
                None => false,
            };
            if !fresh {
                *ix = None;
                let mut loaded = StudyIndex::load(c)?;
                // A transaction that has written nothing yet reads the
                // committed state: the index stays valid after it, also
                // when it rolls back. (An operation that reads the index
                // before its commit, such as an answer, would else load
                // it twice on a cold open.)
                if !c.is_autocommit() && self.tx_start.get() == Some(c.total_changes()) {
                    loaded.loaded_committed();
                }
                *ix = Some(loaded);
                self.index_loads.set(self.index_loads.get() + 1);
            }
        }
        Ok(Ref::map(self.index.borrow(), |i| {
            i.as_ref().expect("the index was loaded")
        }))
    }

    /// How many times the study index was read in full (tests: a change
    /// reads again only what changed).
    #[doc(hidden)]
    pub fn study_index_loads(&self) -> u32 {
        self.index_loads.get()
    }

    /// Checks that the study index and the queue table agree with the
    /// records (tests).
    #[doc(hidden)]
    pub fn check_study_index(&self) -> Result<Option<String>> {
        if let Some(d) = crate::index::check_queue(self.device.connection())? {
            return Ok(Some(d));
        }
        let ix = self.index()?;
        Ok(ix.diff(&StudyIndex::load(self.device.connection())?))
    }

    pub(crate) fn record(&self, key: &RecordKey) -> Result<Option<Record>> {
        Ok(self.device.record(key)?)
    }

    /// All records of one type from the local view, with real versions.
    pub(crate) fn records(&self, rtype: RecordType) -> Result<Records> {
        Ok(self.device.records(rtype)?)
    }

    /// Live reviews at or after `from_ms`: `(card, time, grade, state before,
    /// state after)`.
    pub(crate) fn reviews_since(&self, from_ms: i64) -> Result<Vec<ReviewRow>> {
        let mut st = self.device.connection().prepare_cached(
            "SELECT card, time, grade, state_before, state FROM l_card_events WHERE live=1 AND kind=0 AND time>=?1 ORDER BY time",
        )?;
        let rows = st.query_map(params![from_ms], |r| {
            Ok((
                RecordId(r.get(0)?),
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn card_events(&self, card: &RecordId) -> Result<Vec<CardEvent>> {
        Ok(self.device.card_events(card)?)
    }

    pub(crate) fn card_state(&self, card: &RecordId) -> Result<Option<CardState>> {
        Ok(self.device.card_state(card)?)
    }

    /// A deck, live or archived.
    pub fn deck(&self, id: &str) -> Result<DeckView> {
        let key = schema::deck_key(id);
        match self.record(&key)? {
            Some(r) if r.status != Status::Deleted => Ok(DeckView::from_record(&key.id, &r)),
            _ => Err(not_found(format!("deck {id}"))),
        }
    }

    /// Every deck that is not deleted, by title.
    pub fn decks(&self) -> Result<Vec<DeckView>> {
        let mut v: Vec<DeckView> = self
            .records(DECK)?
            .iter()
            .filter(|(_, r)| r.status != Status::Deleted)
            .map(|(id, r)| DeckView::from_record(id, r))
            .collect();
        v.sort_by(|a, b| (a.title.to_lowercase(), &a.id).cmp(&(b.title.to_lowercase(), &b.id)));
        Ok(v)
    }

    /// A note by its key `<deck>:<note>` (any status).
    pub fn note(&self, key: &str) -> Result<NoteView> {
        let k = RecordKey::new(NOTE, key);
        let r = self
            .record(&k)?
            .ok_or_else(|| not_found(format!("note {key}")))?;
        NoteView::from_record(&k.id, &r)
    }

    /// A card record by card ID (any status).
    pub fn card(&self, id: &str) -> Result<CardRecordView> {
        let k = RecordKey::new(CARD, id);
        let r = self
            .record(&k)?
            .ok_or_else(|| not_found(format!("card {id}")))?;
        Ok(CardRecordView::from_record(&k.id, &r))
    }

    /// The cards of a note, in card order (variant order of the note).
    pub fn note_cards(&self, note_key: &str) -> Result<Vec<CardRecordView>> {
        let n = self.note(note_key)?;
        let mut out = Vec::new();
        for v in n.note.variant_ids() {
            if let Ok(c) = self.card(&schema::card_id(&n.deck_id, &n.note_id, &v)) {
                out.push(c);
            }
        }
        Ok(out)
    }

    pub fn user_settings(&self) -> Result<UserSettingsView> {
        let rec = self.record(&RecordKey::new(USER, schema::USER_ID))?;
        Ok(UserSettingsView::read(&Reader::new(&rec.as_ref())))
    }

    pub fn preset(&self, id: &str) -> Result<PresetView> {
        let rec = self.record(&RecordKey::new(PRESET, id))?;
        Ok(PresetView::read(
            id,
            &Reader::new(&rec.as_ref()),
            self.fsrs_params(id)?,
        ))
    }

    /// The preset of a deck.
    pub fn deck_preset(&self, deck: &str) -> Result<PresetView> {
        let d = self.deck(deck)?;
        self.preset(&d.preset)
    }

    /// The FSRS parameters stored for a preset (empty: fsrs-rs defaults).
    pub fn fsrs_params(&self, preset: &str) -> Result<Vec<f32>> {
        let key = RecordKey::new(inza_sync::types::FSRS_PARAMS_TYPE, preset);
        Ok(match self.record(&key)? {
            Some(r) => r
                .value(0)
                .and_then(|v| codec::dec::<Vec<f32>>(v).ok())
                .unwrap_or_default(),
            None => Vec::new(),
        })
    }

    // ---- writes with bases from the local view ----

    pub(crate) fn edit_body(
        &self,
        key: &RecordKey,
        changes: Vec<(u32, Vec<u8>)>,
    ) -> Result<Option<Body>> {
        if changes.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.device.edit_body(key, changes)?))
    }

    // ---- media (§10, local blobs) ----

    /// Stores a blob and returns its ID (SHA-256, lowercase hex).
    pub fn put_media(&mut self, bytes: &[u8]) -> Result<String> {
        self.atomically(|s| s.store_blob(bytes, MEDIA_PRESENT))
    }

    /// Writes a blob and its `media_local` status; the caller holds the
    /// transaction.
    pub(crate) fn store_blob(&mut self, bytes: &[u8], status: u8) -> Result<String> {
        let sha = inza_sync::types::sha256(bytes);
        self.device.connection().execute(
            "INSERT OR IGNORE INTO core_media(sha256, bytes) VALUES (?1, ?2)",
            params![sha.to_vec(), bytes],
        )?;
        // Never downgrade: a blob known to be on the server stays so.
        if self
            .device
            .media(&sha)?
            .is_none_or(|(have, _)| have < status)
        {
            self.device.set_media(&sha, status)?;
        }
        Ok(codec::hex(&sha))
    }

    /// Writes a blob of `size` bytes whose SHA-256 is `sha256`, streamed
    /// in chunks by `write`, and its `media_local` status; nothing is read
    /// when the blob is here already. The caller holds the transaction and
    /// rolls it back when `write` fails (the bytes are then not the ones
    /// with this hash).
    pub(crate) fn store_blob_from(
        &mut self,
        sha256: &str,
        size: u64,
        status: u8,
        write: impl FnOnce(&mut dyn FnMut(&[u8]) -> std::io::Result<()>) -> Result<()>,
    ) -> Result<()> {
        let sha = codec::unhex(sha256)
            .ok_or_else(|| Error::Invalid(format!("`{sha256}` is not a SHA-256")))?;
        if !self.has_media(sha256)? {
            insert_blob(self.device.connection(), &sha, size, write)?;
        }
        if self
            .device
            .media(&sha)?
            .is_none_or(|(have, _)| have < status)
        {
            self.device.set_media(&sha, status)?;
        }
        Ok(())
    }

    /// Stores an asset of a prepared import, streamed from its source and
    /// checked against its hash; the caller holds the transaction.
    pub(crate) fn store_asset(
        &mut self,
        path: &str,
        a: &crate::import::PreparedAsset,
    ) -> Result<()> {
        let Some(source) = &a.source else {
            return Err(Error::Invalid(format!("asset `{path}` has no bytes")));
        };
        let asset = inza_deck::PackageAsset {
            info: inza_deck::AssetInfo {
                size: a.size,
                sha256: a.sha256.clone(),
                image: None,
            },
            source: source.clone(),
        };
        self.store_blob_from(&a.sha256, a.size, MEDIA_PRESENT, |sink| {
            asset
                .copy_to(sink)
                .map_err(|e| Error::Invalid(format!("asset `{path}` cannot be read: {e}")))
        })
    }

    /// Writes the bytes of a blob to `out`, in chunks; `false` when this
    /// device does not have it.
    pub fn read_media(&self, sha256: &str, out: &mut dyn std::io::Write) -> Result<bool> {
        let Some(h) = codec::unhex(sha256) else {
            return Ok(false);
        };
        let c = self.device.connection();
        let row: Option<i64> = c
            .query_row(
                "SELECT rowid FROM core_media WHERE sha256=?1",
                params![h.to_vec()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(row) = row else {
            return Ok(false);
        };
        let mut blob = c.blob_open(rusqlite::MAIN_DB, "core_media", "bytes", row, true)?;
        std::io::copy(&mut blob, out).map_err(Error::Io)?;
        Ok(true)
    }

    /// The size of a local blob.
    pub(crate) fn media_size(&self, sha: &[u8]) -> Result<Option<u64>> {
        Ok(self
            .device
            .connection()
            .query_row(
                "SELECT length(bytes) FROM core_media WHERE sha256=?1",
                params![sha],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|n| n as u64))
    }

    /// Bytes `lo..hi` of a local blob (a part of an upload), read without
    /// the rest of it.
    pub(crate) fn media_range(&self, sha: &[u8], lo: u64, hi: u64) -> Result<Option<Vec<u8>>> {
        let c = self.device.connection();
        let row: Option<i64> = c
            .query_row(
                "SELECT rowid FROM core_media WHERE sha256=?1",
                params![sha],
                |r| r.get(0),
            )
            .optional()?;
        let Some(row) = row else {
            return Ok(None);
        };
        let blob = c.blob_open(rusqlite::MAIN_DB, "core_media", "bytes", row, true)?;
        let hi = hi.min(blob.len() as u64);
        let mut buf = vec![0; hi.saturating_sub(lo) as usize];
        blob.read_at_exact(&mut buf, lo as usize)?;
        Ok(Some(buf))
    }

    /// The bytes of a blob, if this device has them.
    pub fn get_media(&self, sha256: &str) -> Result<Option<Vec<u8>>> {
        let Some(h) = codec::unhex(sha256) else {
            return Ok(None);
        };
        Ok(self
            .device
            .connection()
            .query_row(
                "SELECT bytes FROM core_media WHERE sha256=?1",
                params![h.to_vec()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn has_media(&self, sha256: &str) -> Result<bool> {
        let Some(h) = codec::unhex(sha256) else {
            return Ok(false);
        };
        Ok(self
            .device
            .connection()
            .query_row(
                "SELECT 1 FROM core_media WHERE sha256=?1",
                params![h.to_vec()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// The blob of an asset path in a deck: the first live note that names
    /// the path.
    pub fn asset_blob(&self, deck: &str, path: &str) -> Result<Option<model::AssetRef>> {
        for (id, r) in self.records(NOTE)? {
            if schema::parse_note_id(&id).is_some_and(|(d, _)| d == deck)
                && let Some(a) = model::decode_assets(r.value(schema::note::ASSETS)).remove(path)
            {
                return Ok(Some(a));
            }
        }
        Ok(None)
    }

    /// Blob IDs that live notes reference and this device does not have
    /// (to download on demand, §10).
    pub fn missing_media(&self) -> Result<Vec<String>> {
        // Only the `assets` field of each note: reading whole records took
        // most of `inza status`.
        let c = self.device.connection();
        let mut st = c.prepare_cached(
            "SELECT f.value FROM l_fields f JOIN l_records r ON r.rtype=f.rtype AND r.id=f.id
             WHERE f.rtype=?1 AND f.field=?2 AND r.status<>?3",
        )?;
        let rows = st.query_map(
            params![NOTE, schema::note::ASSETS, Status::Deleted as u8],
            |r| r.get::<_, Vec<u8>>(0),
        )?;
        let mut want = BTreeSet::new();
        for v in rows {
            want.extend(
                model::decode_assets(Some(&v?))
                    .into_values()
                    .map(|a| a.sha256),
            );
        }
        let mut local = c.prepare_cached("SELECT 1 FROM core_media WHERE sha256=?1")?;
        let mut out = Vec::new();
        for s in want {
            let have = match codec::unhex(&s) {
                Some(h) => local.exists(params![h.to_vec()])?,
                None => false,
            };
            if !have {
                out.push(s);
            }
        }
        Ok(out)
    }

    // ---- derived card data ----

    /// The FSRS memory state of a card with its preset's parameters (§7):
    /// a replay of its live reviews since the last reset. With the default
    /// parameters this is the replay hook's stored result.
    pub fn memory_state(
        &self,
        card_id: &str,
        params: &[f32],
    ) -> Result<Option<inza_sched::MemoryState>> {
        let id = RecordId::from(card_id);
        let state = self.card_state(&id)?;
        if params.is_empty()
            && let Some(m) = state
                .as_ref()
                .and_then(|s| s.memory.as_deref())
                .and_then(codec::decode_memory)
        {
            return Ok(Some(m));
        }
        let mut events: Vec<CardEvent> = self
            .card_events(&id)?
            .into_iter()
            .filter(|e| e.live)
            .collect();
        events.sort_by_key(|e| e.order_key());
        let start = events
            .iter()
            .rposition(|e| matches!(e.kind, CardEventKind::Schedule(op) if op.resets_memory()))
            .map_or(0, |i| i + 1);
        let reviews = crate::hooks::sched_reviews(
            events[start..]
                .iter()
                .filter(|e| e.kind == CardEventKind::Review)
                .map(|e| (e.grade, e.state.as_slice(), e.time)),
        );
        let replayed = inza_sched::replay_memory(&reviews, params)?;
        Ok(replayed.or_else(|| {
            state
                .and_then(|s| s.schedule)
                .and_then(|b| codec::decode_schedule(&b).ok())
                .and_then(|s| s.memory)
        }))
    }

    /// The current schedule of a card: the stored state of its winning
    /// event (§7), else new at its position.
    pub(crate) fn schedule_of(
        &self,
        card: &CardRecordView,
        state: Option<&CardState>,
    ) -> inza_sched::Schedule {
        state
            .and_then(|s| s.schedule.as_deref())
            .and_then(|b| codec::decode_schedule(b).ok())
            .unwrap_or_else(|| inza_sched::Schedule::new(card.position))
    }

    // ---- undo log ----

    pub(crate) fn push_undo(&mut self, label: &str, ops: &[UndoOp]) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        let now = self.now();
        let c = self.device.connection();
        c.execute(
            "INSERT INTO core_undo(label, ops, time, foreign_n) VALUES (?1, ?2, ?3, ?4)",
            params![
                label,
                codec::enc(ops),
                now,
                crate::index::foreign_changes(c)?
            ],
        )?;
        // The new row has the highest ID, so the rows the log keeps are
        // those above `row - UNDO_LIMIT`.
        let row = c.last_insert_rowid();
        c.execute(
            "DELETE FROM core_undo WHERE id <= ?1",
            params![row - UNDO_LIMIT],
        )?;
        self.own.rows.retain(|r| *r > row - UNDO_LIMIT);
        self.own.rows.push(row);
        Ok(())
    }

    /// Records that the operation `label` cannot be undone; the caller
    /// holds the transaction.
    pub(crate) fn push_undo_stop(&mut self, label: &str) -> Result<()> {
        self.push_undo(label, &[UndoOp::Stop])
    }

    /// The label of the operation that [`Store::undo`] would undo; `None`
    /// also when the newest operation cannot be undone, or a sync of
    /// another device's change came after it.
    pub fn undo_label(&self) -> Result<Option<String>> {
        Ok(match self.undo_top()? {
            Some(t) if !t.synced && !is_stop(&t.ops)? => Some(t.label),
            _ => None,
        })
    }

    /// The newest `core_undo` row.
    fn undo_top(&self) -> Result<Option<UndoTop>> {
        let c = self.device.connection();
        let top: Option<(i64, String, Vec<u8>, Option<i64>)> = c
            .query_row(
                "SELECT id, label, ops, foreign_n FROM core_undo ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let foreign = crate::index::foreign_changes(c)?;
        Ok(top.map(|(id, label, ops, n)| UndoTop {
            id,
            label,
            ops,
            synced: n.is_some_and(|n| n != foreign),
        }))
    }

    /// Commits `bodies` and records how to undo them, in one transaction.
    pub(crate) fn commit_undoable(
        &mut self,
        label: &str,
        bodies: Vec<Body>,
        group: bool,
    ) -> Result<Vec<EventId>> {
        self.atomically(|s| s.commit_and_log_undo(label, bodies, group))
    }

    fn commit_and_log_undo(
        &mut self,
        label: &str,
        bodies: Vec<Body>,
        group: bool,
    ) -> Result<Vec<EventId>> {
        let mut keys = BTreeSet::new();
        for b in &bodies {
            if let Some(k) = body_key(b) {
                keys.insert(k);
            }
        }
        let mut before = BTreeMap::new();
        for k in &keys {
            before.insert(k.clone(), self.record(k)?);
        }
        let mut sched_before = BTreeMap::new();
        for b in &bodies {
            if let Body::ScheduleSet { card, .. } = b {
                let st = self.card_state(card)?;
                sched_before.insert(card.clone(), st.and_then(|s| s.schedule));
            }
        }
        let card_ids: Vec<Option<RecordId>> = bodies
            .iter()
            .map(|b| match b {
                Body::Review { card, .. } => Some(card.clone()),
                _ => None,
            })
            .collect();
        let ids = self.commit(bodies, group)?;
        let mut ops = Vec::new();
        for (id, card) in ids.iter().zip(&card_ids) {
            if card.is_some() {
                ops.push(UndoOp::Review {
                    device: id.device.0.to_vec(),
                    seq: id.seq,
                });
            }
        }
        for (card, sched) in sched_before {
            let pos = self
                .record(&RecordKey {
                    rtype: CARD,
                    id: card.clone(),
                })?
                .map(|r| CardRecordView::from_record(&card, &r).position)
                .unwrap_or(0);
            let state =
                sched.unwrap_or_else(|| codec::encode_schedule(&inza_sched::Schedule::new(pos)));
            ops.push(UndoOp::Schedule {
                card: card.0,
                state,
            });
        }
        for (k, b) in before {
            let after = self.record(&k)?;
            if let Some(op) = inverse(&k, b.as_ref(), after.as_ref()) {
                ops.push(op);
            }
        }
        self.push_undo(label, &ops)?;
        Ok(ids)
    }

    /// Undoes the last undoable operation of the database and returns its
    /// label, whatever connection made it (another app window, a CLI run).
    /// When a sync of another device's change came after it, nothing
    /// changes and the error is [`Error::UndoBlocked`].
    /// [`Store::undo_own`] takes back only this connection's own change.
    pub fn undo(&mut self) -> Result<String> {
        self.atomically(Store::undo_last)
    }

    /// Undoes this connection's last undoable operation and returns its
    /// label. When another connection (another app window, a CLI run on
    /// the same database) or a sync of another device's change changed the
    /// store after it, nothing changes and
    /// the error is [`Error::UndoBlocked`]: undo would else take back that
    /// change, or this one on top of a newer change. With nothing of this
    /// connection's to undo, the error is [`Error::NothingToUndo`].
    pub fn undo_own(&mut self) -> Result<String> {
        self.atomically(|s| {
            s.check_own_undo()?;
            s.undo_last()
        })
    }

    /// The label of the operation that [`Store::undo_own`] would undo;
    /// `None` when it would refuse.
    pub fn own_undo_label(&self) -> Result<Option<String>> {
        self.reading(|| match self.check_own_undo() {
            Ok(()) => self.undo_label(),
            Err(Error::NothingToUndo | Error::UndoBlocked) => Ok(None),
            Err(e) => Err(e),
        })
    }

    /// Whether the newest undo entry is this connection's and no other
    /// connection committed after this connection's last commit.
    fn check_own_undo(&self) -> Result<()> {
        let c = self.device.connection();
        let top: Option<i64> = c.query_row("SELECT max(id) FROM core_undo", [], |r| r.get(0))?;
        let mut mine = c.prepare_cached("SELECT 1 FROM core_undo WHERE id=?1")?;
        let mut any = false;
        for id in self.own.rows.iter().rev() {
            if mine.exists(params![id])? {
                any = true;
                break;
            }
        }
        if !any {
            return Err(Error::NothingToUndo);
        }
        let st = self.device.state()?;
        let foreign = crate::index::foreign_changes(c)?;
        let unchanged = self.own.mark == Some((st.device_id, st.next_device_seq, foreign));
        if unchanged && top.is_some_and(|t| self.own.rows.contains(&t)) {
            Ok(())
        } else {
            Err(Error::UndoBlocked)
        }
    }

    fn undo_last(&mut self) -> Result<String> {
        let Some(UndoTop {
            id,
            label,
            ops,
            synced,
        }) = self.undo_top()?
        else {
            return Err(Error::NothingToUndo);
        };
        // Undo would put the old values back over the other device's newer
        // ones (ABOUT, Sync and data).
        if synced {
            return Err(Error::UndoBlocked);
        }
        if is_stop(&ops)? {
            return Err(Error::Invalid(format!(
                "not undone: the last change ({label}) cannot be undone; change or delete what it did instead"
            )));
        }
        let ops: Vec<UndoOp> = codec::dec(&ops)?;
        let mut bodies = Vec::new();
        for op in ops {
            match op {
                UndoOp::Review { device, seq } => {
                    let d = inza_sync::types::DeviceId::from_slice(&device)
                        .ok_or_else(|| Error::Decode("undo device".into()))?;
                    bodies.push(Body::ReviewUndo {
                        review: EventId::new(d, seq),
                    });
                }
                UndoOp::Stop => {}
                UndoOp::Schedule { card, state } => bodies.push(Body::ScheduleSet {
                    card: RecordId(card),
                    op: inza_sync::event::ScheduleOp::SetDueDate,
                    state,
                }),
                UndoOp::Record {
                    rtype,
                    id,
                    fields,
                    add,
                    remove,
                    status,
                } => {
                    let key = RecordKey {
                        rtype,
                        id: RecordId(id),
                    };
                    let Some(rec) = self.record(&key)? else {
                        continue;
                    };
                    let status_body = status
                        .and_then(Status::from_u8)
                        .filter(|s| *s != rec.status)
                        .map(|s| match s {
                            Status::Live => inza_sync::builder::restore(&key, &rec),
                            Status::Archived => inza_sync::builder::archive(&key, &rec),
                            Status::Deleted => inza_sync::builder::delete(&key, &rec),
                        });
                    let live_first = matches!(status.and_then(Status::from_u8), Some(Status::Live));
                    // A delete takes its base from `rec`. An edit before it in
                    // the same commit would make that base stale (§6.3), and
                    // the edit is pointless on a deleted record.
                    if matches!(status.and_then(Status::from_u8), Some(Status::Deleted))
                        && let Some(b) = status_body.clone()
                    {
                        bodies.push(b);
                        continue;
                    }
                    if live_first && let Some(b) = status_body.clone() {
                        bodies.push(b);
                    }
                    if let Some(b) = self.edit_body(&key, fields)? {
                        bodies.push(b);
                    }
                    if !add.is_empty() || !remove.is_empty() {
                        bodies.push(Body::TagsChange {
                            key: key.clone(),
                            add,
                            remove,
                        });
                    }
                    if !live_first && let Some(b) = status_body {
                        bodies.push(b);
                    }
                }
            }
        }
        self.commit(bodies, true)?;
        self.device
            .connection()
            .execute("DELETE FROM core_undo WHERE id=?1", params![id])?;
        self.own.rows.retain(|r| *r != id);
        Ok(label)
    }
}

/// Moves the blobs of a WITHOUT ROWID `core_media` into the rowid table
/// `media` creates, in the caller's transaction.
fn move_media(conn: &Connection, media: &str) -> Result<()> {
    conn.execute_batch(&format!(
        "ALTER TABLE core_media RENAME TO core_media_old; {media}"
    ))?;
    // One blob at a time: the pages each delete frees take the next blob,
    // so the file does not grow by the size of all media.
    let keys: Vec<Vec<u8>> = conn
        .prepare("SELECT sha256 FROM core_media_old")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for k in keys {
        let bytes: Vec<u8> = conn.query_row(
            "SELECT bytes FROM core_media_old WHERE sha256=?1",
            params![k],
            |r| r.get(0),
        )?;
        insert_blob(conn, &k, bytes.len() as u64, |sink| {
            sink(&bytes).map_err(Error::Io)
        })?;
        drop(bytes);
        conn.execute("DELETE FROM core_media_old WHERE sha256=?1", params![k])?;
    }
    conn.execute_batch("DROP TABLE core_media_old")?;
    Ok(())
}

/// Inserts a new `core_media` row of `size` bytes that `write` streams
/// into it in chunks (incremental blob I/O).
fn insert_blob(
    c: &Connection,
    sha: &[u8],
    size: u64,
    write: impl FnOnce(&mut dyn FnMut(&[u8]) -> std::io::Result<()>) -> Result<()>,
) -> Result<()> {
    c.execute(
        "INSERT INTO core_media(sha256, bytes) VALUES (?1, zeroblob(?2))",
        params![sha, size as i64],
    )?;
    let mut blob = c.blob_open(
        rusqlite::MAIN_DB,
        "core_media",
        "bytes",
        c.last_insert_rowid(),
        false,
    )?;
    write(&mut |chunk| std::io::Write::write_all(&mut blob, chunk))
}

/// How to undo one part of an operation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum UndoOp {
    /// `review_undo` of an own review.
    Review { device: Vec<u8>, seq: u64 },
    /// Put back a card's schedule state.
    Schedule { card: Vec<u8>, state: Vec<u8> },
    /// An operation that cannot be undone (an import, a review history
    /// delete): undo stops here, so it never takes back an older change
    /// over it.
    Stop,
    /// Put back fields, tags, and status of a record.
    Record {
        rtype: u16,
        id: Vec<u8>,
        fields: Vec<(u32, Vec<u8>)>,
        add: Vec<String>,
        remove: Vec<String>,
        status: Option<u8>,
    },
}

/// The newest `core_undo` row, and whether a sync of another device's
/// change came after it.
struct UndoTop {
    id: i64,
    label: String,
    ops: Vec<u8>,
    synced: bool,
}

/// Whether encoded undo ops (a `core_undo` row) are a stop: an operation
/// that cannot be undone, such as an import.
pub fn is_stop(ops: &[u8]) -> Result<bool> {
    Ok(matches!(
        codec::dec::<Vec<UndoOp>>(ops)?.as_slice(),
        [UndoOp::Stop]
    ))
}

fn body_key(b: &Body) -> Option<RecordKey> {
    match b {
        Body::RecordCreate { key, .. }
        | Body::RecordEdit { key, .. }
        | Body::RecordDelete { key, .. }
        | Body::RecordArchive { key, .. }
        | Body::RecordRestore { key, .. }
        | Body::TagsChange { key, .. } => Some(key.clone()),
        _ => None,
    }
}

fn inverse(key: &RecordKey, before: Option<&Record>, after: Option<&Record>) -> Option<UndoOp> {
    let after = after?;
    let Some(before) = before else {
        // Created: undo deletes it.
        return Some(UndoOp::Record {
            rtype: key.rtype,
            id: key.id.0.clone(),
            fields: Vec::new(),
            add: Vec::new(),
            remove: Vec::new(),
            status: Some(Status::Deleted as u8),
        });
    };
    let mut fields = Vec::new();
    for (f, v) in &after.fields {
        match before.fields.get(f) {
            Some(b) if b.value == v.value => {}
            Some(b) => fields.push((*f, b.value.clone())),
            None => fields.push((*f, model::cleared(&v.value, *f))),
        }
    }
    let add: Vec<String> = before.tags.difference(&after.tags).cloned().collect();
    let remove: Vec<String> = after.tags.difference(&before.tags).cloned().collect();
    let status = (before.status != after.status).then_some(before.status as u8);
    if fields.is_empty() && add.is_empty() && remove.is_empty() && status.is_none() {
        return None;
    }
    Some(UndoOp::Record {
        rtype: key.rtype,
        id: key.id.0.clone(),
        fields,
        add,
        remove,
        status,
    })
}
