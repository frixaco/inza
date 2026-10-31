//! Wire format (§12), size limits (§8.6), and client timing rules (§8.7,
//! §8.8, §9.7).

use std::io::Read;

use crate::error::{Error, Result};
use crate::protocol::Message;

/// Content type of an uncompressed body.
pub const CONTENT_TYPE_CBOR: &str = "application/vnd.inza.sync+cbor";
/// Content type of a zstd-compressed body.
pub const CONTENT_TYPE_CBOR_ZSTD: &str = "application/vnd.inza.sync+cbor+zstd";
/// A body of this size or more is compressed.
pub const COMPRESS_MIN_BYTES: usize = 256;
/// zstd level.
pub const ZSTD_LEVEL: i32 = 3;
/// The server stops decompression after this size and rejects the request.
pub const MAX_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;
/// A batch, and the events of a response, are at most this size before
/// compression.
pub const MAX_BATCH_BYTES: usize = 1024 * 1024;
/// Maximum events per batch.
pub const MAX_BATCH_EVENTS: usize = 10_000;
/// At most this many retired device IDs in one request (§9.4).
pub const MAX_RETIRED_IDS: usize = 1000;

/// WebSocket close code when the JWT expires (§8.1).
pub const CLOSE_TOKEN_EXPIRED: u16 = 4001;
/// Debounce after the last local change before the client sends (§8.7).
pub const DEBOUNCE_MS: u64 = 2_000;
/// Poll interval while the app is open and no socket is up (§8.8).
pub const POLL_INTERVAL_MS: u64 = 5 * 60 * 1000;

/// An encoded body with its content type.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Body {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

/// Encodes CBOR bytes for the wire: zstd level 3 at 256 bytes or more.
pub fn encode_bytes(cbor: Vec<u8>) -> Body {
    if cbor.len() >= COMPRESS_MIN_BYTES {
        let z = zstd::bulk::compress(&cbor, ZSTD_LEVEL).expect("zstd compression of a buffer");
        Body {
            content_type: CONTENT_TYPE_CBOR_ZSTD,
            bytes: z,
        }
    } else {
        Body {
            content_type: CONTENT_TYPE_CBOR,
            bytes: cbor,
        }
    }
}

/// Decodes a wire body to CBOR bytes, with the decompression limit.
pub fn decode_bytes(content_type: &str, bytes: &[u8]) -> Result<Vec<u8>> {
    match content_type {
        CONTENT_TYPE_CBOR => {
            if bytes.len() > MAX_DECOMPRESSED_BYTES {
                return Err(Error::Invalid("body too large".into()));
            }
            Ok(bytes.to_vec())
        }
        CONTENT_TYPE_CBOR_ZSTD => {
            let dec = zstd::stream::read::Decoder::with_buffer(bytes)
                .map_err(|e| Error::Decode(format!("zstd: {e}")))?;
            let mut out = Vec::new();
            dec.take(MAX_DECOMPRESSED_BYTES as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| Error::Decode(format!("zstd: {e}")))?;
            if out.len() > MAX_DECOMPRESSED_BYTES {
                return Err(Error::Invalid("body too large after decompression".into()));
            }
            Ok(out)
        }
        other => Err(Error::Invalid(format!("unknown content type {other}"))),
    }
}

pub fn encode<M: Message>(m: &M) -> Body {
    encode_bytes(m.to_cbor())
}

pub fn decode<M: Message>(content_type: &str, bytes: &[u8]) -> Result<M> {
    M::from_cbor(&decode_bytes(content_type, bytes)?)
}

/// The first bytes of a zstd frame.
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// The content type of a WebSocket message (§12: a message has no header,
/// so a zstd frame is recognized by its magic number; CBOR never starts
/// with it).
pub fn message_content_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&ZSTD_MAGIC) {
        CONTENT_TYPE_CBOR_ZSTD
    } else {
        CONTENT_TYPE_CBOR
    }
}

/// Exponential backoff with full jitter: 1 s base, 5 minute cap (§9.7).
#[derive(Clone, Copy, Debug, Default)]
pub struct Backoff {
    attempt: u32,
}

impl Backoff {
    pub const BASE_MS: u64 = 1_000;
    pub const CAP_MS: u64 = 5 * 60 * 1000;

    pub fn new() -> Backoff {
        Backoff { attempt: 0 }
    }

    /// The delay before the next attempt. `random` is a uniform random
    /// number. A `Retry-After` from the server raises the delay.
    pub fn next_delay(&mut self, random: u64, retry_after_ms: Option<u64>) -> u64 {
        let ceiling = Self::BASE_MS
            .saturating_mul(1u64 << self.attempt.min(30))
            .min(Self::CAP_MS);
        self.attempt = self.attempt.saturating_add(1);
        let d = random % (ceiling + 1);
        d.max(retry_after_ms.unwrap_or(0))
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    pub fn attempts(&self) -> u32 {
        self.attempt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_bodies_are_not_compressed() {
        let b = encode_bytes(vec![1; 255]);
        assert_eq!(b.content_type, CONTENT_TYPE_CBOR);
        let b = encode_bytes(vec![1; 256]);
        assert_eq!(b.content_type, CONTENT_TYPE_CBOR_ZSTD);
        assert!(b.bytes.len() < 256);
        assert_eq!(
            decode_bytes(b.content_type, &b.bytes).unwrap(),
            vec![1; 256]
        );
    }

    #[test]
    fn decompression_stops_at_limit() {
        let big = vec![0u8; MAX_DECOMPRESSED_BYTES + 10];
        let z = zstd::bulk::compress(&big, 3).unwrap();
        assert!(decode_bytes(CONTENT_TYPE_CBOR_ZSTD, &z).is_err());
        let z = zstd::bulk::compress(&big[..MAX_DECOMPRESSED_BYTES + 1], 3).unwrap();
        assert!(decode_bytes(CONTENT_TYPE_CBOR_ZSTD, &z).is_err());
        // Exactly the limit decodes.
        let z = zstd::bulk::compress(&big[..MAX_DECOMPRESSED_BYTES], 3).unwrap();
        assert_eq!(
            decode_bytes(CONTENT_TYPE_CBOR_ZSTD, &z).unwrap().len(),
            MAX_DECOMPRESSED_BYTES
        );
        assert!(decode_bytes(CONTENT_TYPE_CBOR, &big[..MAX_DECOMPRESSED_BYTES]).is_ok());
        assert!(decode_bytes(CONTENT_TYPE_CBOR, &big[..MAX_DECOMPRESSED_BYTES + 1]).is_err());
    }

    /// §9.7: the ceiling doubles from 1 s up to 5 minutes; a random number
    /// equal to the ceiling gives the ceiling (full jitter covers 0..=it).
    #[test]
    fn backoff_doubles_to_the_cap_and_resets() {
        let mut b = Backoff::new();
        let want = [
            1_000, 2_000, 4_000, 8_000, 16_000, 32_000, 64_000, 128_000, 256_000, 300_000, 300_000,
        ];
        for w in want {
            assert_eq!(b.next_delay(w, None), w);
        }
        // Full jitter: 0 is a possible delay at every attempt.
        assert_eq!(b.next_delay(0, None), 0);
        b.reset();
        assert_eq!(b.attempts(), 0);
        assert_eq!(b.next_delay(1_000, None), 1_000);
        assert_eq!(b.next_delay(2_000, None), 2_000);
    }

    #[test]
    fn backoff_is_capped() {
        let mut b = Backoff::new();
        for _ in 0..100 {
            assert!(b.next_delay(u64::MAX, None) <= Backoff::CAP_MS);
        }
        let mut b = Backoff::new();
        assert!(b.next_delay(u64::MAX, None) <= 1000);
        assert_eq!(b.next_delay(0, Some(7000)), 7000);
    }
}
