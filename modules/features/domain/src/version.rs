use std::fmt;

use kernel::Timestamp;

use crate::FeatureError;

/// The version of a feature's rollout, which the API gives out with it, and
/// which a change may carry back, unchanged, to say which rollout it was
/// decided on (ADR 0083).
///
/// It is the time the rollout was set, to the microsecond, as Postgres
/// keeps it. Every write of a rollout sets that time, an admin's and the
/// erasure of a deleted user's alike, so a rollout set again since it was
/// read has another version.
///
/// Its text is opaque: clients send it back as they got it, and never read
/// or build one, as what it holds may change. It is the microseconds since
/// 1970, in decimal, for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RolloutVersion(Timestamp);

impl RolloutVersion {
    /// The version of a rollout set at `updated_at`.
    pub fn of(updated_at: Timestamp) -> Self {
        Self(updated_at.trunc_subsecs(6))
    }

    /// Reads a version that a client sent back. Fails with
    /// [`FeatureError::InvalidVersion`] unless it is the text of a version,
    /// exactly as an answer gave it: the text of a time in other words,
    /// such as the rollout's `updatedAt`, is not one.
    pub fn parse(text: &str) -> Result<Self, FeatureError> {
        text.parse::<i64>()
            .ok()
            .and_then(Timestamp::from_timestamp_micros)
            .map(Self)
            // Only the text that `Display` writes: no sign, no leading zero,
            // no space.
            .filter(|version| version.to_string() == text)
            .ok_or(FeatureError::InvalidVersion)
    }

    /// When the rollout was set, to the microsecond.
    pub fn updated_at(self) -> Timestamp {
        self.0
    }
}

impl fmt::Display for RolloutVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.timestamp_micros())
    }
}

#[cfg(test)]
mod tests {
    use kernel::TimeDelta;

    use super::*;

    fn at(seconds: i64, nanos: u32) -> Timestamp {
        Timestamp::from_timestamp(seconds, nanos).unwrap()
    }

    #[test]
    fn a_version_reads_back_as_the_time_it_was_given_for() {
        let set = at(1_767_225_600, 123_456_000);

        let version = RolloutVersion::of(set);

        assert_eq!(version.to_string(), "1767225600123456");
        assert_eq!(RolloutVersion::parse(&version.to_string()), Ok(version));
        assert_eq!(version.updated_at(), set);
    }

    #[test]
    fn a_version_keeps_the_microsecond_and_no_less() {
        let set = at(1_767_225_600, 123_456_000);

        assert_eq!(
            RolloutVersion::of(set + TimeDelta::nanoseconds(999)),
            RolloutVersion::of(set),
            "Postgres keeps microseconds"
        );
        assert_ne!(
            RolloutVersion::of(set + TimeDelta::microseconds(1)),
            RolloutVersion::of(set),
            "a rollout set a microsecond later has another version"
        );
    }

    #[test]
    fn what_no_answer_gave_is_not_a_version() {
        for text in [
            "",
            " ",
            "yesterday",
            "+1767225600123456",
            "01767225600123456",
            " 1767225600123456",
            "1767225600123456 ",
            "1767225600123456.0",
            "1.767225600123456e15",
            "2026-01-01T00:00:00.123456Z",
            "99999999999999999999",
            // Past the years that a time can hold.
            "9223372036854775807",
        ] {
            assert_eq!(
                RolloutVersion::parse(text),
                Err(FeatureError::InvalidVersion),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_version_before_1970_is_still_one() {
        let version = RolloutVersion::of(at(-1, 500_000_000));

        assert_eq!(version.to_string(), "-500000");
        assert_eq!(RolloutVersion::parse("-500000"), Ok(version));
    }
}
