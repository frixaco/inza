//! Live channel bookkeeping (§8.7).
//!
//! The server keeps, per open socket, the cursor up to which it has sent
//! events. After each commit it sends each socket the events after that
//! cursor. A request over the socket (or a POST from the same device) moves
//! the socket cursor to the end of its response, so the next live message
//! starts where the device stands.

use std::collections::BTreeMap;

use super::{SResult, Server, ServerStore};
use crate::protocol::SyncOk;
use crate::types::{AccountId, DeviceId, Seq};

#[derive(Clone, Debug, Default)]
pub struct LiveHub {
    sockets: BTreeMap<(AccountId, DeviceId), Seq>,
}

/// The cursor after a device applies a response.
pub fn end_cursor(ok: &SyncOk) -> Seq {
    ok.events.last().map_or(ok.from_cursor, |e| e.seq)
}

impl LiveHub {
    pub fn new() -> LiveHub {
        LiveHub::default()
    }

    pub fn open(&mut self, account: &AccountId, device: DeviceId, cursor: Seq) {
        self.sockets.insert((account.clone(), device), cursor);
    }

    pub fn close(&mut self, account: &AccountId, device: DeviceId) {
        self.sockets.remove(&(account.clone(), device));
    }

    pub fn is_open(&self, account: &AccountId, device: DeviceId) -> bool {
        self.sockets.contains_key(&(account.clone(), device))
    }

    /// Records that the device received a response ending at `cursor`.
    pub fn synced(&mut self, account: &AccountId, device: DeviceId, cursor: Seq) {
        if let Some(c) = self.sockets.get_mut(&(account.clone(), device)) {
            *c = cursor;
        }
    }

    /// Builds the live messages for every open socket of an account.
    pub fn poll<S: ServerStore>(
        &mut self,
        server: &mut Server<S>,
        account: &AccountId,
    ) -> SResult<Vec<(DeviceId, SyncOk)>> {
        let mut out = Vec::new();
        let keys: Vec<_> = self
            .sockets
            .keys()
            .filter(|(a, _)| a == account)
            .cloned()
            .collect();
        for k in keys {
            let from = self.sockets[&k];
            if let Some(msg) = server.live_message(account, k.1, from)? {
                self.sockets.insert(k.clone(), end_cursor(&msg));
                out.push((k.1, msg));
            }
        }
        Ok(out)
    }
}
