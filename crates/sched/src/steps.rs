//! Learning and relearning steps.

const DAY_SECS: u32 = 86_400;

/// Steps in seconds. Invalid entries (not finite, zero, or negative) are
/// dropped.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Steps(Vec<u32>);

impl Steps {
    pub(crate) fn from_minutes(mins: &[f32]) -> Self {
        Steps(
            mins.iter()
                .filter(|m| m.is_finite() && **m > 0.0)
                .map(|m| (m * 60.0).min(u32::MAX as f32) as u32)
                .filter(|s| *s > 0)
                .collect(),
        )
    }

    pub(crate) fn len(&self) -> u32 {
        self.0.len() as u32
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The index of the current step for a remaining count.
    fn index(&self, remaining: u32) -> usize {
        let len = self.0.len();
        len.saturating_sub(remaining as usize)
            .min(len.saturating_sub(1))
    }

    /// Again restarts at the first step.
    pub(crate) fn again(&self) -> Option<u32> {
        self.0.first().copied()
    }

    /// Hard repeats the current step. On the first step it is between the
    /// first and second step, so it differs from Again and Good.
    pub(crate) fn hard(&self, remaining: u32) -> Option<u32> {
        let idx = self.index(remaining);
        let current = *self.0.get(idx)?;
        if idx > 0 {
            return Some(current);
        }
        let secs = match self.0.get(1) {
            Some(next) => current.saturating_add(*next) / 2,
            // 50% more than Again, but at most one day more.
            None => (current.saturating_mul(3) / 2).min(current.saturating_add(DAY_SECS)),
        };
        Some(round_to_days_if_long(secs))
    }

    /// Good moves to the next step, or `None` to graduate.
    pub(crate) fn good(&self, remaining: u32) -> Option<u32> {
        self.0.get(self.index(remaining) + 1).copied()
    }

    pub(crate) fn remaining_after_good(&self, remaining: u32) -> u32 {
        (self.0.len().saturating_sub(self.index(remaining) + 1)) as u32
    }
}

/// Delays longer than a day are rounded to whole days, so the result does not
/// depend on the time of day.
fn round_to_days_if_long(secs: u32) -> u32 {
    if secs > DAY_SECS {
        ((secs as f32 / DAY_SECS as f32).round() as u32).saturating_mul(DAY_SECS)
    } else {
        secs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(
        mins: &[f32],
        remaining: u32,
        again: Option<u32>,
        hard: Option<u32>,
        good: Option<u32>,
    ) {
        let s = Steps::from_minutes(mins);
        assert_eq!(s.again(), again, "again {mins:?} {remaining}");
        assert_eq!(s.hard(remaining), hard, "hard {mins:?} {remaining}");
        assert_eq!(s.good(remaining), good, "good {mins:?} {remaining}");
    }

    #[test]
    fn delays() {
        check(&[10.0], 1, Some(600), Some(900), None);
        check(
            &[3.0 * 1440.0],
            1,
            Some(3 * DAY_SECS),
            Some(4 * DAY_SECS),
            None,
        );
        check(&[1.0, 10.0], 2, Some(60), Some(330), Some(600));
        check(&[1.0, 10.0], 1, Some(60), Some(600), None);
        check(&[1.0, 10.0, 100.0], 3, Some(60), Some(330), Some(600));
        check(&[1.0, 10.0, 100.0], 2, Some(60), Some(600), Some(6000));
        check(&[1.0, 10.0, 100.0], 1, Some(60), Some(6000), None);
        check(&[], 0, None, None, None);
    }

    #[test]
    fn invalid_steps_dropped() {
        assert_eq!(
            Steps::from_minutes(&[-1.0, 0.0, f32::NAN, 5.0]),
            Steps(vec![300])
        );
    }

    #[test]
    fn remaining() {
        let s = Steps::from_minutes(&[1.0, 10.0, 100.0]);
        assert_eq!(s.remaining_after_good(3), 2);
        assert_eq!(s.remaining_after_good(2), 1);
        assert_eq!(s.remaining_after_good(1), 0);
        // Out-of-range counts (steps changed in settings) stay in bounds.
        assert_eq!(s.remaining_after_good(9), 2);
        assert_eq!(s.good(0), None);
    }

    #[test]
    fn long_hard_delay_rounds_to_days() {
        assert_eq!(round_to_days_if_long(DAY_SECS - 1), DAY_SECS - 1);
        assert_eq!(round_to_days_if_long(DAY_SECS * 3 / 2), 2 * DAY_SECS);
    }
}
