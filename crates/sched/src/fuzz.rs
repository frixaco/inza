//! Deterministic interval fuzz. The seed depends only on the card ID and
//! its review count, so the same answer gives the same interval on every
//! device, and the result can be stored in the review event.

/// FNV-1a over bytes, then a SplitMix64 finalizer. Stable on every platform.
pub(crate) fn hash_bytes(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &b in *part {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        // Separate parts so ("ab", "c") and ("a", "bc") differ.
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    mix(h)
}

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// A value in `0.0..1.0` from a hash.
pub(crate) fn unit(h: u64) -> f32 {
    (h >> 40) as f32 / (1u64 << 24) as f32
}

/// The fuzz seed for a card at a given number of reps (before the answer).
pub fn fuzz_seed(card_id: &str, reps: u32) -> u64 {
    hash_bytes(&[card_id.as_bytes(), &reps.to_le_bytes()])
}

/// A fuzz factor in `0.0..1.0` from a seed.
pub fn fuzz_factor(seed: u64) -> f32 {
    unit(mix(seed))
}

/// A second, independent factor for learning-step fuzz.
pub(crate) fn learning_fuzz_factor(seed: u64) -> f32 {
    unit(mix(seed ^ 0x5bd1_e995_5bd1_e995))
}

/// How many days of fuzz to allow in each direction. Short intervals get
/// none; longer ones get 1 day plus a share of the days in each range
/// (15% of days 2.5–7, 10% of days 7–20, 5% beyond 20), as in Anki.
fn fuzz_delta(interval: f32) -> f32 {
    if interval < 2.5 {
        return 0.0;
    }
    let share = |start: f32, end: f32, factor: f32| (interval.min(end) - start).max(0.0) * factor;
    1.0 + share(2.5, 7.0, 0.15) + share(7.0, 20.0, 0.10) + share(20.0, f32::MAX, 0.05)
}

/// The fuzz range of an interval, kept within `minimum..=maximum`. When the
/// range would be a single day above 2 days, it is widened by one day.
pub(crate) fn fuzz_range(interval: f32, minimum: u32, maximum: u32) -> (u32, u32) {
    let minimum = minimum.min(maximum);
    let interval = interval.clamp(minimum as f32, maximum as f32);
    let delta = fuzz_delta(interval);
    let lower = ((interval - delta).round() as u32).clamp(minimum, maximum);
    let mut upper = ((interval + delta).round() as u32).clamp(minimum, maximum);
    if upper == lower && upper > 2 && upper < maximum {
        upper = lower + 1;
    }
    (lower, upper)
}

/// Pick a day from the fuzz range with `factor`.
pub(crate) fn fuzzed_interval(factor: f32, interval: f32, minimum: u32, maximum: u32) -> u32 {
    let (lower, upper) = fuzz_range(interval, minimum, maximum);
    let span = (upper - lower + 1) as f32;
    (lower + (factor * span).floor() as u32).min(upper)
}

/// The smallest interval fuzz may produce for a passing review, so that
/// fuzz never shrinks an interval that did not shrink by itself.
pub(crate) fn minimum_passing_interval(interval: f32, previous: u32, maximum: u32) -> u32 {
    let rounded = interval.round() as u32;
    let (_, upper) = fuzz_range(interval, 1, maximum);
    if rounded > previous {
        previous + 1
    } else if previous <= upper {
        previous
    } else {
        // The interval shrank, for example after new parameters.
        0
    }
}

/// Learning-step fuzz: up to 25% more, at most 5 minutes.
pub(crate) fn fuzzed_learning_secs(seed: u64, secs: u32) -> u32 {
    let extra = ((secs as f32 * 0.25).floor() as u32).min(300);
    secs + (learning_fuzz_factor(seed) * extra as f32).floor() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_is_stable_and_distinct() {
        assert_eq!(fuzz_seed("card-1", 3), fuzz_seed("card-1", 3));
        assert_ne!(fuzz_seed("card-1", 3), fuzz_seed("card-1", 4));
        assert_ne!(fuzz_seed("card-1", 3), fuzz_seed("card-2", 3));
        // Pinned value: changing the hash changes every stored schedule's
        // reproducibility, so it must be deliberate.
        assert_eq!(fuzz_seed("", 0), 6_755_500_748_640_720_685);
        assert_eq!(fuzz_seed("card-1", 3), 15_778_640_400_887_018_123);
        assert_eq!(fuzz_factor(fuzz_seed("card-1", 3)), 0.640_122_65);
    }

    #[test]
    fn factors_are_spread() {
        let mut buckets = [0u32; 10];
        for i in 0..10_000 {
            let f = fuzz_factor(fuzz_seed(&format!("c{i}"), 0));
            buckets[(f * 10.0) as usize] += 1;
        }
        for b in buckets {
            assert!((800..1200).contains(&b), "{buckets:?}");
        }
    }

    #[test]
    fn ranges() {
        assert_eq!(fuzz_range(1.0, 1, 100), (1, 1));
        assert_eq!(fuzz_range(2.0, 1, 100), (2, 2));
        assert_eq!(fuzz_range(3.0, 1, 100), (2, 4));
        assert_eq!(fuzz_range(10.0, 1, 100), (8, 12));
        // 1 + 4.5 × 0.15 + 13 × 0.10 + 80 × 0.05 = 6.975 days each way.
        assert_eq!(fuzz_range(100.0, 1, 36_500), (93, 107));
        // Kept within bounds.
        assert_eq!(fuzz_range(100.0, 1, 100), (93, 100));
        // The interval is raised to the minimum before the range is taken.
        assert_eq!(fuzz_range(10.0, 11, 100), (11, 13));
    }

    #[test]
    fn fuzzed_interval_covers_range() {
        assert_eq!(fuzzed_interval(0.0, 10.0, 1, 100), 8);
        assert_eq!(fuzzed_interval(0.999, 10.0, 1, 100), 12);
        assert_eq!(fuzzed_interval(0.5, 1.0, 1, 100), 1);
    }

    #[test]
    fn learning_fuzz_bounds() {
        for i in 0..1000 {
            let s = fuzzed_learning_secs(i, 600);
            assert!((600..750).contains(&s));
            let s = fuzzed_learning_secs(i, 86_000);
            assert!((86_000..86_300).contains(&s));
        }
        assert_eq!(fuzzed_learning_secs(5, 3), 3);
    }
}
