use crate::Timestamp;

/// The source of "now". Inject it instead of calling `Timestamp::now()` so tests
/// can pin time.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// The real clock, truncated to microseconds: the precision Postgres keeps,
/// so a value read back from the database equals the one written.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now().trunc_subsecs(6)
    }
}

/// A clock stopped at one instant. For tests.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_has_microsecond_precision() {
        assert_eq!(SystemClock.now().timestamp_subsec_nanos() % 1_000, 0);
    }
}
