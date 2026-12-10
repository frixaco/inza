//! Snapshots (§11): a SQLite file of the confirmed state at `seq` S.
//!
//! The file has the state tables without prefix (see
//! [`create_state_tables`]), a `meta` table, and a `pending` table with the
//! members of groups that are not complete at S. Card states are not in the
//! file; the device computes them with its own memory replay hook.

use rusqlite::{Connection, MAIN_DB, params};

use crate::device::sqlite::{SqliteState, create_state_tables};
use crate::digest::Digest;
use crate::error::{Error, Result, decode_err};
use crate::outcome::Outcome;
use crate::record::BucketContents;
use crate::state::{StateStore, write_bucket};
use crate::types::{Epoch, EventId, Hash, RecordType, Seq, blake3_hash};

/// A pending group member at S.
#[derive(Clone, PartialEq, Debug)]
pub struct PendingEvent {
    pub seq: Seq,
    pub id: EventId,
    pub body_hash: Hash,
    pub bytes: Vec<u8>,
    pub outcome: Outcome,
}

/// The contents of a snapshot.
#[derive(Clone, PartialEq, Debug)]
pub struct SnapshotData {
    pub epoch: Epoch,
    pub seq: Seq,
    pub cursor_hash: Hash,
    pub digest: Digest,
    /// The 256 buckets, in order.
    pub buckets: Vec<BucketContents>,
    pub pending: Vec<PendingEvent>,
}

const FORMAT: i64 = 1;

/// Builds the snapshot file.
pub fn build(d: &SnapshotData, card_type: RecordType) -> Result<Vec<u8>> {
    let mut conn = Connection::open_in_memory()?;
    {
        let tx = conn.transaction()?;
        create_state_tables(&tx, "")?;
        tx.execute_batch(
            "CREATE TABLE meta(key TEXT PRIMARY KEY, value BLOB NOT NULL);
             CREATE TABLE pending(seq INTEGER PRIMARY KEY, event_id BLOB NOT NULL, body_hash BLOB NOT NULL,
                                  bytes BLOB NOT NULL, outcome BLOB NOT NULL);",
        )?;
        let mut meta = tx.prepare("INSERT INTO meta(key, value) VALUES (?1, ?2)")?;
        meta.execute(params!["format", FORMAT.to_be_bytes().to_vec()])?;
        meta.execute(params![
            "card_type",
            (card_type as i64).to_be_bytes().to_vec()
        ])?;
        meta.execute(params!["epoch", d.epoch.0.to_vec()])?;
        meta.execute(params!["seq", (d.seq as i64).to_be_bytes().to_vec()])?;
        meta.execute(params!["cursor_hash", d.cursor_hash.to_vec()])?;
        meta.execute(params!["digest", d.digest.0.to_vec()])?;
        drop(meta);
        let mut st = SqliteState::new(&tx, "", card_type);
        for b in &d.buckets {
            write_bucket(&mut st, card_type, b)?;
        }
        let mut ins = tx.prepare(
            "INSERT INTO pending(seq, event_id, body_hash, bytes, outcome) VALUES (?1,?2,?3,?4,?5)",
        )?;
        for p in &d.pending {
            ins.execute(params![
                p.seq as i64,
                p.id.to_bytes().to_vec(),
                p.body_hash.to_vec(),
                p.bytes,
                p.outcome.to_bytes()
            ])?;
        }
        drop(ins);
        tx.commit()?;
    }
    conn.execute_batch("VACUUM")?;
    let data = conn.serialize(MAIN_DB)?;
    Ok(data.to_vec())
}

fn meta(conn: &Connection, key: &str) -> Result<Vec<u8>> {
    Ok(
        conn.query_row("SELECT value FROM meta WHERE key=?1", params![key], |r| {
            r.get(0)
        })?,
    )
}

fn meta_i64(conn: &Connection, key: &str) -> Result<i64> {
    let b = meta(conn, key)?;
    Ok(i64::from_be_bytes(
        b.try_into().map_err(|_| decode_err("meta integer"))?,
    ))
}

/// Reads a snapshot file and checks that its items match its digest.
pub fn parse(bytes: &[u8], card_type: RecordType) -> Result<SnapshotData> {
    let mut conn = Connection::open_in_memory()?;
    conn.deserialize_read_exact(MAIN_DB, bytes, bytes.len(), true)?;
    if meta_i64(&conn, "format")? != FORMAT {
        return Err(Error::Invalid("unknown snapshot format".into()));
    }
    if meta_i64(&conn, "card_type")? != card_type as i64 {
        return Err(Error::Invalid("snapshot card type differs".into()));
    }
    let epoch = Epoch(
        meta(&conn, "epoch")?
            .try_into()
            .map_err(|_| decode_err("epoch"))?,
    );
    let seq = meta_i64(&conn, "seq")? as u64;
    let cursor_hash: Hash = meta(&conn, "cursor_hash")?
        .try_into()
        .map_err(|_| decode_err("cursor hash"))?;
    let digest = Digest(
        meta(&conn, "digest")?
            .try_into()
            .map_err(|_| decode_err("digest"))?,
    );
    let mut st = SqliteState::new(&conn, "", card_type);
    let mut buckets = Vec::with_capacity(256);
    let mut sum = Digest::ZERO;
    for b in 0..=255u8 {
        let c = st.bucket_contents(b)?;
        let d = c.digest(card_type);
        if st.bucket_digest(b)? != d {
            return Err(Error::Invalid(format!(
                "snapshot bucket {b} does not match its digest"
            )));
        }
        sum.add_digest(&d);
        buckets.push(c);
    }
    if sum != digest {
        return Err(Error::Invalid("snapshot does not match its digest".into()));
    }
    let mut pending = Vec::new();
    let mut q =
        conn.prepare("SELECT seq, event_id, body_hash, bytes, outcome FROM pending ORDER BY seq")?;
    let rows = q.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Vec<u8>>(1)?,
            r.get::<_, Vec<u8>>(2)?,
            r.get::<_, Vec<u8>>(3)?,
            r.get::<_, Vec<u8>>(4)?,
        ))
    })?;
    for row in rows {
        let (s, id, h, b, o) = row?;
        let body_hash: Hash = h.try_into().map_err(|_| decode_err("hash"))?;
        if blake3_hash(&b) != body_hash {
            return Err(Error::Invalid("pending event hash".into()));
        }
        pending.push(PendingEvent {
            seq: s as u64,
            id: EventId::from_bytes(&id).ok_or_else(|| decode_err("event id"))?,
            body_hash,
            bytes: b,
            outcome: Outcome::from_bytes(&o)?,
        });
    }
    Ok(SnapshotData {
        epoch,
        seq,
        cursor_hash,
        digest,
        buckets,
        pending,
    })
}
