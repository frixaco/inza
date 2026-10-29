//! Small helpers around `ciborium::Value` for maps with integer keys.
//!
//! Every message and event body of the protocol is a CBOR map with integer
//! keys (§5.1, §12). Decoders ignore keys that they do not know, so a newer
//! peer can add keys.

use ciborium::value::{Integer, Value};

use crate::error::{Result, decode_err};
use crate::types::{DeviceId, EventId, Hash, RecordId, RecordKey, Version};

/// Maximum nesting depth accepted by the decoder.
const MAX_DEPTH: usize = 64;

/// Encodes a value to bytes.
pub fn to_bytes(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(v, &mut out).expect("writing CBOR to a Vec cannot fail");
    out
}

/// Decodes exactly one CBOR item that spans all of `bytes`.
pub fn from_bytes(bytes: &[u8]) -> Result<Value> {
    let mut rd = bytes;
    let v: Value = ciborium::de::from_reader_with_recursion_limit(&mut rd, MAX_DEPTH)
        .map_err(|e| decode_err(format!("cbor: {e}")))?;
    if !rd.is_empty() {
        return Err(decode_err("trailing bytes after CBOR item"));
    }
    Ok(v)
}

/// Checks that the CBOR item at the start of `bytes` has at most `max` data
/// items (every header counts: map keys, array elements, tags, chunks),
/// without allocating. A decoded `Value` takes tens of bytes per item, so a
/// 16 MiB body of one-byte items would take gigabytes; a decoder of a
/// message with a known shape refuses such a body first.
pub fn check_items(bytes: &[u8], max: usize) -> Result<()> {
    // Per open container: the items still expected (`None`: indefinite,
    // until a break).
    let mut open: Vec<Option<u64>> = Vec::new();
    let mut pos = 0usize;
    let mut items = 0usize;
    loop {
        let Some(&ib) = bytes.get(pos) else {
            return Err(decode_err("cbor: truncated item"));
        };
        pos += 1;
        let (major, ai) = (ib >> 5, ib & 0x1f);
        if ib == 0xff {
            // A break closes the innermost indefinite container.
            match open.pop() {
                Some(None) => {}
                _ => return Err(decode_err("cbor: unexpected break")),
            }
        } else {
            items += 1;
            if items > max {
                return Err(decode_err(format!("cbor: more than {max} items")));
            }
            let arg = match ai {
                0..=23 => Some(ai as u64),
                24..=27 => {
                    let n = 1usize << (ai - 24);
                    let b = bytes
                        .get(pos..pos + n)
                        .ok_or_else(|| decode_err("cbor: truncated header"))?;
                    pos += n;
                    Some(b.iter().fold(0u64, |a, x| (a << 8) | *x as u64))
                }
                31 if matches!(major, 2..=5) => None,
                _ => return Err(decode_err("cbor: invalid header")),
            };
            let rest = (bytes.len() - pos) as u64;
            let children = match (major, arg) {
                (0 | 1 | 7, _) => 0,
                (2 | 3, Some(len)) => {
                    if len > rest {
                        return Err(decode_err("cbor: truncated string"));
                    }
                    pos += len as usize;
                    0
                }
                (6, _) => 1,
                (2..=5, None) => {
                    if open.len() >= MAX_DEPTH {
                        return Err(decode_err("cbor: nested too deep"));
                    }
                    open.push(None);
                    continue;
                }
                // Every item takes at least one byte.
                (4, Some(n)) if n <= rest => n,
                (5, Some(n)) if n <= rest / 2 => 2 * n,
                _ => return Err(decode_err("cbor: truncated container")),
            };
            if children > 0 {
                if open.len() >= MAX_DEPTH {
                    return Err(decode_err("cbor: nested too deep"));
                }
                open.push(Some(children));
                continue;
            }
        }
        // One item is complete: count it against its containers.
        loop {
            match open.last_mut() {
                None => return Ok(()),
                Some(None) => break,
                Some(Some(n)) => {
                    *n -= 1;
                    if *n > 0 {
                        break;
                    }
                    open.pop();
                }
            }
        }
    }
}

/// Builder for a map with integer keys. Entries are written in the order of
/// the calls; callers use increasing keys.
#[derive(Default)]
pub struct MapW(Vec<(Value, Value)>);

impl MapW {
    pub fn new() -> MapW {
        MapW(Vec::new())
    }

    pub fn v(mut self, k: u64, v: Value) -> MapW {
        self.0.push((Value::Integer(k.into()), v));
        self
    }

    pub fn u(self, k: u64, v: u64) -> MapW {
        self.v(k, Value::Integer(v.into()))
    }

    pub fn i(self, k: u64, v: i64) -> MapW {
        self.v(k, Value::Integer(v.into()))
    }

    pub fn b(self, k: u64, v: &[u8]) -> MapW {
        self.v(k, Value::Bytes(v.to_vec()))
    }

    pub fn t(self, k: u64, v: &str) -> MapW {
        self.v(k, Value::Text(v.to_string()))
    }

    pub fn bool(self, k: u64, v: bool) -> MapW {
        self.v(k, Value::Bool(v))
    }

    /// Writes the key only when `v` is `Some`.
    pub fn opt(self, k: u64, v: Option<Value>) -> MapW {
        match v {
            Some(v) => self.v(k, v),
            None => self,
        }
    }

    /// Writes the key only when `v` is true.
    pub fn flag(self, k: u64, v: bool) -> MapW {
        if v { self.bool(k, true) } else { self }
    }

    /// Writes the array only when it is not empty.
    pub fn arr(self, k: u64, v: Vec<Value>) -> MapW {
        if v.is_empty() {
            self
        } else {
            self.v(k, Value::Array(v))
        }
    }

    pub fn build(self) -> Value {
        Value::Map(self.0)
    }
}

/// The most integer keys a protocol map has. Messages have fewer than 16,
/// so a larger map is refused before its keys are compared.
const MAX_MAP_KEYS: usize = 64;

/// Reader for a map with integer keys.
pub struct MapR {
    entries: Vec<(u64, Value)>,
}

impl MapR {
    pub fn new(v: Value) -> Result<MapR> {
        let Value::Map(m) = v else {
            return Err(decode_err("expected map"));
        };
        if m.len() > MAX_MAP_KEYS {
            return Err(decode_err(format!(
                "map has {} keys, more than {MAX_MAP_KEYS}",
                m.len()
            )));
        }
        let mut entries = Vec::with_capacity(m.len());
        for (k, v) in m {
            // Unknown non-integer keys are ignored as well.
            if let Value::Integer(i) = k
                && let Ok(k) = u64::try_from(i)
            {
                if entries.iter().any(|(e, _)| *e == k) {
                    return Err(decode_err(format!("duplicate key {k}")));
                }
                entries.push((k, v));
            }
        }
        Ok(MapR { entries })
    }

    pub fn get(&self, k: u64) -> Option<&Value> {
        self.entries.iter().find(|(e, _)| *e == k).map(|(_, v)| v)
    }

    pub fn take(&mut self, k: u64) -> Option<Value> {
        let i = self.entries.iter().position(|(e, _)| *e == k)?;
        Some(self.entries.swap_remove(i).1)
    }

    pub fn req(&mut self, k: u64) -> Result<Value> {
        self.take(k)
            .ok_or_else(|| decode_err(format!("missing key {k}")))
    }

    pub fn u64(&mut self, k: u64) -> Result<u64> {
        as_u64(&self.req(k)?)
    }

    pub fn opt_u64(&mut self, k: u64) -> Result<Option<u64>> {
        self.take(k).map(|v| as_u64(&v)).transpose()
    }

    pub fn i64(&mut self, k: u64) -> Result<i64> {
        as_i64(&self.req(k)?)
    }

    pub fn opt_i64(&mut self, k: u64) -> Result<Option<i64>> {
        self.take(k).map(|v| as_i64(&v)).transpose()
    }

    pub fn bytes(&mut self, k: u64) -> Result<Vec<u8>> {
        as_bytes(self.req(k)?)
    }

    pub fn opt_bytes(&mut self, k: u64) -> Result<Option<Vec<u8>>> {
        self.take(k).map(as_bytes).transpose()
    }

    pub fn text(&mut self, k: u64) -> Result<String> {
        as_text(self.req(k)?)
    }

    pub fn opt_text(&mut self, k: u64) -> Result<Option<String>> {
        self.take(k).map(as_text).transpose()
    }

    pub fn flag(&mut self, k: u64) -> Result<bool> {
        match self.take(k) {
            None => Ok(false),
            Some(Value::Bool(b)) => Ok(b),
            Some(_) => Err(decode_err(format!("key {k}: expected bool"))),
        }
    }

    /// An array; a missing key is an empty array.
    pub fn arr(&mut self, k: u64) -> Result<Vec<Value>> {
        match self.take(k) {
            None => Ok(Vec::new()),
            Some(Value::Array(a)) => Ok(a),
            Some(_) => Err(decode_err(format!("key {k}: expected array"))),
        }
    }

    pub fn hash(&mut self, k: u64) -> Result<Hash> {
        as_hash(self.req(k)?)
    }

    pub fn opt_hash(&mut self, k: u64) -> Result<Option<Hash>> {
        self.take(k).map(as_hash).transpose()
    }
}

pub fn as_u64(v: &Value) -> Result<u64> {
    match v {
        Value::Integer(i) => u64::try_from(*i).map_err(|_| decode_err("expected unsigned integer")),
        _ => Err(decode_err("expected integer")),
    }
}

pub fn as_i64(v: &Value) -> Result<i64> {
    match v {
        Value::Integer(i) => i64::try_from(*i).map_err(|_| decode_err("integer out of range")),
        _ => Err(decode_err("expected integer")),
    }
}

pub fn as_bytes(v: Value) -> Result<Vec<u8>> {
    match v {
        Value::Bytes(b) => Ok(b),
        _ => Err(decode_err("expected byte string")),
    }
}

pub fn as_text(v: Value) -> Result<String> {
    match v {
        Value::Text(t) => Ok(t),
        _ => Err(decode_err("expected text")),
    }
}

pub fn as_array(v: Value) -> Result<Vec<Value>> {
    match v {
        Value::Array(a) => Ok(a),
        _ => Err(decode_err("expected array")),
    }
}

pub fn as_hash(v: Value) -> Result<Hash> {
    let b = as_bytes(v)?;
    b.try_into()
        .map_err(|_| decode_err("expected 32-byte hash"))
}

pub fn uint(v: u64) -> Value {
    Value::Integer(Integer::from(v))
}

pub fn int(v: i64) -> Value {
    Value::Integer(Integer::from(v))
}

pub fn bytes(b: &[u8]) -> Value {
    Value::Bytes(b.to_vec())
}

pub fn device_id(v: Value) -> Result<DeviceId> {
    let b = as_bytes(v)?;
    DeviceId::from_slice(&b).ok_or_else(|| decode_err("expected 16-byte device id"))
}

/// An event ID as `[device_id, device_seq]`.
pub fn event_id_value(id: &EventId) -> Value {
    Value::Array(vec![bytes(&id.device.0), uint(id.seq)])
}

pub fn event_id(v: Value) -> Result<EventId> {
    let a = as_array(v)?;
    let [d, s]: [Value; 2] = a
        .try_into()
        .map_err(|_| decode_err("event id: expected 2 items"))?;
    Ok(EventId {
        device: device_id(d)?,
        seq: as_u64(&s)?,
    })
}

/// A version as an integer `seq`, or as an event ID array.
pub fn version_value(v: &Version) -> Value {
    match v {
        Version::Seq(s) => uint(*s),
        Version::Event(e) => event_id_value(e),
    }
}

pub fn version(v: Value) -> Result<Version> {
    match v {
        Value::Integer(_) => Ok(Version::Seq(as_u64(&v)?)),
        Value::Array(_) => Ok(Version::Event(event_id(v)?)),
        _ => Err(decode_err("expected version")),
    }
}

pub fn record_id(v: Value) -> Result<RecordId> {
    Ok(RecordId(as_bytes(v)?))
}

pub fn key_value(k: &RecordKey) -> Value {
    Value::Array(vec![uint(k.rtype as u64), bytes(&k.id.0)])
}

pub fn key(v: Value) -> Result<RecordKey> {
    let a = as_array(v)?;
    let [t, i]: [Value; 2] = a
        .try_into()
        .map_err(|_| decode_err("record key: expected 2 items"))?;
    let rtype = u16::try_from(as_u64(&t)?).map_err(|_| decode_err("record type out of range"))?;
    Ok(RecordKey {
        rtype,
        id: record_id(i)?,
    })
}

pub fn u16v(v: &Value) -> Result<u16> {
    u16::try_from(as_u64(v)?).map_err(|_| decode_err("expected u16"))
}

pub fn u32v(v: &Value) -> Result<u32> {
    u32::try_from(as_u64(v)?).map_err(|_| decode_err("expected u32"))
}

/// Encodes a plain value (for field values built by this crate).
pub fn enc(v: Value) -> Vec<u8> {
    to_bytes(&v)
}
