//! The live socket (SYNC_DESIGN §8.7): one WebSocket on
//! `GET /v1/sync/live` while the app is open. This module is only the
//! transport; the sync worker (sync.rs) decides what to send and applies
//! what arrives with the core (`Store::live_request`,
//! `Store::live_message`).
//!
//! The socket is blocking and lives on the sync thread. The worker polls it
//! between triggers: a read waits at most [`POLL`], so a push reaches the
//! store within a few milliseconds of its arrival.
//!
//! A socket can die without a close: a router drops the connection, a
//! laptop sleeps, a proxy stops forwarding (half-open). The socket sends a
//! ping after [`PING_AFTER`] without traffic and counts as dead after
//! [`DEAD_AFTER`] without any frame from the server.

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use inza_core::sync::wire::{self, CLOSE_TOKEN_EXPIRED};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// How long one poll waits for a frame.
pub const POLL: Duration = Duration::from_millis(1);

/// A ping after this long without traffic.
pub const PING_AFTER: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(15)
};

/// No frame from the server for this long: the socket is dead.
pub const DEAD_AFTER: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(40)
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Opening handshake, and each write.
const IO_TIMEOUT: Duration = Duration::from_secs(15);

/// Why the socket is gone.
#[derive(Debug, PartialEq, Eq)]
pub enum Closed {
    /// The server closed it with 4001: open a new one with a new token.
    TokenExpired,
    /// Anything else: the network, the server, a dead socket.
    Failed(String),
}

pub struct Live {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
    /// The last frame from the server.
    last_rx: Instant,
    /// The last frame to the server.
    last_tx: Instant,
    /// The last poll. The worker does not poll while a `POST` or a media
    /// transfer runs; frames wait in the socket buffer meanwhile.
    last_poll: Instant,
}

/// The socket URL for a server base URL (`http` becomes `ws`).
pub fn url(server: &str) -> String {
    let base = server.trim_end_matches('/');
    let ws = match base.strip_prefix("https://") {
        Some(rest) => format!("wss://{rest}"),
        None => format!("ws://{}", base.trim_start_matches("http://")),
    };
    format!("{ws}/v1/sync/live")
}

impl Live {
    /// Opens the socket with a JWT. An HTTP 401 at the handshake (a token
    /// the server no longer takes) is [`Closed::TokenExpired`].
    pub fn connect(server: &str, token: &str) -> Result<Live, Closed> {
        // Both rustls providers can be compiled in with the rest of the
        // workspace; pick the one reqwest uses. An error means one is set.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let failed = |e: String| Closed::Failed(e);
        let mut req = url(server)
            .into_client_request()
            .map_err(|e| failed(format!("live socket URL: {e}")))?;
        let auth = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|e| failed(format!("live socket token: {e}")))?;
        req.headers_mut().insert("authorization", auth);
        let host = req.uri().host().unwrap_or_default().to_string();
        let port = req
            .uri()
            .port_u16()
            .unwrap_or(if req.uri().scheme_str() == Some("wss") {
                443
            } else {
                80
            });
        let addrs = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| failed(format!("live socket: {e}")))?;
        let mut last = String::from("no address");
        let stream = addrs
            .into_iter()
            .find_map(
                |a| match TcpStream::connect_timeout(&a, CONNECT_TIMEOUT) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        last = e.to_string();
                        None
                    }
                },
            )
            .ok_or_else(|| failed(format!("live socket: {last}")))?;
        let _ = stream.set_nodelay(true);
        stream
            .set_read_timeout(Some(IO_TIMEOUT))
            .and_then(|_| stream.set_write_timeout(Some(IO_TIMEOUT)))
            .map_err(|e| failed(e.to_string()))?;
        let tcp = stream.try_clone().map_err(|e| failed(e.to_string()))?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(wire::MAX_DECOMPRESSED_BYTES + 64 * 1024));
        let (ws, _) = tungstenite::client_tls_with_config(req, stream, Some(config), None)
            .map_err(|e| match e {
                tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))
                    if r.status() == 401 =>
                {
                    Closed::TokenExpired
                }
                e => failed(format!("live socket: {e}")),
            })?;
        // From now on a read only waits for one poll.
        tcp.set_read_timeout(Some(POLL))
            .map_err(|e| failed(e.to_string()))?;
        let now = Instant::now();
        Ok(Live {
            ws,
            last_rx: now,
            last_tx: now,
            last_poll: now,
        })
    }

    /// Sends one binary message.
    pub fn send(&mut self, bytes: Vec<u8>) -> Result<(), Closed> {
        self.ws
            .send(Message::Binary(bytes.into()))
            .map_err(|e| Closed::Failed(format!("live socket: {e}")))?;
        self.last_tx = Instant::now();
        Ok(())
    }

    /// The next binary message, if one arrived. Pings the server when the
    /// socket is quiet, and reports a socket that stopped answering.
    pub fn poll(&mut self) -> Result<Option<Vec<u8>>, Closed> {
        // After a long pause (the worker was busy) the server had no ping
        // to answer: the dead-socket time starts again.
        if self.last_poll.elapsed() >= PING_AFTER {
            self.last_rx = Instant::now();
        }
        self.last_poll = Instant::now();
        loop {
            match self.ws.read() {
                Ok(msg) => {
                    self.last_rx = Instant::now();
                    match msg {
                        Message::Binary(b) => return Ok(Some(b.into())),
                        Message::Close(frame) => {
                            return Err(match frame {
                                Some(f) if u16::from(f.code) == CLOSE_TOKEN_EXPIRED => {
                                    Closed::TokenExpired
                                }
                                Some(f) => Closed::Failed(format!(
                                    "the server closed the live socket ({}: {})",
                                    u16::from(f.code),
                                    f.reason
                                )),
                                None => Closed::Failed("the server closed the live socket".into()),
                            });
                        }
                        // Pongs, and pings (tungstenite answers them).
                        _ => continue,
                    }
                }
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    break;
                }
                Err(e) => return Err(Closed::Failed(format!("live socket: {e}"))),
            }
        }
        let quiet = self.last_rx.max(self.last_tx).elapsed();
        if self.last_rx.elapsed() >= DEAD_AFTER {
            return Err(Closed::Failed(
                "the live socket stopped answering".into(),
            ));
        }
        if quiet >= PING_AFTER {
            self.ws
                .send(Message::Ping(Vec::new().into()))
                .map_err(|e| Closed::Failed(format!("live socket: {e}")))?;
            self.last_tx = Instant::now();
        }
        Ok(None)
    }

    /// Closes the socket (best effort; the server sees the TCP close).
    pub fn close(mut self) {
        let _ = self.ws.close(None);
        let _ = self.ws.flush();
    }
}

/// Whether a live message answers a request: a `SyncResponse` is a CBOR
/// map whose key 0 is an integer; a push (a bare `SyncOk`) has the epoch, a
/// byte string, at key 0 (crates/server/src/live.rs).
pub fn is_reply(bytes: &[u8]) -> bool {
    let Ok(b) = wire::decode_bytes(wire::message_content_type(bytes), bytes) else {
        return false;
    };
    // A map (major type 5); its length is in the first byte up to 23,
    // else in the next 1, 2, 4, or 8 bytes; 0xbf is an indefinite map.
    let Some(&first) = b.first() else {
        return false;
    };
    if first >> 5 != 5 {
        return false;
    }
    let at = match first & 0x1f {
        0..=23 | 31 => 1,
        n @ 24..=27 => 1 + (1usize << (n - 24)),
        _ => return false,
    };
    b.get(at) == Some(&0x00) && b.get(at + 1).is_some_and(|v| v >> 5 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_urls_follow_the_server_scheme() {
        assert_eq!(
            url("http://127.0.0.1:8080/"),
            "ws://127.0.0.1:8080/v1/sync/live"
        );
        assert_eq!(
            url("https://inza.example"),
            "wss://inza.example/v1/sync/live"
        );
    }

    #[test]
    fn a_reply_has_an_integer_at_key_zero_and_a_push_bytes() {
        // {0: 0, 1: ...}: a SyncResponse tag.
        assert!(is_reply(&[0xa2, 0x00, 0x00, 0x01, 0x01]));
        // {0: h'01'}: a push starts with the epoch.
        assert!(!is_reply(&[0xa2, 0x00, 0x41, 0x01, 0x01, 0x01]));
        // A map with 24 entries has its length in the next byte.
        let mut long = vec![0xb8, 24, 0x00, 0x05];
        long.extend([0x01; 46]);
        assert!(is_reply(&long));
        // A zstd frame of the reply.
        let z = wire::encode_bytes(
            [vec![0xa2, 0x00, 0x00, 0x01, 0x58, 0xff], vec![7; 255]].concat(),
        );
        assert_eq!(z.content_type, wire::CONTENT_TYPE_CBOR_ZSTD);
        assert!(is_reply(&z.bytes));
        assert!(!is_reply(&[]));
    }
}
