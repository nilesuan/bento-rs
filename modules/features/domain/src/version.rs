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
/// read has another version, unless it was set again in the same
/// microsecond.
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
    /// written exactly as an answer writes one: the text of a time in other
    /// words, such as the rollout's `updatedAt`, is not one.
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

    mod properties {
        use proptest::prelude::*;

        use super::*;

        /// Any instant in the range, to the nanosecond.
        fn any_time() -> impl Strategy<Value = Timestamp> {
            (
                Timestamp::MIN.timestamp()..=Timestamp::MAX.timestamp(),
                0..1_000_000_000_u32,
            )
                .prop_map(|(seconds, nanos)| at(seconds, nanos))
        }

        /// Text near a version's: a version's text with one character added,
        /// dropped or changed, or what numbers are written with, in any
        /// order, with any characters among them.
        fn version_text() -> impl Strategy<Value = String> {
            const WRITTEN_WITH: &[char] = &[
                '0', '1', '7', '9', '-', '+', '\u{2212}', '.', 'e', 'E', '_', ' ', ':', 'T', 'Z',
            ];
            let character =
                prop_oneof![3 => prop::sample::select(WRITTEN_WITH), 1 => any::<char>()];
            let edited = (
                any_time(),
                any::<prop::sample::Index>(),
                character.clone(),
                0..3_u8,
            )
                .prop_map(|(set, index, character, edit)| {
                    let mut characters: Vec<char> =
                        RolloutVersion::of(set).to_string().chars().collect();
                    let at = index.index(characters.len());
                    match edit {
                        0 => characters.insert(at, character),
                        1 => {
                            characters.remove(at);
                        }
                        _ => characters[at] = character,
                    }
                    String::from_iter(characters)
                });
            prop_oneof![
                edited,
                prop::collection::vec(character, 0..24).prop_map(String::from_iter),
            ]
        }

        proptest! {
            #[test]
            fn any_text_reads_as_the_version_that_writes_it_or_fails_as_an_invalid_one(
                text in version_text(),
            ) {
                match RolloutVersion::parse(&text) {
                    Ok(version) => {
                        prop_assert_eq!(version.to_string(), text);
                        let set = version.updated_at();
                        prop_assert_eq!(set.trunc_subsecs(6), set);
                    }
                    Err(err) => prop_assert_eq!(err, FeatureError::InvalidVersion),
                }
            }

            #[test]
            fn the_version_of_any_time_reads_back_as_that_time_to_the_microsecond(
                set in any_time(),
            ) {
                let version = RolloutVersion::of(set);

                let read = RolloutVersion::parse(&version.to_string());

                prop_assert_eq!(read, Ok(version));
                prop_assert_eq!(version.updated_at(), set.trunc_subsecs(6));
            }
        }
    }
}
