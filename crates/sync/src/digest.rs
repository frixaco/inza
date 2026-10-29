//! Confirmed-state digest (§9.1).
//!
//! The digest is the sum, modulo 2^256, of one BLAKE3 term per item: each
//! field, tag, record status, conflict (a record), card event, remap, and
//! rejection. The account digest is the sum of 256 bucket digests. The
//! bucket is the first byte of the record ID hash (the card ID for card
//! events). A sum, unlike XOR, does not hide an item that is stored twice.

use std::fmt;

use crate::record::{CardEvent, Record, Rejection, Remap};
use crate::types::{
    EventId, Hash, RecordKey, RecordType, Status, Version, blake3_hash, bucket_of, hex,
};

/// Pseudo record type for the bucket of a rejection.
pub const REJECTION_TYPE: RecordType = 0xFFFD;

/// A 256-bit little-endian sum.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Digest(pub [u8; 32]);

impl Digest {
    pub const ZERO: Digest = Digest([0; 32]);

    fn limbs(b: &[u8; 32]) -> [u64; 4] {
        let mut l = [0u64; 4];
        for (i, x) in l.iter_mut().enumerate() {
            *x = u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        }
        l
    }

    fn store(&mut self, l: [u64; 4]) {
        for (i, x) in l.iter().enumerate() {
            self.0[i * 8..i * 8 + 8].copy_from_slice(&x.to_le_bytes());
        }
    }

    /// Adds a term, modulo 2^256.
    pub fn add(&mut self, t: &Hash) {
        let a = Self::limbs(&self.0);
        let b = Self::limbs(t);
        let mut out = [0u64; 4];
        let mut carry = false;
        for i in 0..4 {
            let (s1, c1) = a[i].overflowing_add(b[i]);
            let (s2, c2) = s1.overflowing_add(carry as u64);
            out[i] = s2;
            carry = c1 || c2;
        }
        self.store(out);
    }

    /// Subtracts a term, modulo 2^256.
    pub fn sub(&mut self, t: &Hash) {
        let a = Self::limbs(&self.0);
        let b = Self::limbs(t);
        let mut out = [0u64; 4];
        let mut borrow = false;
        for i in 0..4 {
            let (s1, c1) = a[i].overflowing_sub(b[i]);
            let (s2, c2) = s1.overflowing_sub(borrow as u64);
            out[i] = s2;
            borrow = c1 || c2;
        }
        self.store(out);
    }

    pub fn add_digest(&mut self, d: &Digest) {
        self.add(&d.0);
    }

    /// The account digest: the sum of the bucket digests.
    pub fn sum<'a>(buckets: impl IntoIterator<Item = &'a Digest>) -> Digest {
        let mut out = Digest::ZERO;
        for b in buckets {
            out.add_digest(b);
        }
        out
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({})", &hex(&self.0)[..16])
    }
}

struct Term(blake3::Hasher);

impl Term {
    fn new(tag: u8, rtype: RecordType, id: &[u8]) -> Term {
        let mut h = blake3::Hasher::new();
        h.update(b"inza-sync-digest-v1");
        h.update(&[tag]);
        h.update(&rtype.to_be_bytes());
        h.update(&(id.len() as u32).to_be_bytes());
        h.update(id);
        Term(h)
    }

    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.update(&v.to_be_bytes());
        self
    }

    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.update(&(b.len() as u32).to_be_bytes());
        self.0.update(b);
        self
    }

    fn version(&mut self, v: &Version) -> &mut Self {
        match v {
            Version::Seq(s) => {
                self.0.update(&[0]);
                self.0.update(&s.to_be_bytes());
            }
            Version::Event(e) => {
                self.0.update(&[1]);
                self.0.update(&e.to_bytes());
            }
        }
        self
    }

    fn event(&mut self, e: &Option<EventId>) -> &mut Self {
        match e {
            Some(e) => {
                self.0.update(&[1]);
                self.0.update(&e.to_bytes());
            }
            None => {
                self.0.update(&[0]);
            }
        }
        self
    }

    fn finish(&self) -> Hash {
        *self.0.finalize().as_bytes()
    }
}

/// The terms of one record: its status, each field, and each tag.
pub fn record_terms(key: &RecordKey, r: &Record) -> Vec<Hash> {
    let mut out = Vec::with_capacity(1 + r.fields.len() + r.tags.len());
    let st: u64 = match r.status {
        Status::Live => 0,
        Status::Archived => 1,
        Status::Deleted => 2,
    };
    out.push(
        Term::new(0, key.rtype, &key.id.0)
            .u64(st)
            .version(&r.version)
            .event(&r.last_event)
            .finish(),
    );
    for (fid, f) in &r.fields {
        out.push(
            Term::new(1, key.rtype, &key.id.0)
                .u64(*fid as u64)
                .version(&f.version)
                .event(&f.last_event)
                .bytes(&blake3_hash(&f.value))
                .finish(),
        );
    }
    for t in &r.tags {
        out.push(
            Term::new(2, key.rtype, &key.id.0)
                .bytes(t.as_bytes())
                .finish(),
        );
    }
    out
}

pub fn card_event_term(card_type: RecordType, e: &CardEvent) -> Hash {
    Term::new(3, card_type, &e.card.0)
        .bytes(&e.id.to_bytes())
        .u64(e.seq)
        .u64(e.kind.code() as u64)
        .u64(e.time as u64)
        .u64(e.grade as u64)
        .u64(e.duration_ms as u64)
        .bytes(&blake3_hash(&e.state_before))
        .bytes(&blake3_hash(&e.state))
        .u64(e.live as u64)
        .finish()
}

pub fn remap_term(card_type: RecordType, r: &Remap) -> Hash {
    Term::new(4, card_type, &r.old.0)
        .bytes(&r.new.0)
        .u64(r.seq)
        .finish()
}

pub fn rejection_term(r: &Rejection) -> Hash {
    Term::new(5, REJECTION_TYPE, &r.event.to_bytes())
        .u64(r.seq)
        .u64(r.kind as u64)
        .bytes(r.reason.as_bytes())
        .finish()
}

pub fn rejection_bucket(id: &EventId) -> u8 {
    bucket_of(REJECTION_TYPE, &id.to_bytes())
}

pub fn card_bucket(card_type: RecordType, card: &[u8]) -> u8 {
    bucket_of(card_type, card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sum_is_modular_and_order_free() {
        let a = blake3_hash(b"a");
        let b = blake3_hash(b"b");
        let mut d1 = Digest::ZERO;
        d1.add(&a);
        d1.add(&b);
        let mut d2 = Digest::ZERO;
        d2.add(&b);
        d2.add(&a);
        assert_eq!(d1, d2);
        d1.sub(&a);
        d1.sub(&b);
        assert_eq!(d1, Digest::ZERO);
        // An item stored twice changes the sum.
        let mut d3 = Digest::ZERO;
        d3.add(&a);
        d3.add(&a);
        assert_ne!(d3, Digest::ZERO);
        // Wrap-around.
        let mut m = Digest([0xff; 32]);
        let mut one = [0u8; 32];
        one[0] = 1;
        m.add(&one);
        assert_eq!(m, Digest::ZERO);
        m.sub(&one);
        assert_eq!(m, Digest([0xff; 32]));
    }
}
