//! Time is always passed in; the crate never reads a clock.

use serde::{Deserialize, Serialize};

const SECS_PER_DAY: i64 = 86_400;

/// Unix seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Timestamp(pub i64);

impl Timestamp {
    /// Whole days from `a` to `b` (truncated toward zero; negative if `b` is earlier).
    pub fn days_between(a: Timestamp, b: Timestamp) -> i64 {
        (b.0 - a.0) / SECS_PER_DAY
    }

    pub fn plus_secs(self, s: i64) -> Timestamp {
        Timestamp(self.0 + s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_secs() {
        assert_eq!(
            Timestamp::days_between(Timestamp(0), Timestamp(86_400 * 3 + 5)),
            3
        );
        assert_eq!(Timestamp::days_between(Timestamp(86_400), Timestamp(0)), -1);
        assert_eq!(Timestamp(10).plus_secs(5), Timestamp(15));
    }
}
