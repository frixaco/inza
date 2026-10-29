//! Basic identifiers and value types shared by every part of the crate.

use std::fmt;

/// Server sequence number (§3). `0` means "before the first event".
pub type Seq = u64;
/// Record type. The domain layer assigns these; values `>= 0xFF00` are
/// reserved by this crate (see [`CONFLICT_TYPE`], [`FSRS_PARAMS_TYPE`]).
pub type RecordType = u16;
/// Stable field ID inside a record type.
pub type FieldId = u32;
/// A 32-byte hash (BLAKE3 for event bodies and digests, SHA-256 for media).
pub type Hash = [u8; 32];

/// Record type of conflict records (§6.2).
pub const CONFLICT_TYPE: RecordType = 0xFFFF;
/// Record type of FSRS parameter records written by `fsrs_params_set`.
pub const FSRS_PARAMS_TYPE: RecordType = 0xFFFE;
/// Record types at or above this value are owned by the sync crate. Devices
/// cannot write them with `record_*` events.
pub const RESERVED_TYPES_START: RecordType = 0xFF00;

/// The server moves `head_seq` up by this amount at the first start on a new
/// epoch (§9.2).
pub const EPOCH_HEAD_JUMP: Seq = 1 << 40;

/// Device ID: a UUIDv7 (§3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub [u8; 16]);

impl DeviceId {
    /// Builds a UUIDv7 from a unix time in milliseconds and 10 random bytes.
    pub fn new_v7(unix_ms: i64, random: [u8; 10]) -> DeviceId {
        let ms = unix_ms.max(0) as u64;
        let u = uuid::Builder::from_unix_timestamp_millis(ms, &random).into_uuid();
        DeviceId(*u.as_bytes())
    }

    pub fn from_slice(b: &[u8]) -> Option<DeviceId> {
        Some(DeviceId(b.try_into().ok()?))
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", uuid::Uuid::from_bytes(self.0))
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Group ID (§5.3).
pub type GroupId = [u8; 16];

/// Event ID: `(device_id, device_seq)` (§3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct EventId {
    pub device: DeviceId,
    pub seq: u64,
}

impl EventId {
    pub fn new(device: DeviceId, seq: u64) -> EventId {
        EventId { device, seq }
    }

    pub fn to_bytes(&self) -> [u8; 24] {
        let mut b = [0u8; 24];
        b[..16].copy_from_slice(&self.device.0);
        b[16..].copy_from_slice(&self.seq.to_be_bytes());
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<EventId> {
        if b.len() != 24 {
            return None;
        }
        Some(EventId {
            device: DeviceId::from_slice(&b[..16])?,
            seq: u64::from_be_bytes(b[16..].try_into().ok()?),
        })
    }
}

/// Record ID. The domain layer chooses the bytes (a UTF-8 string or any
/// binary key). The sync crate only compares and hashes them.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RecordId(pub Vec<u8>);

impl RecordId {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl From<&str> for RecordId {
    fn from(s: &str) -> Self {
        RecordId(s.as_bytes().to_vec())
    }
}

impl From<String> for RecordId {
    fn from(s: String) -> Self {
        RecordId(s.into_bytes())
    }
}

impl From<Vec<u8>> for RecordId {
    fn from(b: Vec<u8>) -> Self {
        RecordId(b)
    }
}

impl From<&[u8]> for RecordId {
    fn from(b: &[u8]) -> Self {
        RecordId(b.to_vec())
    }
}

impl fmt::Debug for RecordId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match std::str::from_utf8(&self.0) {
            Ok(s) if s.chars().all(|c| !c.is_control()) => write!(f, "{s:?}"),
            _ => {
                for b in &self.0 {
                    write!(f, "{b:02x}")?;
                }
                Ok(())
            }
        }
    }
}

/// Record key: type plus ID.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct RecordKey {
    pub rtype: RecordType,
    pub id: RecordId,
}

impl RecordKey {
    pub fn new(rtype: RecordType, id: impl Into<RecordId>) -> RecordKey {
        RecordKey {
            rtype,
            id: id.into(),
        }
    }

    /// The digest bucket of this record: the first byte of the record ID
    /// hash (§9.1).
    pub fn bucket(&self) -> u8 {
        bucket_of(self.rtype, &self.id.0)
    }
}

/// First byte of `BLAKE3(record_type, record_id)`.
pub fn bucket_of(rtype: RecordType, id: &[u8]) -> u8 {
    let mut h = blake3::Hasher::new();
    h.update(&rtype.to_be_bytes());
    h.update(id);
    h.finalize().as_bytes()[0]
}

/// A field or record version. Confirmed state only holds `Seq`. A device's
/// local view holds `Event` for a change that is still in its outbox, and a
/// device uses `Event` as the base version when it edits a field again
/// before the server has given the first edit a `seq`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Version {
    Seq(Seq),
    Event(EventId),
}

impl Version {
    pub const ZERO: Version = Version::Seq(0);

    pub fn seq(&self) -> Option<Seq> {
        match self {
            Version::Seq(s) => Some(*s),
            Version::Event(_) => None,
        }
    }
}

/// Record status (§6.3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Status {
    Live = 0,
    Archived = 1,
    Deleted = 2,
}

impl Status {
    pub fn from_u8(v: u8) -> Option<Status> {
        Some(match v {
            0 => Status::Live,
            1 => Status::Archived,
            2 => Status::Deleted,
            _ => return None,
        })
    }
}

/// Server epoch (§9.2): derived from the Postgres system identifier and
/// timeline ID.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Epoch(pub [u8; 16]);

impl Epoch {
    /// Builds an epoch from a Postgres system identifier and timeline ID.
    pub fn from_postgres(system_identifier: u64, timeline_id: u32) -> Epoch {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&system_identifier.to_be_bytes());
        b[8..12].copy_from_slice(&timeline_id.to_be_bytes());
        Epoch(b)
    }
}

/// Account ID (opaque to the sync crate).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct AccountId(pub String);

pub fn blake3_hash(b: &[u8]) -> Hash {
    *blake3::hash(b).as_bytes()
}

pub fn sha256(b: &[u8]) -> Hash {
    use sha2::Digest;
    let out = sha2::Sha256::digest(b);
    let mut h = [0u8; 32];
    h.copy_from_slice(&out);
    h
}

pub fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}
