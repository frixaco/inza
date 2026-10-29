//! In-memory [`ServerStore`] for tests and the simulation.
//!
//! A transaction works on a copy of the account (values are behind `Arc`, so
//! the copy is cheap) and replaces the account on commit. The `&mut` borrow
//! of the store is the account lock. Cloning the whole store gives a
//! point-in-time backup, which the simulation uses for server restores.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::store::{AccountRow, DeviceRow, ServerStore, ServerTx, StoredEvent};
use crate::digest::Digest;
use crate::error::{Error, Result};
use crate::media::{MediaIndex, MemMediaIndex};
use crate::outcome::OutcomeStatus;
use crate::record::{BucketContents, CardEvent, CardState, Record, Rejection, Remap};
use crate::state::{MemState, StateRead, StateStore};
use crate::types::{
    AccountId, DeviceId, Epoch, EventId, GroupId, Hash, RecordId, RecordKey, RecordType, Seq,
};

#[derive(Clone)]
struct GroupRow {
    members: Vec<Seq>,
    ended: bool,
}

#[derive(Clone)]
struct MemAccount {
    row: AccountRow,
    devices: BTreeMap<DeviceId, DeviceRow>,
    events: BTreeMap<Seq, Arc<StoredEvent>>,
    by_id: BTreeMap<EventId, Seq>,
    groups: BTreeMap<(DeviceId, GroupId), GroupRow>,
    state: MemState,
}

impl MemAccount {
    fn new(card_type: RecordType) -> MemAccount {
        MemAccount {
            row: AccountRow::default(),
            devices: BTreeMap::new(),
            events: BTreeMap::new(),
            by_id: BTreeMap::new(),
            groups: BTreeMap::new(),
            state: MemState::new(card_type),
        }
    }
}

/// In-memory server storage.
#[derive(Clone)]
pub struct MemServerStore {
    epoch: Epoch,
    card_type: RecordType,
    accounts: BTreeMap<AccountId, MemAccount>,
    /// The global `media_blobs` and `media_uploads` tables.
    pub media: MemMediaIndex,
}

impl MemServerStore {
    pub fn new(card_type: RecordType, epoch: Epoch) -> MemServerStore {
        MemServerStore {
            epoch,
            card_type,
            accounts: BTreeMap::new(),
            media: MemMediaIndex::default(),
        }
    }

    /// Changes the database epoch, as a point-in-time restore or failover
    /// does.
    pub fn set_epoch(&mut self, e: Epoch) {
        self.epoch = e;
    }

    pub fn accounts(&self) -> Vec<AccountId> {
        self.accounts.keys().cloned().collect()
    }

    /// All stored events of an account, by `seq`.
    pub fn events(&self, account: &AccountId) -> Vec<StoredEvent> {
        self.accounts
            .get(account)
            .map(|a| a.events.values().map(|e| (**e).clone()).collect())
            .unwrap_or_default()
    }

    pub fn event_by_id(&self, account: &AccountId, id: &EventId) -> Option<StoredEvent> {
        let a = self.accounts.get(account)?;
        a.by_id
            .get(id)
            .and_then(|s| a.events.get(s))
            .map(|e| (**e).clone())
    }

    /// A copy of an account's replica state.
    pub fn state(&self, account: &AccountId) -> MemState {
        self.accounts
            .get(account)
            .map(|a| a.state.clone())
            .unwrap_or_else(|| MemState::new(self.card_type))
    }

    pub fn account_row(&self, account: &AccountId) -> AccountRow {
        self.accounts
            .get(account)
            .map(|a| a.row.clone())
            .unwrap_or_default()
    }
}

/// A transaction of [`MemServerStore`].
pub struct MemTx<'a> {
    store: &'a mut MemServerStore,
    account: AccountId,
    work: MemAccount,
    saved: Vec<(MemAccount, usize)>,
    write: bool,
    media: Vec<(Hash, i64, i64)>,
}

impl ServerStore for MemServerStore {
    type Tx<'a> = MemTx<'a>;

    fn current_epoch(&mut self) -> Result<Epoch> {
        Ok(self.epoch)
    }

    fn begin(&mut self, account: &AccountId, write: bool) -> Result<MemTx<'_>> {
        let work = self
            .accounts
            .get(account)
            .cloned()
            .unwrap_or_else(|| MemAccount::new(self.card_type));
        Ok(MemTx {
            store: self,
            account: account.clone(),
            work,
            saved: Vec::new(),
            write,
            media: Vec::new(),
        })
    }
}

impl MemTx<'_> {
    fn check_write(&self) -> Result<()> {
        if self.write {
            Ok(())
        } else {
            Err(Error::Storage("write in a read-only transaction".into()))
        }
    }
}

impl StateRead for MemTx<'_> {
    fn record(&mut self, key: &RecordKey) -> Result<Option<Record>> {
        self.work.state.record(key)
    }
    fn card_event(&mut self, id: &EventId) -> Result<Option<CardEvent>> {
        self.work.state.card_event(id)
    }
    fn card_events(&mut self, card: &RecordId) -> Result<Vec<CardEvent>> {
        self.work.state.card_events(card)
    }
    fn remap(&mut self, old: &RecordId) -> Result<Option<Remap>> {
        self.work.state.remap(old)
    }
    fn card_state(&mut self, card: &RecordId) -> Result<Option<CardState>> {
        self.work.state.card_state(card)
    }
}

impl StateStore for MemTx<'_> {
    fn put_record(&mut self, key: &RecordKey, rec: Option<&Record>) -> Result<()> {
        self.check_write()?;
        self.work.state.put_record(key, rec)
    }
    fn put_card_event(&mut self, ev: &CardEvent) -> Result<()> {
        self.check_write()?;
        self.work.state.put_card_event(ev)
    }
    fn delete_card_event(&mut self, id: &EventId) -> Result<()> {
        self.check_write()?;
        self.work.state.delete_card_event(id)
    }
    fn put_remap(&mut self, old: &RecordId, r: Option<&Remap>) -> Result<()> {
        self.check_write()?;
        self.work.state.put_remap(old, r)
    }
    fn put_rejection(&mut self, r: &Rejection) -> Result<()> {
        self.check_write()?;
        self.work.state.put_rejection(r)
    }
    fn put_card_state(&mut self, card: &RecordId, s: Option<&CardState>) -> Result<()> {
        self.check_write()?;
        self.work.state.put_card_state(card, s)
    }
    fn bucket_digest(&mut self, b: u8) -> Result<Digest> {
        self.work.state.bucket_digest(b)
    }
    fn put_bucket_digest(&mut self, b: u8, d: &Digest) -> Result<()> {
        self.check_write()?;
        self.work.state.put_bucket_digest(b, d)
    }
    fn bucket_contents(&mut self, b: u8) -> Result<BucketContents> {
        self.work.state.bucket_contents(b)
    }
    fn card_states(&mut self, b: u8) -> Result<Vec<(RecordId, CardState)>> {
        self.work.state.card_states(b)
    }
    fn clear_bucket(&mut self, b: u8) -> Result<()> {
        self.check_write()?;
        self.work.state.clear_bucket(b)
    }
}

impl ServerTx for MemTx<'_> {
    fn account(&mut self) -> Result<AccountRow> {
        Ok(self.work.row.clone())
    }

    fn put_account(&mut self, row: &AccountRow) -> Result<()> {
        self.check_write()?;
        self.work.row = row.clone();
        Ok(())
    }

    fn device(&mut self, id: &DeviceId) -> Result<Option<DeviceRow>> {
        Ok(self.work.devices.get(id).cloned())
    }

    fn put_device(&mut self, row: &DeviceRow) -> Result<()> {
        self.check_write()?;
        self.work.devices.insert(row.device_id, row.clone());
        Ok(())
    }

    fn event_by_id(&mut self, id: &EventId) -> Result<Option<StoredEvent>> {
        Ok(self
            .work
            .by_id
            .get(id)
            .and_then(|s| self.work.events.get(s))
            .map(|e| (**e).clone()))
    }

    fn event_at(&mut self, seq: Seq) -> Result<Option<StoredEvent>> {
        Ok(self.work.events.get(&seq).map(|e| (**e).clone()))
    }

    fn events_after(&mut self, after: Seq, max_bytes: usize) -> Result<(Vec<StoredEvent>, bool)> {
        let mut out = Vec::new();
        let mut size = 0;
        for (_, e) in self.work.events.range(after.saturating_add(1)..) {
            if !out.is_empty() && size + e.size() > max_bytes {
                return Ok((out, true));
            }
            size += e.size();
            out.push((**e).clone());
        }
        Ok((out, false))
    }

    fn group_members(&mut self, device: &DeviceId, group: &GroupId) -> Result<Vec<StoredEvent>> {
        let Some(g) = self.work.groups.get(&(*device, *group)) else {
            return Ok(Vec::new());
        };
        if g.ended {
            return Ok(Vec::new());
        }
        let mut v: Vec<StoredEvent> = g
            .members
            .iter()
            .map(|s| (*self.work.events[s]).clone())
            .collect();
        v.sort_by_key(|e| e.id.seq);
        Ok(v)
    }

    fn open_group_members(&mut self) -> Result<Vec<StoredEvent>> {
        let mut v: Vec<StoredEvent> = self
            .work
            .groups
            .values()
            .filter(|g| !g.ended)
            .flat_map(|g| g.members.iter())
            .map(|s| (*self.work.events[s]).clone())
            .collect();
        v.sort_by_key(|e| e.seq);
        Ok(v)
    }

    fn insert_event(&mut self, ev: &StoredEvent) -> Result<()> {
        self.check_write()?;
        if self.work.by_id.contains_key(&ev.id) || self.work.events.contains_key(&ev.seq) {
            return Err(Error::Storage("duplicate event".into()));
        }
        if let Some(g) = ev.group_id {
            let row = self
                .work
                .groups
                .entry((ev.id.device, g))
                .or_insert(GroupRow {
                    members: Vec::new(),
                    ended: false,
                });
            if ev.group_end {
                row.ended = true;
            } else if ev.outcome.status == OutcomeStatus::Pending {
                row.members.push(ev.seq);
            }
        }
        self.work.by_id.insert(ev.id, ev.seq);
        self.work.events.insert(ev.seq, Arc::new(ev.clone()));
        Ok(())
    }

    fn drop_body(&mut self, seq: Seq) -> Result<()> {
        self.check_write()?;
        if let Some(e) = self.work.events.get_mut(&seq) {
            let mut n = (**e).clone();
            n.bytes = None;
            *e = Arc::new(n);
        }
        Ok(())
    }

    fn adjust_media_ref(&mut self, sha: &Hash, delta: i64, now: i64) -> Result<()> {
        self.check_write()?;
        self.media.push((*sha, delta, now));
        Ok(())
    }

    fn savepoint(&mut self) -> Result<()> {
        self.saved.push((self.work.clone(), self.media.len()));
        Ok(())
    }

    fn rollback_to_savepoint(&mut self) -> Result<()> {
        let (work, media) = self
            .saved
            .pop()
            .ok_or_else(|| Error::Storage("no savepoint".into()))?;
        self.work = work;
        self.media.truncate(media);
        Ok(())
    }

    fn release_savepoint(&mut self) -> Result<()> {
        self.saved
            .pop()
            .ok_or_else(|| Error::Storage("no savepoint".into()))?;
        Ok(())
    }

    fn commit(self) -> Result<()> {
        if self.write {
            // Check the media changes first, so a failure leaves nothing.
            if !self.media.is_empty() {
                let mut media = self.store.media.clone();
                for (sha, d, now) in &self.media {
                    media.adjust_ref(sha, *d, *now)?;
                }
                self.store.media = media;
            }
            self.store.accounts.insert(self.account, self.work);
        }
        Ok(())
    }
}
