//! Crash injection for tests and the simulation (§14).
//!
//! The device and the server call [`Faults::check`] at every point where a
//! real process can stop: inside a transaction (rolled back), before a
//! commit, and after a commit (the caller never learns the result).

use std::sync::{Arc, Mutex};

use crate::error::{Error, Result};

/// A small deterministic random number generator (xoshiro256**, seeded by
/// SplitMix64).
#[derive(Clone, Debug)]
pub struct Rng {
    s: [u64; 4],
}

impl Rng {
    pub fn new(seed: u64) -> Rng {
        let mut x = seed;
        let mut next = || {
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        Rng {
            s: [next(), next(), next(), next()],
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let r = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        r
    }

    /// Uniform in `0..n` (`n > 0`).
    pub fn below(&mut self, n: u64) -> u64 {
        ((self.next_u64() as u128 * n as u128) >> 64) as u64
    }

    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }

    /// True with probability `p`.
    pub fn chance(&mut self, p: f64) -> bool {
        ((self.next_u64() >> 11) as f64 / (1u64 << 53) as f64) < p
    }

    pub fn pick<'a, T>(&mut self, v: &'a [T]) -> Option<&'a T> {
        if v.is_empty() {
            None
        } else {
            Some(&v[self.below(v.len() as u64) as usize])
        }
    }

    pub fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0u8; N];
        for c in out.chunks_mut(8) {
            let r = self.next_u64().to_le_bytes();
            c.copy_from_slice(&r[..c.len()]);
        }
        out
    }
}

#[derive(Debug)]
struct Plan {
    rng: Rng,
    prob: f64,
    crashes: u64,
    /// Crash once at this point, after skipping this many passes of it.
    at: Option<(&'static str, u64)>,
}

/// Crash injection. The default injects nothing.
#[derive(Clone, Debug, Default)]
pub struct Faults(Option<Arc<Mutex<Plan>>>);

impl Faults {
    pub fn none() -> Faults {
        Faults(None)
    }

    /// Crashes at each check point with probability `prob`.
    pub fn random(seed: u64, prob: f64) -> Faults {
        Faults(Some(Arc::new(Mutex::new(Plan {
            rng: Rng::new(seed),
            prob,
            crashes: 0,
            at: None,
        }))))
    }

    /// Crashes one time, at the pass number `skip` (0: the first pass) of
    /// the check point `point`. Tests use it to crash at every point.
    pub fn at(point: &'static str, skip: u64) -> Faults {
        Faults(Some(Arc::new(Mutex::new(Plan {
            rng: Rng::new(0),
            prob: 0.0,
            crashes: 0,
            at: Some((point, skip)),
        }))))
    }

    pub fn set_prob(&self, prob: f64) {
        if let Some(p) = &self.0 {
            p.lock().unwrap().prob = prob;
        }
    }

    pub fn crashes(&self) -> u64 {
        self.0.as_ref().map_or(0, |p| p.lock().unwrap().crashes)
    }

    /// Returns `Err(Error::Crash(point))` when a crash is injected here.
    pub fn check(&self, point: &'static str) -> Result<()> {
        if let Some(p) = &self.0 {
            let mut p = p.lock().unwrap();
            if let Some((at, skip)) = p.at
                && at == point
            {
                if skip == 0 {
                    p.at = None;
                    p.crashes += 1;
                    return Err(Error::Crash(point));
                }
                p.at = Some((at, skip - 1));
            }
            let prob = p.prob;
            if prob > 0.0 && p.rng.chance(prob) {
                p.crashes += 1;
                return Err(Error::Crash(point));
            }
        }
        Ok(())
    }
}
