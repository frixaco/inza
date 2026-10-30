//! Recovery (§9): server restores, snapshots (§11), device ID clashes,
//! and bucket repair.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params;

use super::local::rebuild_local;
use super::outbox::outbox_rows;
use super::pull::PullResult;
use super::sqlite::{STATE_TABLES, SqliteState};
use super::{Device, SNAPSHOT_CHUNK_BYTES, Transport, load_state, save_state};
use crate::digest::Digest;
use crate::error::{Error, Result};
use crate::event::{Event, body_hash};
use crate::protocol::{RepairReport, SnapshotInfo};
use crate::snapshot;
use crate::state::{StateStore, recompute_cards, state_digest, write_bucket};
use crate::types::{DeviceId, EventId, blake3_hash};

impl Device {
    /// §9.2 device action, step 1: every retained outbox event is sent again
    /// (the server deduplicates what it has), and a snapshot is installed
    /// before the next request.
    pub(super) fn restore_actions(&mut self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE outbox SET acked_at=NULL, acked_epoch=NULL, seq=NULL, outcome=NULL, in_confirmed=0, unsupported_at=NULL",
            [],
        )?;
        let mut st = load_state(&tx)?;
        st.needs_snapshot = true;
        save_state(&tx, &st)?;
        self.faults.check("device.restore.mid")?;
        rebuild_local(&tx, &self.hooks, None)?;
        self.faults.check("device.restore.before")?;
        tx.commit()?;
        Ok(())
    }

    /// The confirmed-state digest (§9.1).
    pub fn confirmed_digest(&self) -> Result<Digest> {
        state_digest(&mut SqliteState::new(&self.conn, "c_", self.ct()))
    }

    pub fn bucket_digests(&self) -> Result<Vec<Digest>> {
        let mut c = SqliteState::new(&self.conn, "c_", self.ct());
        (0..=255u8).map(|b| c.bucket_digest(b)).collect()
    }

    /// Installs a snapshot (§11): replaces the confirmed state, sets the
    /// cursor to the snapshot `seq`, and applies the outbox on top again.
    pub fn install_snapshot(&mut self, info: &SnapshotInfo, bytes: &[u8]) -> Result<()> {
        if blake3_hash(bytes) != info.hash {
            return Err(Error::Invalid("snapshot hash".into()));
        }
        let ct = self.ct();
        let data = snapshot::parse(bytes, ct)?;
        if data.digest != info.digest || data.seq != info.seq || data.epoch != info.epoch {
            return Err(Error::Invalid(
                "snapshot does not match its description".into(),
            ));
        }
        let tx = self.conn.unchecked_transaction()?;
        for t in STATE_TABLES {
            tx.execute(&format!("DELETE FROM c_{t}"), [])?;
        }
        tx.execute("DELETE FROM c_pending", [])?;
        {
            let mut c = SqliteState::new(&tx, "c_", ct);
            let mut cards = BTreeSet::new();
            for b in &data.buckets {
                write_bucket(&mut c, ct, b)?;
                cards.extend(b.cards(ct));
            }
            recompute_cards(&mut c, &self.hooks, &cards)?;
        }
        for p in &data.pending {
            let env = Event::decode_envelope(&p.bytes)?;
            tx.execute(
                "INSERT INTO c_pending(device_id, device_seq, group_id, seq, bytes, body_hash, outcome) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    env.id.device.0.to_vec(),
                    env.id.seq as i64,
                    env.group_id.map(|g| g.to_vec()).unwrap_or_default(),
                    p.seq as i64,
                    p.bytes,
                    p.body_hash.to_vec(),
                    p.outcome.to_bytes()
                ],
            )?;
        }
        self.faults.check("device.snapshot.mid")?;
        let mut st = load_state(&tx)?;
        st.epoch = Some(info.epoch);
        st.cursor = info.seq;
        st.cursor_hash = info.cursor_hash;
        st.needs_snapshot = false;
        st.need_bodies = false;
        st.blocked_kind = None;
        save_state(&tx, &st)?;
        tx.execute("UPDATE outbox SET in_confirmed=0", [])?;
        let mut pr = PullResult::default();
        self.confirm_by_cursor(&tx, info.seq, &mut pr)?;
        rebuild_local(&tx, &self.hooks, None)?;
        self.faults.check("device.snapshot.before")?;
        tx.commit()?;
        self.complete_head = None;
        Ok(())
    }

    /// Downloads a snapshot in ranges (resuming a partial download) and
    /// installs it.
    pub fn fetch_snapshot(&mut self, t: &mut dyn Transport) -> Result<()> {
        let info = t.snapshot_info()?;
        let mut part = match self.snapshot_part.take() {
            Some((h, b)) if h == info.hash => b,
            _ => Vec::new(),
        };
        while (part.len() as u64) < info.size {
            let chunk = match t.snapshot_range(&info.hash, part.len() as u64, SNAPSHOT_CHUNK_BYTES)
            {
                Ok(c) => c,
                Err(e) => {
                    self.snapshot_part = Some((info.hash, part));
                    return Err(e);
                }
            };
            if chunk.is_empty() {
                return Err(Error::Invalid("empty snapshot range".into()));
            }
            part.extend_from_slice(&chunk);
        }
        self.install_snapshot(&info, &part)
    }

    /// §9.4: makes a new device ID, gives new IDs to the unacked events of
    /// the clashing device ID, and rewrites event ID references inside the
    /// outbox. If the
    /// clashing ID is the current one, the new ID becomes current. Returns
    /// the `(old, new)` pairs.
    pub fn reidentify(&mut self, clashing: DeviceId) -> Result<Vec<(EventId, EventId)>> {
        let now = self.env.now_ms();
        let mut rand = [0u8; 10];
        rand[..8].copy_from_slice(&self.env.random_u64().to_le_bytes());
        rand[8..].copy_from_slice(&self.env.random_u64().to_le_bytes()[..2]);
        let new_dev = DeviceId::new_v7(now, rand);
        let tx = self.conn.unchecked_transaction()?;
        let mut st = load_state(&tx)?;
        // Acked members of an incomplete group keep the old ID: the server
        // has them, and completes the group with the members that come
        // under the new ID (a group is identified by its group_id alone).
        let rows = outbox_rows(
            &tx,
            "acked_at IS NULL AND device_id=?1",
            &[&clashing.0.to_vec()],
        )?;
        let map: BTreeMap<EventId, EventId> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id, EventId::new(new_dev, i as u64 + 1)))
            .collect();
        let mut pairs = Vec::new();
        // References from every outbox event that is not stored yet.
        let mut others = outbox_rows(
            &tx,
            "acked_at IS NULL AND device_id!=?1",
            &[&clashing.0.to_vec()],
        )?;
        for r in &mut others {
            let mut ev = Event::decode(&r.bytes)?;
            let mut changed = false;
            for e in ev.body.event_refs_mut() {
                if let Some(n) = map.get(e) {
                    *e = *n;
                    changed = true;
                }
            }
            if changed {
                // Only possible for events that were never sent under their
                // ID, so encoding them again is safe.
                let bytes = ev.encode();
                tx.execute(
                    "UPDATE outbox SET bytes=?3, body_hash=?4 WHERE device_id=?1 AND device_seq=?2",
                    params![
                        r.id.device.0.to_vec(),
                        r.id.seq as i64,
                        bytes,
                        body_hash(&bytes).to_vec()
                    ],
                )?;
            }
        }
        for r in &rows {
            let mut ev = Event::decode(&r.bytes)?;
            let new_id = map[&r.id];
            ev.id = new_id;
            for e in ev.body.event_refs_mut() {
                if let Some(n) = map.get(e) {
                    *e = *n;
                }
            }
            let bytes = ev.encode();
            tx.execute(
                "DELETE FROM outbox WHERE device_id=?1 AND device_seq=?2",
                params![r.id.device.0.to_vec(), r.id.seq as i64],
            )?;
            tx.execute(
                "INSERT INTO outbox(device_id, device_seq, ord, bytes, body_hash, kind, group_id, group_end, in_confirmed)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0)",
                params![
                    new_id.device.0.to_vec(),
                    new_id.seq as i64,
                    r.ord,
                    bytes,
                    body_hash(&bytes).to_vec(),
                    r.kind,
                    r.group_id.map(|g| g.to_vec()),
                    r.group_end
                ],
            )?;
            tx.execute(
                "INSERT INTO reid_log(old_device, old_seq, new_device, new_seq, at) VALUES (?1,?2,?3,?4,?5)",
                params![r.id.device.0.to_vec(), r.id.seq as i64, new_id.device.0.to_vec(), new_id.seq as i64, now],
            )?;
            pairs.push((r.id, new_id));
        }
        if clashing == st.device_id {
            st.device_id = new_dev;
            st.next_device_seq = rows.len() as u64 + 1;
        }
        st.need_bodies = false;
        save_state(&tx, &st)?;
        self.faults.check("device.reid.mid")?;
        rebuild_local(&tx, &self.hooks, None)?;
        self.faults.check("device.reid.before")?;
        tx.commit()?;
        Ok(pairs)
    }

    /// Bucket repair (§9.1): gets the server's bucket digests, then the
    /// items of each bucket that differs, and replaces them in the confirmed
    /// state. Returns the report that was sent, or `None` if the server
    /// moved on (sync again first).
    pub fn repair(&mut self, t: &mut dyn Transport) -> Result<Option<RepairReport>> {
        let Some(head) = self.complete_head else {
            return Ok(None);
        };
        let st = self.state()?;
        let bd = t.bucket_digests()?;
        if Some(bd.epoch) != st.epoch || bd.head != head {
            return Ok(None);
        }
        let mine = self.bucket_digests()?;
        let diff: Vec<u8> = (0..=255u8)
            .filter(|b| mine[*b as usize] != bd.digests[*b as usize])
            .collect();
        if diff.is_empty() {
            return Ok(None);
        }
        let items = t.bucket_items(&diff)?;
        if items.head != head || Some(items.epoch) != st.epoch {
            return Ok(None);
        }
        let ct = self.ct();
        let tx = self.conn.unchecked_transaction()?;
        let mut keys = BTreeSet::new();
        {
            let mut c = SqliteState::new(&tx, "c_", ct);
            for b in &items.buckets {
                let before = c.bucket_contents(b.bucket)?;
                let mut cards = before.cards(ct);
                cards.extend(b.cards(ct));
                keys.extend(before.keys(ct));
                keys.extend(b.keys(ct));
                c.clear_bucket(b.bucket)?;
                write_bucket(&mut c, ct, b)?;
                recompute_cards(&mut c, &self.hooks, &cards)?;
            }
        }
        rebuild_local(&tx, &self.hooks, Some(keys))?;
        tx.commit()?;
        let report = RepairReport {
            device_id: st.device_id,
            head,
            buckets: diff,
        };
        t.report_repair(&report)?;
        Ok(Some(report))
    }
}
