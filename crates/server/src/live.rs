//! Live channel (SYNC_DESIGN §8.7): `GET /v1/sync/live`.
//!
//! # Messages
//!
//! Every message is one binary WebSocket message in the wire format of §12:
//! CBOR, or a zstd frame of CBOR (recognized by the zstd magic number). Each
//! message is independent.
//!
//! - Client to server: a [`SyncRequest`], exactly as for `POST /v1/sync`.
//! - Server to client, reply: a [`SyncResponse`] (CBOR map whose key 0 is
//!   an integer), the same body as the `POST` response.
//! - Server to client, live push: a bare [`SyncOk`] (CBOR map whose key 0 is
//!   the epoch, a byte string), for `Device::handle_live`. The socket starts
//!   pushing after its first request, from the cursor where that response
//!   ended.
//!
//! The JWT is checked when the socket opens (`Authorization` header, or the
//! `access_token` query parameter for browsers). When it expires, the
//! server closes the socket with code 4001; the client opens a new one with
//! a new token.
//!
//! # Fan-out
//!
//! After each commit the server sends `NOTIFY inza_sync, '<key>'`, where
//! the key is a hash of the account ID ([`channel_key`]: an account ID can
//! be longer than a notification payload may be). A `LISTEN` task on
//! every server instance wakes the sockets of that account in its [`Hub`],
//! so this works with more than one instance. If `NOTIFY` fails after
//! retries, the sockets of this instance still get the change.
//!
//! # Limits
//!
//! - At most [`MAX_SOCKETS_PER_ACCOUNT`] sockets per account and instance;
//!   more get HTTP 429 (§9.7).
//! - The server pings every `ws_ping`; a socket that sends nothing, not
//!   even a pong, for three intervals is closed (a half-open connection).
//! - A message that the client does not take within `ws_send` closes the
//!   socket (see [`crate::config::Timeouts`]).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use inza_sync::protocol::{Message, SyncRequest, SyncResponse};
use inza_sync::server::live::end_cursor;
use inza_sync::types::{AccountId, DeviceId};
use inza_sync::wire::{self, CLOSE_TOKEN_EXPIRED, CONTENT_TYPE_CBOR, CONTENT_TYPE_CBOR_ZSTD};
use sqlx_postgres::PgListener;
use tokio::sync::broadcast;

use crate::app::AppState;
use crate::auth::AuthedSocket;

/// The Postgres notification channel.
pub const CHANNEL: &str = "inza_sync";

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Read buffer per socket; a larger message grows it.
const LIVE_READ_BUFFER: usize = 4 * 1024;

/// Open sockets of one account and instance.
pub const MAX_SOCKETS_PER_ACCOUNT: usize = 50;

/// The notification payload of an account: hex BLAKE3 of the account ID,
/// 32 characters.
pub fn channel_key(account: &AccountId) -> String {
    inza_sync::types::hex(&inza_sync::types::blake3_hash(account.0.as_bytes())[..16])
}

/// Open sockets of this instance.
#[derive(Default)]
pub struct Hub {
    /// By [`channel_key`].
    channels: Mutex<HashMap<String, broadcast::Sender<()>>>,
    /// Per open socket: the cursor up to which the device has events.
    cursors: Mutex<HashMap<(String, DeviceId), Arc<AtomicU64>>>,
    /// Open sockets per account.
    open: Arc<Mutex<HashMap<String, usize>>>,
}

/// One open socket of an account; dropping it frees the place.
pub struct SocketSlot {
    open: Arc<Mutex<HashMap<String, usize>>>,
    account: String,
}

impl Drop for SocketSlot {
    fn drop(&mut self) {
        let mut o = self.open.lock().unwrap();
        if let Some(n) = o.get_mut(&self.account) {
            *n -= 1;
            if *n == 0 {
                o.remove(&self.account);
            }
        }
    }
}

impl Hub {
    pub fn subscribe(&self, account: &AccountId) -> broadcast::Receiver<()> {
        let mut c = self.channels.lock().unwrap();
        c.entry(channel_key(account))
            .or_insert_with(|| broadcast::channel(16).0)
            .subscribe()
    }

    /// A place for one more socket of the account, if it has fewer than
    /// [`MAX_SOCKETS_PER_ACCOUNT`].
    pub fn open_socket(&self, account: &AccountId) -> Option<SocketSlot> {
        let mut o = self.open.lock().unwrap();
        let n = o.entry(account.0.clone()).or_default();
        if *n >= MAX_SOCKETS_PER_ACCOUNT {
            return None;
        }
        *n += 1;
        Some(SocketSlot {
            open: self.open.clone(),
            account: account.0.clone(),
        })
    }

    /// Open sockets of this instance.
    pub fn sockets(&self) -> usize {
        self.open.lock().unwrap().values().sum()
    }

    /// Wakes the sockets of an account, by [`channel_key`] (a notification
    /// payload).
    pub fn publish(&self, key: &str) {
        let mut c = self.channels.lock().unwrap();
        if let Some(tx) = c.get(key)
            && tx.send(()).is_err()
        {
            c.remove(key);
        }
    }

    /// Wakes the sockets of an account.
    pub fn publish_account(&self, account: &AccountId) {
        self.publish(&channel_key(account));
    }

    /// Wakes every socket (after the `LISTEN` connection was lost, when
    /// notifications may have been missed).
    pub fn publish_all(&self) {
        let mut c = self.channels.lock().unwrap();
        c.retain(|_, tx| tx.send(()).is_ok());
    }

    fn register(&self, account: &AccountId, device: DeviceId, cursor: u64) -> Arc<AtomicU64> {
        let a = Arc::new(AtomicU64::new(cursor));
        self.cursors
            .lock()
            .unwrap()
            .insert((account.0.clone(), device), a.clone());
        a
    }

    fn unregister(&self, account: &AccountId, device: DeviceId, cell: &Arc<AtomicU64>) {
        let mut c = self.cursors.lock().unwrap();
        let k = (account.0.clone(), device);
        if c.get(&k).is_some_and(|x| Arc::ptr_eq(x, cell)) {
            c.remove(&k);
        }
    }

    /// A `POST /v1/sync` of a device with an open socket moves the socket
    /// cursor to the end of the response, so the next push starts there.
    pub fn synced(&self, account: &AccountId, device: DeviceId, cursor: u64) {
        if let Some(c) = self
            .cursors
            .lock()
            .unwrap()
            .get(&(account.0.clone(), device))
        {
            c.store(cursor, Ordering::SeqCst);
        }
    }
}

/// Forwards Postgres notifications to the hub. Runs for the life of the
/// process; reconnects on failure.
pub async fn listen(pool: sqlx_postgres::PgPool, hub: Arc<Hub>) {
    loop {
        match PgListener::connect_with(&pool).await {
            Ok(mut l) => {
                if let Err(e) = l.listen(CHANNEL).await {
                    tracing::warn!("LISTEN failed: {e}");
                } else {
                    hub.publish_all();
                    loop {
                        match l.try_recv().await {
                            Ok(Some(n)) => hub.publish(n.payload()),
                            // The connection was lost and is reconnecting:
                            // notifications may be missing.
                            Ok(None) => hub.publish_all(),
                            Err(e) => {
                                tracing::warn!("LISTEN connection failed: {e}");
                                break;
                            }
                        }
                    }
                }
            }
            Err(e) => tracing::warn!("LISTEN connect failed: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// `GET /v1/sync/live`.
pub async fn live(
    State(st): State<AppState>,
    AuthedSocket(claims): AuthedSocket,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(slot) = st.hub().open_socket(&claims.account) else {
        return crate::app::error_response(inza_sync::server::ServerError::TooManyRequests {
            retry_after_ms: 10_000,
        });
    };
    // Small buffers: tungstenite's default is 128 KiB to read and 128 KiB
    // to write per socket, allocated up front or kept after the first
    // large message; with 1000 sockets that was over 100 MiB. A message
    // here is small and independent (§12), and each send is flushed.
    ws.read_buffer_size(LIVE_READ_BUFFER)
        .write_buffer_size(0)
        .max_message_size(crate::app::MAX_SYNC_BODY_BYTES)
        .max_frame_size(crate::app::MAX_SYNC_BODY_BYTES)
        .on_upgrade(move |socket| async move {
            run(st, claims.account, claims.exp, socket).await;
            drop(slot);
        })
}

/// Sends one message, or fails when the client does not take it within
/// `limit`.
async fn send(socket: &mut WebSocket, m: WsMessage, limit: Duration) -> bool {
    matches!(
        tokio::time::timeout(limit, socket.send(m)).await,
        Ok(Ok(()))
    )
}

fn decode_request(bytes: &[u8]) -> Result<SyncRequest, String> {
    let ct = if bytes.starts_with(&ZSTD_MAGIC) {
        CONTENT_TYPE_CBOR_ZSTD
    } else {
        CONTENT_TYPE_CBOR
    };
    wire::decode(ct, bytes).map_err(|e| e.to_string())
}

fn encode<M: Message>(m: &M) -> WsMessage {
    WsMessage::Binary(wire::encode(m).bytes.into())
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let m = WsMessage::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    }));
    let _ = tokio::time::timeout(Duration::from_secs(5), socket.send(m)).await;
}

async fn run(st: AppState, account: AccountId, exp: u64, mut socket: WebSocket) {
    let mut rx = st.hub().subscribe(&account);
    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let expiry = tokio::time::sleep(Duration::from_secs(exp.saturating_sub(now_s)));
    tokio::pin!(expiry);
    let t = st.timeouts();
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + t.ws_ping, t.ws_ping);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = tokio::time::Instant::now();
    // The device of this socket and its cursor, after its first request.
    let mut dev: Option<(DeviceId, Arc<AtomicU64>)> = None;
    loop {
        tokio::select! {
            _ = &mut expiry => {
                close(&mut socket, CLOSE_TOKEN_EXPIRED, "token expired").await;
                break;
            }
            _ = ping.tick() => {
                if heard.elapsed() >= t.ws_ping * 3 {
                    tracing::debug!(account = %account.0, "live socket silent; closing");
                    break;
                }
                if !send(&mut socket, WsMessage::Ping(Vec::new().into()), t.ws_send).await {
                    break;
                }
            }
            msg = socket.recv() => {
                heard = tokio::time::Instant::now();
                let bytes = match msg {
                    Some(Ok(WsMessage::Binary(b))) => b,
                    Some(Ok(WsMessage::Text(_))) => {
                        close(&mut socket, 1003, "binary messages only").await;
                        break;
                    }
                    Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => continue,
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                };
                let req = match decode_request(&bytes) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::debug!("bad live message: {e}");
                        close(&mut socket, 1007, "bad message").await;
                        break;
                    }
                };
                if dev.as_ref().is_some_and(|(d, _)| *d != req.device_id) {
                    close(&mut socket, 1008, "one device per socket").await;
                    break;
                }
                let resp = match st.sync(&account, req.clone()).await {
                    Ok(r) => r,
                    Err(e) => {
                        // 426, 429, 413, 400, 500: the client falls back to
                        // POST, which reports the status.
                        tracing::debug!("live request failed: {}", e.http_status());
                        close(&mut socket, 1011, "request failed; use POST /v1/sync").await;
                        break;
                    }
                };
                if let SyncResponse::Ok(ok) = &resp {
                    let end = end_cursor(ok);
                    match &dev {
                        Some((_, c)) => c.store(end, Ordering::SeqCst),
                        None => dev = Some((req.device_id, st.hub().register(&account, req.device_id, end))),
                    }
                }
                if !send(&mut socket, encode(&resp), t.ws_send).await {
                    break;
                }
            }
            r = rx.recv() => {
                if let Err(broadcast::error::RecvError::Closed) = r {
                    rx = st.hub().subscribe(&account);
                }
                let Some((device, cursor)) = &dev else { continue };
                let from = cursor.load(Ordering::SeqCst);
                let msg = st.live_message(account.clone(), *device, from).await;
                match msg {
                    Ok(Some(ok)) => {
                        // Only advance if no request moved the cursor meanwhile.
                        let _ = cursor.compare_exchange(from, end_cursor(&ok), Ordering::SeqCst, Ordering::SeqCst);
                        if !send(&mut socket, encode(&ok), t.ws_send).await {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => tracing::warn!("live message failed: {}", e.http_status()),
                }
            }
        }
    }
    if let Some((d, c)) = &dev {
        st.hub().unregister(&account, *d, c);
    }
}
