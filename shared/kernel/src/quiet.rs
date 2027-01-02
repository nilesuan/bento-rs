use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

use crate::{Clock, TimeDelta, Timestamp};

/// How often one event is logged, at most, by each process, where whoever
/// calls decides how often there is one: they must not decide how much is
/// logged too (ADR 0133, ADR 0137). The server's limits on requests keep as
/// quiet.
pub const LOG_EVERY: TimeDelta = TimeDelta::seconds(5);

/// When each event of a use case was last logged: see [`LOG_EVERY`]. The
/// clones of a use case share it, and so do two use cases that count the
/// same attempts.
///
/// An `Event` is a name, or several things that the code names, such as what
/// was refused and why. It is never anything that a request holds: each one
/// is kept for as long as the process runs.
#[derive(Clone)]
pub struct QuietPeriods<Event = &'static str> {
    clock: Arc<dyn Clock>,
    logged: Arc<Mutex<BTreeMap<Event, Timestamp>>>,
}

impl<Event: Ord + Copy> QuietPeriods<Event> {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            logged: Arc::default(),
        }
    }

    /// Whether to log `event` now: unless it was logged less than
    /// [`LOG_EVERY`] ago. A clock that was set back since does not keep it
    /// quiet until the time comes round again.
    pub fn is_due(&self, event: Event) -> bool {
        let now = self.clock.now();
        let mut logged = self.logged.lock().unwrap_or_else(PoisonError::into_inner);
        let due = logged
            .get(&event)
            .is_none_or(|last| (now - *last).abs() >= LOG_EVERY);
        if due {
            logged.insert(event, now);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clock that shows what it is set to.
    struct MovingClock(Mutex<Timestamp>);

    impl MovingClock {
        fn at(start: Timestamp) -> Self {
            Self(Mutex::new(start))
        }

        fn advance(&self, by: TimeDelta) {
            *self.0.lock().unwrap() += by;
        }
    }

    impl Clock for MovingClock {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap()
        }
    }

    #[test]
    fn an_event_is_due_once_in_a_while_and_each_event_apart() {
        let start = Timestamp::parse_from_rfc3339("2026-12-24T06:00:00Z").unwrap();
        let clock = Arc::new(MovingClock::at(start));
        let quiet = QuietPeriods::new(clock.clone());

        assert!(quiet.is_due("one"));
        assert!(!quiet.is_due("one"));
        assert!(!quiet.clone().is_due("one"), "a clone shares it");
        assert!(quiet.is_due("another"));
        clock.advance(LOG_EVERY - TimeDelta::milliseconds(1));
        assert!(!quiet.is_due("one"));
        clock.advance(TimeDelta::milliseconds(1));
        assert!(quiet.is_due("one"));
        assert!(!quiet.is_due("one"));
    }

    #[test]
    fn a_clock_set_back_does_not_keep_an_event_quiet_for_as_long() {
        let start = Timestamp::parse_from_rfc3339("2026-12-24T06:00:00Z").unwrap();
        let clock = Arc::new(MovingClock::at(start));
        let quiet = QuietPeriods::new(clock.clone());
        assert!(quiet.is_due("one"));

        clock.advance(-TimeDelta::hours(1));

        assert!(quiet.is_due("one"));
        assert!(!quiet.is_due("one"));
        clock.advance(LOG_EVERY);
        assert!(quiet.is_due("one"));
    }
}
