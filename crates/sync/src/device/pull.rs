//! Sync rounds (§8.2, §8.5): requests, responses, and pulled events
//! applied to the confirmed state.

use std::collections::BTreeSet;

use rusqlite::{Connection, params};

use super::local::rebuild_local;
use super::outbox::{OUTBOX_COLS, mark_acked, outbox_from, outbox_row, outbox_rows, set_confirmed};
use super::sqlite::SqliteState;
use super::{
    Device, MAX_ROUNDS, Next, SyncReport, SyncState, Transport, load_state, save_state, write_tx,
};
use crate::check::touched_keys;
use crate::error::{Error, Result, decode_err};
use crate::event::{Event, Kind};
use crate::outcome::Outcome;
use crate::protocol::{
    EventResult, PROTOCOL_VERSION, PulledEvent, SyncOk, SyncRequest, SyncResponse,
};
use crate::replica::{apply_bytes, apply_group};
use crate::state::Tracked;
use crate::types::{DeviceId, EventId, RecordKey, Seq, Version, blake3_hash};
use crate::wire::{MAX_BATCH_BYTES, MAX_BATCH_EVENTS, MAX_RETIRED_IDS};

pub(super) struct InFlight {
    ids: Vec<EventId>,
    complete: bool,
}

/// Result of applying pulled events.
#[derive(Default)]
pub(super) struct PullResult {
    touched: BTreeSet<RecordKey>,
    remap: bool,
    /// Applying stopped before the end of the events.
    stopped: bool,
    /// The server has a different event under the ID of an unacked outbox
    /// event of this device ID.
    clash: Option<DeviceId>,
}

impl Device {
    // ---- sync (§8.5) ----

    pub fn needs_snapshot(&self) -> Result<bool> {
        Ok(self.state()?.needs_snapshot)
    }

    /// Builds the next sync request: the unacked outbox events, in outbox
    /// order, up to the batch limits (§8.6).
    pub fn build_request(&mut self) -> Result<SyncRequest> {
        let st = self.state()?;
        let retired = self.retired_ids(&st)?;
        // The rows are read only up to the first that does not fit: the
        // outbox of a large import holds far more than one batch.
        let mut q = self.conn.prepare_cached(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox WHERE acked_at IS NULL ORDER BY ord"
        ))?;
        let mut rows = q.query_map([], outbox_from)?;
        let mut batch: Vec<Vec<u8>> = Vec::new();
        let mut ids = Vec::new();
        let mut size = 0;
        let mut complete = true;
        let mut last_group = None;
        for r in &mut rows {
            let r = r?.into_row()?;
            if r.id.device != st.device_id && !retired.contains(&r.id.device) {
                continue;
            }
            let full = |n: usize, bytes: usize| {
                size + bytes > MAX_BATCH_BYTES || batch.len() + n > MAX_BATCH_EVENTS
            };
            if !batch.is_empty() && full(1, r.bytes.len()) {
                complete = false;
                break;
            }
            // A group that fits one batch starts a new batch rather than
            // be split (§5.3).
            if let Some(g) = r.group_id
                && !batch.is_empty()
                && last_group != Some(g)
            {
                // The members of a group have consecutive `ord`s; read them
                // only up to one batch.
                let mut ahead = self.conn.prepare_cached(
                    "SELECT LENGTH(bytes), group_id FROM outbox
                     WHERE acked_at IS NULL AND ord >= ?1 ORDER BY ord LIMIT ?2",
                )?;
                let mut members = ahead.query(params![r.ord, MAX_BATCH_EVENTS as i64 + 1])?;
                let (mut n, mut bytes) = (0, 0);
                while bytes <= MAX_BATCH_BYTES
                    && let Some(m) = members.next()?
                    && m.get::<_, Option<Vec<u8>>>(1)?.as_deref() == Some(&g[..])
                {
                    n += 1;
                    bytes += m.get::<_, i64>(0)? as usize;
                }
                if bytes <= MAX_BATCH_BYTES && n <= MAX_BATCH_EVENTS && full(n, bytes) {
                    complete = false;
                    break;
                }
            }
            last_group = r.group_id;
            size += r.bytes.len();
            batch.push(r.bytes);
            ids.push(r.id);
        }
        drop(rows);
        drop(q);
        self.in_flight = Some(InFlight { complete, ids });
        Ok(SyncRequest {
            protocol: PROTOCOL_VERSION,
            client_version: self.cfg.client_version.clone(),
            device_id: st.device_id,
            epoch: st.epoch,
            cursor: st.cursor,
            cursor_hash: st.cursor_hash,
            batch,
            full_bodies: st.need_bodies,
            retired,
        })
    }

    /// The device IDs of outbox rows other than the current one (§9.4):
    /// retained rows of IDs that this install held before.
    fn retired_ids(&self, st: &SyncState) -> Result<Vec<DeviceId>> {
        let mut q = self.conn.prepare_cached(
            "SELECT DISTINCT device_id FROM outbox WHERE device_id != ?1 ORDER BY device_id LIMIT ?2",
        )?;
        let ids = q
            .query_map(
                params![st.device_id.0.to_vec(), MAX_RETIRED_IDS as i64],
                |r| r.get::<_, Vec<u8>>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.iter()
            .map(|b| DeviceId::from_slice(b).ok_or_else(|| decode_err("device id")))
            .collect()
    }

    /// Handles a response to the request from [`Device::build_request`].
    pub fn handle_response(&mut self, resp: SyncResponse) -> Result<Next> {
        let in_flight = self.in_flight.take();
        match resp {
            SyncResponse::Reset(_) => {
                self.restore_actions()?;
                Ok(Next::Snapshot)
            }
            SyncResponse::SnapshotRequired { .. } => {
                let tx = write_tx(&self.conn)?;
                let mut st = load_state(&tx)?;
                st.needs_snapshot = true;
                save_state(&tx, &st)?;
                tx.commit()?;
                Ok(Next::Snapshot)
            }
            SyncResponse::Ok(ok) => self.handle_ok(ok, in_flight),
        }
    }

    /// Handles a live message (§8.7). It applies only if its `from_cursor`
    /// is the device cursor; else the caller runs one `POST /v1/sync`.
    pub fn handle_live(&mut self, msg: SyncOk) -> Result<Next> {
        let st = self.state()?;
        if st.needs_snapshot
            || st.epoch != Some(msg.epoch)
            || msg.from_cursor != st.cursor
            || !msg.results.is_empty()
        {
            return Ok(Next::Again);
        }
        self.handle_ok(msg, None)
    }

    fn handle_ok(&mut self, ok: SyncOk, in_flight: Option<InFlight>) -> Result<Next> {
        let now = self.env.now_ms();
        let hooks = self.hooks.clone();
        let tx = write_tx(&self.conn)?;
        let mut st = load_state(&tx)?;
        if st.needs_snapshot
            || st.epoch.is_some_and(|e| e != ok.epoch)
            || ok.from_cursor != st.cursor
        {
            // A stale response: drop it.
            return Ok(Next::Again);
        }
        // The server's high device_seq for the current ID and each retired
        // one that it answered for.
        let highs: Vec<(DeviceId, u64)> = std::iter::once((st.device_id, ok.device_high_seq))
            .chain(ok.retired_high.iter().copied())
            .collect();
        let mut lost = false;
        for (d, high) in &highs {
            let max_acked: Option<i64> = tx.query_row(
                "SELECT MAX(device_seq) FROM outbox WHERE device_id=?1 AND acked_at IS NOT NULL",
                params![d.0.to_vec()],
                |r| r.get(0),
            )?;
            lost |= (*high as i64) < max_acked.unwrap_or(0);
        }
        let gap = ok.results.iter().any(|(_, r)| *r == EventResult::Gap);
        if lost || gap {
            // The server lost events of this device (§9.2).
            drop(tx);
            self.restore_actions()?;
            return Ok(Next::Snapshot);
        }
        st.epoch = Some(ok.epoch);
        let mut clash = None;
        let mut unsupported = false;
        let mut all_stored = true;
        for (id, r) in &ok.results {
            match r {
                EventResult::Stored { seq, outcome } => {
                    mark_acked(&tx, id, *seq, outcome, now, st.epoch)?
                }
                EventResult::DeviceIdClash => {
                    all_stored = false;
                    if outbox_row(&tx, id)?.is_some_and(|r| r.acked_at.is_none()) {
                        clash = Some(id.device);
                    }
                }
                EventResult::Unsupported => {
                    all_stored = false;
                    unsupported = true;
                    tx.execute(
                        "UPDATE outbox SET unsupported_at=?3 WHERE device_id=?1 AND device_seq=?2",
                        params![id.device.0.to_vec(), id.seq as i64, now],
                    )?;
                }
                EventResult::Gap => all_stored = false,
            }
        }
        self.faults.check("device.pull.results")?;
        // An updated build may know the kind that blocked pulling.
        st.blocked_kind = None;
        let mut pr = self.apply_pulled(&tx, &mut st, &ok.events, now)?;
        let clash = clash.or(pr.clash);
        self.confirm_by_cursor(&tx, st.cursor, &mut pr)?;
        self.faults.check("device.pull.mid")?;
        if pr.remap {
            rebuild_local(&tx, &hooks, None)?;
        } else {
            rebuild_local(&tx, &hooks, Some(std::mem::take(&mut pr.touched)))?;
        }
        // Outbox retention (§9.3): a row goes only when this response
        // confirms the epoch and a high device_seq for the row's own device
        // ID, current or retired.
        for (d, high) in &highs {
            tx.execute(
                "DELETE FROM outbox WHERE acked_at IS NOT NULL AND acked_at <= ?1 AND acked_epoch = ?2 AND in_confirmed = 1
                 AND device_id = ?3 AND device_seq <= ?4",
                params![now - self.cfg.retention_ms, st.epoch.map(|e| e.0.to_vec()), d.0.to_vec(), *high as i64],
            )?;
        }
        save_state(&tx, &st)?;
        self.faults.check("device.pull.before")?;
        tx.commit()?;
        self.faults.check("device.pull.after")?;

        if let Some(d) = clash {
            return Ok(Next::Reidentify(d));
        }
        if let Some(f) = &in_flight
            && f.complete
            && all_stored
            && ok.results.len() == f.ids.len()
            && ok.results.iter().zip(&f.ids).all(|((a, _), b)| a == b)
            && ok.device_high_seq >= st.next_device_seq
        {
            // Another install uses this device ID (§9.4).
            return Ok(Next::Reidentify(st.device_id));
        }
        if unsupported {
            return Ok(Next::Backoff);
        }
        let unacked = self.unacked()?;
        if st.blocked_kind.is_some() {
            return Ok(if unacked > 0 {
                Next::Again
            } else {
                Next::Blocked
            });
        }
        if pr.stopped {
            return Ok(Next::Again);
        }
        match ok.digest {
            None => return Ok(Next::Again),
            Some(d) => {
                self.complete_head = Some(ok.head);
                if self.confirmed_digest()? != d {
                    return Ok(Next::Repair);
                }
            }
        }
        Ok(if unacked > 0 { Next::Again } else { Next::Done })
    }

    /// Applies pulled events to the confirmed state, in `seq` order (§8.5).
    fn apply_pulled(
        &self,
        tx: &Connection,
        st: &mut SyncState,
        events: &[PulledEvent],
        now: i64,
    ) -> Result<PullResult> {
        let hooks = &self.hooks;
        let ct = self.ct();
        let mut pr = PullResult::default();
        for pe in events {
            if pe.seq <= st.cursor {
                continue;
            }
            let own = outbox_row(tx, &pe.id)?;
            let bytes = match &pe.bytes {
                Some(b) => {
                    if blake3_hash(b) != pe.body_hash {
                        return Err(Error::Invalid(
                            "pulled event does not match its hash".into(),
                        ));
                    }
                    if let Some(r) = &own
                        && r.body_hash != pe.body_hash
                        && r.acked_at.is_none()
                    {
                        pr.clash = Some(pe.id.device);
                    }
                    b.clone()
                }
                None => match &own {
                    Some(r) if r.body_hash == pe.body_hash => r.bytes.clone(),
                    Some(r) => {
                        // The server has a different event under this ID.
                        st.need_bodies = true;
                        pr.stopped = true;
                        if r.acked_at.is_none() {
                            pr.clash = Some(pe.id.device);
                        }
                        break;
                    }
                    None => {
                        st.need_bodies = true;
                        pr.stopped = true;
                        break;
                    }
                },
            };
            let env = Event::decode_envelope(&bytes)?;
            if !self.cfg.supported.contains(&(env.kind, env.kind_version)) {
                st.blocked_kind = Some(env.kind);
                pr.stopped = true;
                break;
            }
            let pending = pe.outcome.is_pending();
            let mut applied: Vec<(EventId, Vec<u8>, Option<Outcome>)> = Vec::new();
            if pending {
                let g = env
                    .group_id
                    .ok_or_else(|| Error::Invalid("pending event without group".into()))?;
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO c_pending(device_id, device_seq, group_id, seq, bytes, body_hash, outcome)
                     VALUES (?1,?2,?3,?4,?5,?6,?7)",
                )?
                .execute(params![
                    env.id.device.0.to_vec(),
                    env.id.seq as i64,
                    g.to_vec(),
                    pe.seq as i64,
                    bytes,
                    pe.body_hash.to_vec(),
                    pe.outcome.to_bytes()
                ])?;
            } else if let (Some(g), true) = (env.group_id, env.group_end) {
                // A group is identified by its group_id alone (§9.4: after a
                // clash, members can be under two device IDs).
                let members: Vec<(Vec<u8>, i64, i64, Vec<u8>)> = {
                    let mut q = tx.prepare_cached(
                        "SELECT device_id, device_seq, seq, bytes FROM c_pending WHERE group_id=?1 ORDER BY seq",
                    )?;
                    q.query_map(params![g.to_vec()], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?
                };
                let outs = pe.outcome.members(env.id.device);
                for (dev, dseq, _, b) in &members {
                    let dev = DeviceId::from_slice(dev).ok_or_else(|| decode_err("device id"))?;
                    let id = EventId::new(dev, *dseq as u64);
                    let o = outs.get(&id).map(|o| (*o).clone());
                    applied.push((id, b.clone(), o));
                }
                applied.push((env.id, bytes.clone(), Some(pe.outcome.clone())));
                self.collect_touched(tx, &applied, &mut pr)?;
                let ms: Vec<(Seq, &[u8])> = members
                    .iter()
                    .map(|(_, _, s, b)| (*s as u64, b.as_slice()))
                    .collect();
                let mut c = SqliteState::new(tx, "c_", ct);
                let mut t = Tracked::new(&mut c, hooks, true, false);
                apply_group(&mut t, &ms, &bytes, &pe.outcome, pe.seq)?;
                t.finish()?;
                tx.prepare_cached("DELETE FROM c_pending WHERE group_id=?1")?
                    .execute(params![g.to_vec()])?;
            } else {
                applied.push((env.id, bytes.clone(), Some(pe.outcome.clone())));
                self.collect_touched(tx, &applied, &mut pr)?;
                let mut c = SqliteState::new(tx, "c_", ct);
                let mut t = Tracked::new(&mut c, hooks, true, false);
                apply_bytes(&mut t, &bytes, &pe.outcome, Version::Seq(pe.seq), pe.seq)?;
                t.finish()?;
            }
            st.cursor = pe.seq;
            st.cursor_hash = pe.body_hash;
            // An own event: it is stored (and maybe confirmed) now.
            if own.as_ref().is_some_and(|r| r.body_hash == pe.body_hash) {
                mark_acked(tx, &pe.id, pe.seq, &pe.outcome, now, st.epoch)?;
            }
            for (id, b, _) in &applied {
                if outbox_row(tx, id)?.is_some_and(|r| r.body_hash == blake3_hash(b)) {
                    set_confirmed(tx, id)?;
                }
            }
        }
        Ok(pr)
    }

    fn collect_touched(
        &self,
        tx: &Connection,
        evs: &[(EventId, Vec<u8>, Option<Outcome>)],
        pr: &mut PullResult,
    ) -> Result<()> {
        let ct = self.ct();
        let mut cs = SqliteState::new(tx, "c_", ct);
        let mut ls = SqliteState::new(tx, "l_", ct);
        for (_, b, o) in evs {
            let Ok(ev) = Event::decode(b) else { continue };
            if ev.kind() == Kind::CardRemap {
                pr.remap = true;
            }
            pr.touched.extend(touched_keys(
                &ev,
                o.as_ref(),
                &self.hooks,
                &mut [&mut cs, &mut ls],
            )?);
        }
        Ok(())
    }

    /// Marks acked outbox events at or before the cursor as confirmed: after
    /// a snapshot install, the server's answer to a re-sent event can name
    /// a `seq` that the snapshot already holds.
    pub(super) fn confirm_by_cursor(
        &self,
        tx: &Connection,
        cursor: Seq,
        pr: &mut PullResult,
    ) -> Result<()> {
        // The pending events of an incomplete group stay here round after
        // round: read only their outcomes, and the bytes of the rows that
        // are confirmed now.
        let ready: Vec<EventId> = {
            let mut q = tx.prepare_cached(
                "SELECT device_id, device_seq, outcome FROM outbox
                 WHERE in_confirmed=0 AND seq IS NOT NULL AND seq <= ?1 ORDER BY ord",
            )?;
            let rows = q.query_map(params![cursor as i64], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<Vec<u8>>>(2)?,
                ))
            })?;
            let mut ready = Vec::new();
            for r in rows {
                let (device, seq, outcome) = r?;
                if let Some(o) = outcome
                    && Outcome::from_bytes(&o)?.is_pending()
                {
                    continue;
                }
                let device =
                    DeviceId::from_slice(&device).ok_or_else(|| decode_err("device id"))?;
                ready.push(EventId::new(device, seq as u64));
            }
            ready
        };
        let mut evs = Vec::new();
        for id in ready {
            // An earlier group end of this response confirmed it.
            let Some(r) = outbox_row(tx, &id)?.filter(|r| !r.in_confirmed) else {
                continue;
            };
            if let (Some(g), true) = (r.group_id, r.group_end) {
                for m in outbox_rows(tx, "group_id=?1 AND in_confirmed=0", &[&g.to_vec()])? {
                    set_confirmed(tx, &m.id)?;
                    evs.push((m.id, m.bytes, None));
                }
            }
            set_confirmed(tx, &r.id)?;
            evs.push((r.id, r.bytes, r.outcome));
        }
        self.collect_touched(tx, &evs, pr)
    }

    /// Runs requests until the device is up to date, a backoff is needed,
    /// or [`MAX_ROUNDS`] is reached. Transport errors are returned; the
    /// caller retries with [`Backoff`](crate::wire::Backoff).
    pub fn sync(&mut self, t: &mut dyn Transport) -> Result<SyncReport> {
        let mut rep = SyncReport::default();
        for _ in 0..MAX_ROUNDS {
            if self.needs_snapshot()? {
                self.fetch_snapshot(t)?;
                rep.snapshots += 1;
                continue;
            }
            rep.rounds += 1;
            let req = self.build_request()?;
            let resp = t.sync(&req)?;
            match self.handle_response(resp)? {
                Next::Done => {
                    rep.done = true;
                    return Ok(rep);
                }
                Next::Again | Next::Snapshot => {}
                Next::Reidentify(d) => {
                    self.reidentify(d)?;
                    rep.reidentified += 1;
                }
                Next::Repair => {
                    if self.repair(t)?.is_some() {
                        rep.repairs += 1;
                    }
                }
                Next::Backoff => {
                    rep.backoff = true;
                    return Ok(rep);
                }
                Next::Blocked => {
                    rep.blocked = true;
                    return Ok(rep);
                }
            }
        }
        Ok(rep)
    }

    /// Pending group members held in the confirmed layer.
    pub fn pending_ids(&self) -> Result<Vec<EventId>> {
        let mut st = self.conn.prepare(
            "SELECT device_id, device_seq FROM c_pending ORDER BY device_id, device_seq",
        )?;
        let rows = st.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            let (d, s) = r?;
            out.push(EventId::new(
                DeviceId::from_slice(&d).ok_or_else(|| decode_err("device id"))?,
                s as u64,
            ));
        }
        Ok(out)
    }
}
