//! Times: an instant in UTC, [`Timestamp`], and a signed span of time,
//! [`TimeDelta`] (ADR 0058).
//!
//! Both wrap the `time` crate's types, and keep chrono's names for what the
//! code uses. They write and read the text that the API, the job queues and
//! the stored policies have always held, so no client, message or policy
//! sees which crate is underneath.

use std::{fmt, ops, str::FromStr, time::Duration};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use time::{SignedDuration, UtcDateTime};

/// An instant in UTC, to the nanosecond, from -9999-01-01T00:00:00Z to
/// 9999-12-31T23:59:59.999999999Z.
///
/// JSON, `Debug` and [`to_rfc3339_opts`](Self::to_rfc3339_opts) with
/// [`SecondsFormat::AutoSi`] write RFC 3339 with `Z`, and the fewest of 0, 3,
/// 6 or 9 fractional digits that hold the instant:
/// `2026-12-09T09:48:11.120Z`. `Display` writes chrono's text for log
/// fields: `2026-12-09 09:48:11.120 UTC`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(UtcDateTime);

/// The years that chrono could hold, which stored text may still name: an
/// instant in them past this type's range reads as [`Timestamp::MIN`] or
/// [`Timestamp::MAX`], and one past them is refused, as chrono refused it.
const CHRONO_YEARS: ops::RangeInclusive<i64> = -262_143..=262_142;

impl Timestamp {
    /// 1970-01-01T00:00:00Z.
    pub const UNIX_EPOCH: Self = Self(UtcDateTime::UNIX_EPOCH);
    /// The earliest instant: -9999-01-01T00:00:00Z.
    pub const MIN: Self = Self(UtcDateTime::MIN);
    /// The latest instant: 9999-12-31T23:59:59.999999999Z. Code that must
    /// not overflow saturates here, as it did at chrono's `MAX_UTC`.
    pub const MAX: Self = Self(UtcDateTime::MAX);

    /// Now, by the system's clock. Code that tests must pin takes a
    /// [`Clock`](crate::Clock) instead.
    pub fn now() -> Self {
        Self(UtcDateTime::now())
    }

    /// The instant `seconds` after 1970, plus `nanos`. `None` if it is out
    /// of range, or if `nanos` is a second or more.
    pub fn from_timestamp(seconds: i64, nanos: u32) -> Option<Self> {
        if nanos >= NANOS_PER_SECOND {
            return None;
        }
        let nanos = i128::from(seconds) * i128::from(NANOS_PER_SECOND) + i128::from(nanos);
        UtcDateTime::from_unix_timestamp_nanos(nanos).ok().map(Self)
    }

    /// The instant `millis` milliseconds after 1970, or `None` if it is out
    /// of range.
    pub fn from_timestamp_millis(millis: i64) -> Option<Self> {
        UtcDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
            .ok()
            .map(Self)
    }

    /// The instant `micros` microseconds after 1970, or `None` if it is out
    /// of range.
    pub fn from_timestamp_micros(micros: i64) -> Option<Self> {
        UtcDateTime::from_unix_timestamp_nanos(i128::from(micros) * 1_000)
            .ok()
            .map(Self)
    }

    /// The instant `seconds` after 1970, as chrono read it: one past this
    /// type's range, but in the years chrono could hold, is [`MIN`](Self::MIN)
    /// or [`MAX`](Self::MAX), and one past those is `None`.
    pub fn from_timestamp_clamped(seconds: i64) -> Option<Self> {
        let chrono = chrono_seconds();
        chrono
            .contains(&seconds)
            .then(|| clamp(i128::from(seconds) * i128::from(NANOS_PER_SECOND)))
    }

    /// The seconds since 1970, rounded down: -2 for 1.5 s before it.
    pub fn timestamp(self) -> i64 {
        self.0.unix_timestamp()
    }

    /// The nanoseconds within the second, from 0 to 999,999,999: 500,000,000
    /// for 1.5 s before 1970.
    pub fn timestamp_subsec_nanos(self) -> u32 {
        self.0.nanosecond()
    }

    /// The milliseconds since 1970, rounded down.
    pub fn timestamp_millis(self) -> i64 {
        i64::try_from(self.0.unix_timestamp_nanos().div_euclid(1_000_000))
            .expect("the range holds fewer milliseconds than an i64")
    }

    /// The microseconds since 1970, rounded down.
    pub fn timestamp_micros(self) -> i64 {
        i64::try_from(self.0.unix_timestamp_nanos().div_euclid(1_000))
            .expect("the range holds fewer microseconds than an i64")
    }

    /// The instant with the fraction of its second cut to `digits` digits: 6
    /// keeps the microseconds, the precision that Postgres keeps.
    #[must_use]
    pub fn trunc_subsecs(self, digits: u16) -> Self {
        let span = 10_u32.pow(9 - u32::from(digits.min(9)));
        let nanos = self.0.nanosecond();
        Self(
            self.0
                .replace_nanosecond(nanos - nanos % span)
                .expect("fewer nanoseconds than it had are in range"),
        )
    }

    /// The instant `delta` later, or `None` past the range.
    pub fn checked_add_signed(self, delta: TimeDelta) -> Option<Self> {
        self.0.checked_add(delta.0).map(Self)
    }

    /// The instant `delta` earlier, or `None` past the range.
    pub fn checked_sub_signed(self, delta: TimeDelta) -> Option<Self> {
        self.0.checked_sub(delta.0).map(Self)
    }

    /// How long after `earlier` this is: negative if it is before.
    pub fn signed_duration_since(self, earlier: Self) -> TimeDelta {
        TimeDelta(self.0 - earlier.0)
    }

    /// RFC 3339, with `Z` or `+00:00`, and the fraction that `format` says.
    pub fn to_rfc3339_opts(self, format: SecondsFormat, use_z: bool) -> String {
        Rfc3339 {
            at: self,
            format,
            use_z,
        }
        .to_string()
    }

    /// Reads RFC 3339 as chrono's `parse_from_rfc3339` read it, for text
    /// that was written to be read that way, such as a policy's dates:
    /// - a year of four digits, `T`, `t` or a space before the time, `Z`,
    ///   `z` or an offset from -23:59 to +23:59 with its colon, and any
    ///   number of fractional digits, of which it keeps nine;
    /// - second 60, a leap second, at any minute: it reads as second 59
    ///   and 999,999,999 nanoseconds;
    /// - an instant that the offset moves past the range reads as
    ///   [`MIN`](Self::MIN) or [`MAX`](Self::MAX).
    pub fn parse_from_rfc3339(text: &str) -> Result<Self, ParseTimeError> {
        parse_rfc3339(text, Rfc3339Mode::Strict)
    }

    /// Reads a date as midnight UTC, as chrono's `%Y-%m-%d` read it: a
    /// year of one to four digits, or a sign and any number, then a month
    /// and a day of one or two digits, each after any whitespace. A year
    /// past this type's range, but within chrono's, reads as
    /// [`MIN`](Self::MIN) or [`MAX`](Self::MAX).
    pub fn parse_from_ymd(text: &str) -> Result<Self, ParseTimeError> {
        let (year, rest) = signed_number(text.trim_start(), 4)?;
        let rest = literal(rest, b'-')?;
        let (month, rest) = number(rest.trim_start(), 1, 2)?;
        let rest = literal(rest, b'-')?;
        let (day, rest) = number(rest.trim_start(), 1, 2)?;
        if !rest.is_empty() {
            return Err(ParseTimeError::TOO_LONG);
        }
        let date = Date::new(year, month, day)?;
        Ok(clamp(date.seconds() * i128::from(NANOS_PER_SECOND)))
    }
}

impl Default for Timestamp {
    /// 1970-01-01T00:00:00Z, as chrono's.
    fn default() -> Self {
        Self::UNIX_EPOCH
    }
}

/// How many fractional digits RFC 3339 text holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecondsFormat {
    /// None.
    Secs,
    /// Three.
    Millis,
    /// Six.
    Micros,
    /// Nine.
    Nanos,
    /// The fewest of 0, 3, 6 or 9 that hold the instant.
    AutoSi,
}

/// Why a time's text could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseTimeError(&'static str);

impl ParseTimeError {
    const INVALID: Self = Self("the text is not a time in this format");
    const OUT_OF_RANGE: Self = Self("the time is out of range");
    const TOO_SHORT: Self = Self("the text ends too soon");
    const TOO_LONG: Self = Self("the text goes on past the time");
}

impl fmt::Display for ParseTimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ParseTimeError {}

impl FromStr for Timestamp {
    type Err = ParseTimeError;

    /// Reads what chrono's `FromStr`, and so its serde, read: RFC 3339
    /// loosened, with whitespace before and between the fields, one digit
    /// where RFC 3339 has two, an offset without its colon or written as
    /// `UTC`, and a year of any number of digits after a sign, which chrono
    /// wrote for a year past 0 to 9999: `+262142-12-31T23:59:59.999999999Z`.
    /// An instant past this type's range, but in the years chrono could
    /// hold, reads as [`MIN`](Self::MIN) or [`MAX`](Self::MAX). As chrono
    /// did, it refuses one past those, even one that only the offset moves
    /// there.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse_rfc3339(text, Rfc3339Mode::Relaxed)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&Rfc3339 {
            at: *self,
            format: SecondsFormat::AutoSi,
            use_z: true,
        })
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl de::Visitor<'_> for Visitor {
            type Value = Timestamp;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an RFC 3339 time")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Timestamp, E> {
                value.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_str(Visitor)
    }
}

impl fmt::Debug for Timestamp {
    /// RFC 3339, as JSON writes it: `2026-12-09T09:48:11.120Z`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = Rfc3339 {
            at: *self,
            format: SecondsFormat::AutoSi,
            use_z: true,
        };
        fmt::Display::fmt(&text, f)
    }
}

impl fmt::Display for Timestamp {
    /// chrono's text, which log fields have held: `2026-12-09 09:48:11.120
    /// UTC`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_date(f, self.0)?;
        f.write_str(" ")?;
        write_time(f, self.0, SecondsFormat::AutoSi)?;
        f.write_str(" UTC")
    }
}

impl ops::Add<TimeDelta> for Timestamp {
    type Output = Self;

    /// Panics past the range, as chrono did. Use
    /// [`checked_add_signed`](Self::checked_add_signed) where it can be.
    fn add(self, delta: TimeDelta) -> Self {
        self.checked_add_signed(delta)
            .expect("`Timestamp + TimeDelta` overflowed")
    }
}

impl ops::Sub<TimeDelta> for Timestamp {
    type Output = Self;

    /// Panics past the range, as chrono did. Use
    /// [`checked_sub_signed`](Self::checked_sub_signed) where it can be.
    fn sub(self, delta: TimeDelta) -> Self {
        self.checked_sub_signed(delta)
            .expect("`Timestamp - TimeDelta` overflowed")
    }
}

impl ops::AddAssign<TimeDelta> for Timestamp {
    fn add_assign(&mut self, delta: TimeDelta) {
        *self = *self + delta;
    }
}

impl ops::SubAssign<TimeDelta> for Timestamp {
    fn sub_assign(&mut self, delta: TimeDelta) {
        *self = *self - delta;
    }
}

impl ops::Sub for Timestamp {
    type Output = TimeDelta;

    fn sub(self, earlier: Self) -> TimeDelta {
        self.signed_duration_since(earlier)
    }
}

/// A signed span of time, to the nanosecond: what one [`Timestamp`] is
/// after another.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeDelta(SignedDuration);

/// A [`TimeDelta`] that a [`Duration`] cannot hold, or the reverse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRangeError;

impl fmt::Display for OutOfRangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the span of time is out of range")
    }
}

impl std::error::Error for OutOfRangeError {}

impl TimeDelta {
    /// The longest span, which code that must not overflow saturates at.
    pub const MAX: Self = Self(SignedDuration::MAX);
    /// The longest negative span.
    pub const MIN: Self = Self(SignedDuration::MIN);

    /// No time at all.
    pub const fn zero() -> Self {
        Self(SignedDuration::ZERO)
    }

    /// Panics past the range, as each constructor below does, and chrono's
    /// did.
    pub const fn days(days: i64) -> Self {
        Self(SignedDuration::days(days))
    }

    pub const fn hours(hours: i64) -> Self {
        Self(SignedDuration::hours(hours))
    }

    pub const fn minutes(minutes: i64) -> Self {
        Self(SignedDuration::minutes(minutes))
    }

    pub const fn seconds(seconds: i64) -> Self {
        Self(SignedDuration::seconds(seconds))
    }

    pub const fn milliseconds(milliseconds: i64) -> Self {
        Self(SignedDuration::milliseconds(milliseconds))
    }

    pub const fn microseconds(microseconds: i64) -> Self {
        Self(SignedDuration::microseconds(microseconds))
    }

    pub const fn nanoseconds(nanoseconds: i64) -> Self {
        Self(SignedDuration::nanoseconds(nanoseconds))
    }

    /// `duration`, or an error if it is longer than [`MAX`](Self::MAX).
    pub fn from_std(duration: Duration) -> Result<Self, OutOfRangeError> {
        SignedDuration::try_from(duration)
            .map(Self)
            .map_err(|_| OutOfRangeError)
    }

    /// The span as a [`Duration`], or an error if it is negative.
    pub fn to_std(self) -> Result<Duration, OutOfRangeError> {
        Duration::try_from(self.0).map_err(|_| OutOfRangeError)
    }

    /// Whole days, rounded toward zero, as each `num_` method below is.
    pub const fn num_days(self) -> i64 {
        self.0.whole_days()
    }

    pub const fn num_hours(self) -> i64 {
        self.0.whole_hours()
    }

    pub const fn num_minutes(self) -> i64 {
        self.0.whole_minutes()
    }

    pub const fn num_seconds(self) -> i64 {
        self.0.whole_seconds()
    }

    /// Saturates at an `i64`'s bounds, which only a span of over 292
    /// million years passes.
    pub fn num_milliseconds(self) -> i64 {
        saturate(self.0.whole_milliseconds())
    }

    /// `None` past an `i64`, over 292,000 years.
    pub fn num_microseconds(self) -> Option<i64> {
        i64::try_from(self.0.whole_microseconds()).ok()
    }

    /// `None` past an `i64`, over 292 years.
    pub fn num_nanoseconds(self) -> Option<i64> {
        i64::try_from(self.0.whole_nanoseconds()).ok()
    }

    /// The nanoseconds past the whole seconds, with the span's sign.
    pub const fn subsec_nanos(self) -> i32 {
        self.0.subsec_nanoseconds()
    }

    pub const fn is_zero(self) -> bool {
        self.0.is_zero()
    }

    #[must_use]
    pub const fn abs(self) -> Self {
        Self(self.0.abs())
    }

    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(sum) => Some(Self(sum)),
            None => None,
        }
    }

    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(difference) => Some(Self(difference)),
            None => None,
        }
    }
}

impl fmt::Debug for TimeDelta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for TimeDelta {
    /// ISO 8601, as chrono wrote it: `PT90.5S`, `-PT1S`, or `P0D` for none.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_zero() {
            return f.write_str("P0D");
        }
        let nanos = self.0.whole_nanoseconds();
        let sign = if nanos < 0 { "-" } else { "" };
        let nanos = nanos.unsigned_abs();
        let (seconds, fraction) = (
            nanos / u128::from(NANOS_PER_SECOND),
            nanos % u128::from(NANOS_PER_SECOND),
        );
        write!(f, "{sign}PT{seconds}")?;
        if fraction > 0 {
            let digits = format!("{fraction:09}");
            write!(f, ".{}", digits.trim_end_matches('0'))?;
        }
        f.write_str("S")
    }
}

impl ops::Add for TimeDelta {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl ops::Sub for TimeDelta {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0)
    }
}

impl ops::AddAssign for TimeDelta {
    fn add_assign(&mut self, rhs: Self) {
        *self = *self + rhs;
    }
}

impl ops::SubAssign for TimeDelta {
    fn sub_assign(&mut self, rhs: Self) {
        *self = *self - rhs;
    }
}

impl ops::Neg for TimeDelta {
    type Output = Self;

    fn neg(self) -> Self {
        Self(-self.0)
    }
}

impl ops::Mul<i32> for TimeDelta {
    type Output = Self;

    fn mul(self, rhs: i32) -> Self {
        Self(self.0 * rhs)
    }
}

impl ops::Div<i32> for TimeDelta {
    type Output = Self;

    fn div(self, rhs: i32) -> Self {
        Self(self.0 / rhs)
    }
}

const NANOS_PER_SECOND: u32 = 1_000_000_000;

/// The instant `nanos` nanoseconds after 1970, or [`Timestamp::MIN`] or
/// [`Timestamp::MAX`] past them.
fn clamp(nanos: i128) -> Timestamp {
    let min = Timestamp::MIN.0.unix_timestamp_nanos();
    let max = Timestamp::MAX.0.unix_timestamp_nanos();
    Timestamp(
        UtcDateTime::from_unix_timestamp_nanos(nanos.clamp(min, max))
            .expect("clamped into the range"),
    )
}

/// The seconds since 1970 of the years that chrono could hold.
fn chrono_seconds() -> ops::RangeInclusive<i64> {
    let first = Date::new(*CHRONO_YEARS.start(), 1, 1).expect("a date");
    let last = Date::new(*CHRONO_YEARS.end(), 12, 31).expect("a date");
    let seconds = |date: Date| i64::try_from(date.seconds()).expect("fits an i64");
    seconds(first)..=seconds(last) + 86_399
}

fn saturate(value: i128) -> i64 {
    i64::try_from(value).unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
}

/// A date of the proleptic Gregorian calendar, in the years chrono could
/// hold.
#[derive(Clone, Copy)]
struct Date {
    year: i64,
    month: u32,
    day: u32,
}

impl Date {
    fn new(year: i64, month: i64, day: i64) -> Result<Self, ParseTimeError> {
        let (Ok(month), Ok(day)) = (u32::try_from(month), u32::try_from(day)) else {
            return Err(ParseTimeError::OUT_OF_RANGE);
        };
        let days_in_month = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            _ => return Err(ParseTimeError::OUT_OF_RANGE),
        };
        if !CHRONO_YEARS.contains(&year) || !(1..=days_in_month).contains(&day) {
            return Err(ParseTimeError::OUT_OF_RANGE);
        }
        Ok(Self { year, month, day })
    }

    /// The seconds from 1970 to its midnight, by Howard Hinnant's
    /// `days_from_civil`.
    fn seconds(self) -> i128 {
        let year = if self.month <= 2 {
            self.year - 1
        } else {
            self.year
        };
        let era = year.div_euclid(400);
        let year_of_era = year - era * 400;
        let month_from_march = i64::from((self.month + 9) % 12);
        let day_of_year = (153 * month_from_march + 2) / 5 + i64::from(self.day) - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        let days = era * 146_097 + day_of_era - 719_468;
        i128::from(days) * 86_400
    }
}

/// Which of chrono's two readings of RFC 3339 to use.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rfc3339Mode {
    /// Its `parse_from_rfc3339`'s, for a policy's dates: RFC 3339, each
    /// field of a fixed width.
    Strict,
    /// Its `FromStr`'s, and so its serde's: whitespace, fewer digits, a
    /// signed year and a looser offset too.
    Relaxed,
}

fn parse_rfc3339(text: &str, mode: Rfc3339Mode) -> Result<Timestamp, ParseTimeError> {
    fn trim(text: &str, relaxed: bool) -> &str {
        if relaxed { text.trim_start() } else { text }
    }

    let relaxed = mode == Rfc3339Mode::Relaxed;
    let (year, rest) = if relaxed {
        signed_number(text.trim_start(), 4)?
    } else {
        number(text, 4, 4)?
    };
    let min_digits = if relaxed { 1 } else { 2 };
    let field = |text, separator| {
        number(
            trim(literal(trim(text, relaxed), separator)?, relaxed),
            min_digits,
            2,
        )
    };
    let (month, rest) = field(rest, b'-')?;
    let (day, rest) = field(rest, b'-')?;
    let date = Date::new(year, month, day)?;
    let rest = match rest.as_bytes().first() {
        Some(b'T' | b't' | b' ') => &rest[1..],
        Some(_) => return Err(ParseTimeError::INVALID),
        None => return Err(ParseTimeError::TOO_SHORT),
    };
    let (hour, rest) = number(trim(rest, relaxed), min_digits, 2)?;
    let (minute, rest) = field(rest, b':')?;
    let (second, mut rest) = field(rest, b':')?;

    let mut nanos = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return Err(if fraction.is_empty() {
                ParseTimeError::TOO_SHORT
            } else {
                ParseTimeError::INVALID
            });
        }
        // Nine digits are kept, and the rest skipped.
        let kept = &fraction[..digits.min(9)];
        nanos = kept.parse::<i64>().map_err(|_| ParseTimeError::INVALID)?
            * 10_i64.pow(9 - u32::try_from(kept.len()).expect("at most nine"));
        rest = &fraction[digits..];
    }
    let offset = offset(rest, mode)?;

    if hour > 23 || minute > 59 || second > 60 {
        return Err(ParseTimeError::OUT_OF_RANGE);
    }
    // A leap second reads as the last nanosecond before the next minute.
    let (second, nanos) = if second == 60 {
        (59, 999_999_999)
    } else {
        (second, nanos)
    };
    let seconds = date.seconds() + i128::from(hour * 3_600 + minute * 60 + second - offset);
    // chrono refused an instant that the offset moved past its years.
    let chrono = chrono_seconds();
    if !(i128::from(*chrono.start())..=i128::from(*chrono.end())).contains(&seconds) {
        return Err(ParseTimeError::OUT_OF_RANGE);
    }
    Ok(clamp(
        seconds * i128::from(NANOS_PER_SECOND) + i128::from(nanos),
    ))
}

/// An offset that ends the text, in seconds east of UTC.
fn offset(text: &str, mode: Rfc3339Mode) -> Result<i64, ParseTimeError> {
    let relaxed = mode == Rfc3339Mode::Relaxed;
    let text = if relaxed { text.trim() } else { text };
    if relaxed && text.eq_ignore_ascii_case("UTC") {
        return Ok(0);
    }
    if matches!(text.as_bytes().first(), Some(b'Z' | b'z')) {
        return if text.len() == 1 {
            Ok(0)
        } else {
            Err(ParseTimeError::TOO_LONG)
        };
    }
    let (sign, rest) = if let Some(rest) = text.strip_prefix('+') {
        (1, rest)
    } else if let Some(rest) = text.strip_prefix('-') {
        (-1, rest)
    } else if let Some(rest) = text.strip_prefix('\u{2212}') {
        (-1, rest)
    } else {
        return Err(ParseTimeError::INVALID);
    };
    let (hours, rest) = number(rest, 2, 2)?;
    let rest = if relaxed {
        rest.trim_start_matches(|c: char| c == ':' || c.is_whitespace())
    } else {
        literal(rest, b':')?
    };
    let (minutes, rest) = number(rest, 2, 2)?;
    if !rest.is_empty() {
        return Err(ParseTimeError::TOO_LONG);
    }
    let seconds = hours * 3_600 + minutes * 60;
    if minutes >= 60 || seconds >= 86_400 {
        return Err(ParseTimeError::OUT_OF_RANGE);
    }
    Ok(sign * seconds)
}

/// A year as chrono read one: a sign and any number of digits, or else at
/// most `width` digits.
fn signed_number(text: &str, width: usize) -> Result<(i64, &str), ParseTimeError> {
    if let Some(rest) = text.strip_prefix('-') {
        let (magnitude, rest) = number(rest, 1, usize::MAX)?;
        Ok((-magnitude, rest))
    } else if let Some(rest) = text.strip_prefix('+') {
        number(rest, 1, usize::MAX)
    } else {
        number(text, 1, width)
    }
}

/// At least `min` and at most `max` ASCII digits, as chrono's scanner read
/// them.
fn number(text: &str, min: usize, max: usize) -> Result<(i64, &str), ParseTimeError> {
    let digits = text
        .bytes()
        .take(max)
        .take_while(u8::is_ascii_digit)
        .count();
    if digits < min {
        return Err(if text.len() < min {
            ParseTimeError::TOO_SHORT
        } else {
            ParseTimeError::INVALID
        });
    }
    let value = text[..digits]
        .bytes()
        .try_fold(0_i64, |value, digit| {
            value.checked_mul(10)?.checked_add(i64::from(digit - b'0'))
        })
        .ok_or(ParseTimeError::OUT_OF_RANGE)?;
    Ok((value, &text[digits..]))
}

fn literal(text: &str, byte: u8) -> Result<&str, ParseTimeError> {
    match text.as_bytes().first() {
        Some(found) if *found == byte => Ok(&text[1..]),
        Some(_) => Err(ParseTimeError::INVALID),
        None => Err(ParseTimeError::TOO_SHORT),
    }
}

/// RFC 3339 text, written as chrono wrote it.
struct Rfc3339 {
    at: Timestamp,
    format: SecondsFormat,
    use_z: bool,
}

impl fmt::Display for Rfc3339 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_date(f, self.at.0)?;
        f.write_str("T")?;
        write_time(f, self.at.0, self.format)?;
        f.write_str(if self.use_z { "Z" } else { "+00:00" })
    }
}

/// The date, with a year of four digits, or a sign and at least four past
/// 0 to 9999, as chrono wrote it: `-0001-12-31`.
fn write_date(f: &mut fmt::Formatter<'_>, at: UtcDateTime) -> fmt::Result {
    let (year, month, day) = at.to_calendar_date();
    if (0..=9999).contains(&year) {
        write!(f, "{year:04}")?;
    } else {
        write!(f, "{year:+05}")?;
    }
    write!(f, "-{:02}-{day:02}", u8::from(month))
}

fn write_time(f: &mut fmt::Formatter<'_>, at: UtcDateTime, format: SecondsFormat) -> fmt::Result {
    let (hour, minute, second, nanos) = at.as_hms_nano();
    write!(f, "{hour:02}:{minute:02}:{second:02}")?;
    match format {
        SecondsFormat::Secs => Ok(()),
        SecondsFormat::Millis => write!(f, ".{:03}", nanos / 1_000_000),
        SecondsFormat::Micros => write!(f, ".{:06}", nanos / 1_000),
        SecondsFormat::Nanos => write!(f, ".{nanos:09}"),
        SecondsFormat::AutoSi if nanos == 0 => Ok(()),
        SecondsFormat::AutoSi if nanos % 1_000_000 == 0 => write!(f, ".{:03}", nanos / 1_000_000),
        SecondsFormat::AutoSi if nanos % 1_000 == 0 => write!(f, ".{:06}", nanos / 1_000),
        SecondsFormat::AutoSi => write!(f, ".{nanos:09}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-09T09:48:11Z, the time of the texts that step 1 of #114
    /// pinned while chrono wrote them.
    const NOW: i64 = 1_796_809_691;

    fn at(seconds: i64, nanos: u32) -> Timestamp {
        Timestamp::from_timestamp(seconds, nanos).unwrap()
    }

    #[test]
    fn writes_the_text_that_chrono_wrote() {
        // The nanoseconds; JSON's and `Debug`'s text; GraphQL's.
        let cases = [
            (0, "2026-12-09T09:48:11Z", "2026-12-09T09:48:11+00:00"),
            (
                120_000_000,
                "2026-12-09T09:48:11.120Z",
                "2026-12-09T09:48:11.120+00:00",
            ),
            (
                123_450_000,
                "2026-12-09T09:48:11.123450Z",
                "2026-12-09T09:48:11.123450+00:00",
            ),
            (
                123_456_000,
                "2026-12-09T09:48:11.123456Z",
                "2026-12-09T09:48:11.123456+00:00",
            ),
            (
                123_456_789,
                "2026-12-09T09:48:11.123456789Z",
                "2026-12-09T09:48:11.123456789+00:00",
            ),
        ];
        for (nanos, rest, graphql) in cases {
            let time = at(NOW, nanos);

            assert_eq!(serde_json::to_string(&time).unwrap(), format!("\"{rest}\""));
            assert_eq!(format!("{time:?}"), rest);
            assert_eq!(time.to_rfc3339_opts(SecondsFormat::AutoSi, false), graphql);
        }

        let time = at(NOW, 123_456_789);
        assert_eq!(
            time.to_rfc3339_opts(SecondsFormat::Secs, true),
            "2026-12-09T09:48:11Z"
        );
        assert_eq!(
            time.to_rfc3339_opts(SecondsFormat::Millis, true),
            "2026-12-09T09:48:11.123Z"
        );
        assert_eq!(
            time.to_rfc3339_opts(SecondsFormat::Micros, false),
            "2026-12-09T09:48:11.123456+00:00"
        );
        assert_eq!(
            time.to_rfc3339_opts(SecondsFormat::Nanos, true),
            "2026-12-09T09:48:11.123456789Z"
        );
        // A year past 0 to 9999 has a sign.
        assert_eq!(
            format!("{:?}", at(-62_167_219_200, 0)),
            "0000-01-01T00:00:00Z"
        );
        assert_eq!(
            format!("{:?}", at(-62_167_305_600, 0)),
            "-0001-12-31T00:00:00Z"
        );
        assert_eq!(format!("{:?}", Timestamp::MIN), "-9999-01-01T00:00:00Z");
        assert_eq!(
            format!("{:?}", Timestamp::MAX),
            "9999-12-31T23:59:59.999999999Z"
        );
    }

    #[test]
    fn display_writes_the_text_that_chrono_wrote_in_log_fields() {
        assert_eq!(at(NOW, 0).to_string(), "2026-12-09 09:48:11 UTC");
        assert_eq!(
            at(NOW, 120_000_000).to_string(),
            "2026-12-09 09:48:11.120 UTC"
        );
        assert_eq!(Timestamp::MIN.to_string(), "-9999-01-01 00:00:00 UTC");
        assert_eq!(
            Timestamp::MAX.to_string(),
            "9999-12-31 23:59:59.999999999 UTC"
        );
    }

    #[test]
    fn reads_rfc_3339_as_chrono_read_it() {
        for (text, time) in [
            ("2026-12-09T09:48:11Z", at(NOW, 0)),
            ("2026-12-09t09:48:11.12z", at(NOW, 120_000_000)),
            // Nine digits are kept.
            ("2026-12-09 09:48:11.1234567891234Z", at(NOW, 123_456_789)),
            ("2026-12-09T10:48:11.120+01:00", at(NOW, 120_000_000)),
            ("2026-12-09T08:48:11-01:00", at(NOW, 0)),
            ("2026-12-09T08:48:11\u{2212}01:00", at(NOW, 0)),
            ("2026-12-10T09:47:11+23:59", at(NOW, 0)),
            ("0000-01-01T00:00:00+00:01", at(-62_167_219_260, 0)),
            // Second 60, at any minute: the last nanosecond before the next.
            ("2026-12-31T23:59:60Z", at(1_798_761_599, 999_999_999)),
            ("2026-12-09T09:48:60.5Z", at(1_796_809_739, 999_999_999)),
            // An offset that moves an instant past the range: its edge.
            ("9999-12-31T23:59:59-01:00", Timestamp::MAX),
        ] {
            assert_eq!(Timestamp::parse_from_rfc3339(text), Ok(time), "{text}");
        }
        for text in [
            "",
            "26-12-09T09:48:11Z",
            "+2026-12-09T09:48:11Z",
            "2026-12-09X09:48:11Z",
            "2026-02-29T09:48:11Z",
            "2026-12-09T24:00:00Z",
            "2026-12-09T09:60:00Z",
            "2026-12-09T09:48:61Z",
            "2026-12-09T09:48:11",
            "2026-12-09T09:48:11.Z",
            "2026-12-09T09:48:11Z ",
            "2026-12-09T09:48:11+01",
            "2026-12-09T09:48:11+0100",
            "2026-12-09T09:48:11+01:60",
            "2026-12-09T09:48:11+24:00",
        ] {
            assert!(Timestamp::parse_from_rfc3339(text).is_err(), "{text}");
        }
    }

    #[test]
    fn from_str_also_reads_the_signed_years_that_chrono_wrote() {
        for (text, time) in [
            ("2026-12-09T09:48:11.120Z", at(NOW, 120_000_000)),
            ("+2026-12-09T09:48:11Z", at(NOW, 0)),
            ("-0001-12-31T00:00:00Z", at(-62_167_305_600, 0)),
            // Past the range, in the years chrono could hold: the edges.
            ("+10000-01-01T00:00:00Z", Timestamp::MAX),
            ("+262142-12-31T23:59:59.999999999Z", Timestamp::MAX),
            ("-10000-12-31T23:59:59Z", Timestamp::MIN),
            ("-262143-01-01T01:00:00+01:00", Timestamp::MIN),
        ] {
            assert_eq!(text.parse::<Timestamp>(), Ok(time), "{text}");
            assert_eq!(
                serde_json::from_value(serde_json::json!(text)).ok(),
                Some(time)
            );
        }
        // Past those, even by the offset alone, as chrono refused them.
        for text in [
            "+262143-01-01T00:00:00Z",
            "-262144-12-31T23:59:59Z",
            "+262142-12-31T23:59:59-01:00",
            "-262143-01-01T00:00:00+00:01",
        ] {
            assert!(text.parse::<Timestamp>().is_err(), "{text}");
        }
        assert!(serde_json::from_str::<Timestamp>("\"2026-12-09\"").is_err());
        assert!(serde_json::from_str::<Timestamp>("1796809691").is_err());
    }

    #[test]
    fn from_str_and_json_accept_legacy_forms_that_policy_dates_reject() {
        for (legacy, canonical) in [
            ("2026-12-09T15:18:11.12+0530", "2026-12-09T09:48:11.12Z"),
            ("2026-1-2T3:4:5Z", "2026-01-02T03:04:05Z"),
            (" 2026 - 1-2T 3: 4: 5 UTC ", "2026-01-02T03:04:05Z"),
            ("1-1-2T3:4:5-05 30", "0001-01-02T08:34:05Z"),
        ] {
            let expected = Timestamp::parse_from_rfc3339(canonical).unwrap();
            assert_eq!(legacy.parse::<Timestamp>(), Ok(expected), "{legacy}");
            let from_json: Timestamp = serde_json::from_value(serde_json::json!(legacy)).unwrap();
            assert_eq!(from_json, expected, "{legacy}");
            assert!(Timestamp::parse_from_rfc3339(legacy).is_err(), "{legacy}");
        }
    }

    #[test]
    fn reads_a_date_as_chronos_ymd_read_it() {
        for (text, time) in [
            ("2026-12-31", at(1_798_675_200, 0)),
            ("2026-1-5", at(1_767_571_200, 0)),
            (" 2026- 1- 5", at(1_767_571_200, 0)),
            ("2024-02-29", at(1_709_164_800, 0)),
            ("0-1-1", at(-62_167_219_200, 0)),
            ("+2026-12-31", at(1_798_675_200, 0)),
            // Past the range, in the years chrono could hold: the edges.
            ("+262142-12-31", Timestamp::MAX),
            ("-262143-01-01", Timestamp::MIN),
        ] {
            assert_eq!(Timestamp::parse_from_ymd(text), Ok(time), "{text}");
        }
        for text in [
            "",
            "20261231",
            "02026-12-31",
            "2026-12-31 ",
            "2026-12-31T00:00:00Z",
            "2026-02-29",
            "2026-13-01",
            "+262143-01-01",
            "-262144-12-31",
        ] {
            assert!(Timestamp::parse_from_ymd(text).is_err(), "{text}");
        }
    }

    #[test]
    fn counts_from_1970_as_chrono_counted() {
        // 1.5 s before 1970: the seconds rounded down, and a positive rest.
        let before = at(-2, 500_000_000);
        assert_eq!(before.timestamp(), -2);
        assert_eq!(before.timestamp_subsec_nanos(), 500_000_000);
        assert_eq!(before.timestamp_millis(), -1_500);
        assert_eq!(before.timestamp_micros(), -1_500_000);
        assert_eq!(Timestamp::from_timestamp_millis(-1_500), Some(before));
        assert_eq!(Timestamp::from_timestamp_micros(-1_500_000), Some(before));
        assert_eq!(Timestamp::from_timestamp(0, 1_000_000_000), None);
        assert_eq!(Timestamp::from_timestamp(253_402_300_800, 0), None);
        assert_eq!(Timestamp::default(), Timestamp::UNIX_EPOCH);

        // Clamped, as a policy's seconds read.
        assert_eq!(Timestamp::from_timestamp_clamped(NOW), Some(at(NOW, 0)));
        assert_eq!(
            Timestamp::from_timestamp_clamped(253_402_300_800),
            Some(Timestamp::MAX)
        );
        assert_eq!(
            Timestamp::from_timestamp_clamped(8_210_266_876_799),
            Some(Timestamp::MAX)
        );
        assert_eq!(Timestamp::from_timestamp_clamped(8_210_266_876_800), None);
        assert_eq!(
            Timestamp::from_timestamp_clamped(-377_705_116_801),
            Some(Timestamp::MIN)
        );
        assert_eq!(
            Timestamp::from_timestamp_clamped(-8_334_601_228_800),
            Some(Timestamp::MIN)
        );
        assert_eq!(Timestamp::from_timestamp_clamped(-8_334_601_228_801), None);
    }

    #[test]
    fn truncates_adds_and_subtracts_as_chrono_did() {
        let time = at(NOW, 123_456_789);
        assert_eq!(time.trunc_subsecs(9), time);
        assert_eq!(time.trunc_subsecs(6), at(NOW, 123_456_000));
        assert_eq!(time.trunc_subsecs(3), at(NOW, 123_000_000));
        assert_eq!(time.trunc_subsecs(0), at(NOW, 0));
        assert_eq!(at(-2, 500_000_001).trunc_subsecs(6), at(-2, 500_000_000));

        let later = time + TimeDelta::seconds(60);
        assert_eq!(later, at(NOW + 60, 123_456_789));
        assert_eq!(later - time, TimeDelta::minutes(1));
        assert_eq!(time.signed_duration_since(later), TimeDelta::seconds(-60));
        assert_eq!(later - TimeDelta::seconds(60), time);

        // Past the range, `None`: code saturates at the edge.
        assert_eq!(
            Timestamp::MAX.checked_add_signed(TimeDelta::nanoseconds(1)),
            None
        );
        assert_eq!(
            Timestamp::MIN.checked_sub_signed(TimeDelta::nanoseconds(1)),
            None
        );
        assert_eq!(time.checked_add_signed(TimeDelta::MAX), None);
    }

    #[test]
    #[should_panic(expected = "`Timestamp + TimeDelta` overflowed")]
    fn adding_past_the_range_panics_as_chrono_did() {
        let _ = Timestamp::MAX + TimeDelta::nanoseconds(1);
    }

    #[test]
    fn a_span_counts_and_writes_as_chronos_did() {
        let span = TimeDelta::milliseconds(-1_500);
        assert_eq!(span.num_seconds(), -1);
        assert_eq!(span.num_milliseconds(), -1_500);
        assert_eq!(span.num_microseconds(), Some(-1_500_000));
        assert_eq!(span.num_nanoseconds(), Some(-1_500_000_000));
        assert_eq!(span.subsec_nanos(), -500_000_000);
        assert_eq!(span.abs(), TimeDelta::milliseconds(1_500));
        assert_eq!(-span, TimeDelta::milliseconds(1_500));
        assert_eq!(TimeDelta::hours(25).num_days(), 1);
        assert_eq!(TimeDelta::minutes(-90).num_hours(), -1);
        assert_eq!(TimeDelta::days(1).num_minutes(), 1_440);
        assert_eq!(TimeDelta::seconds(3) * 2, TimeDelta::seconds(6));
        assert_eq!(TimeDelta::seconds(3) / 2, TimeDelta::milliseconds(1_500));
        assert_eq!(
            TimeDelta::seconds(1) + TimeDelta::seconds(2),
            TimeDelta::seconds(3)
        );
        assert_eq!(
            TimeDelta::seconds(1) - TimeDelta::seconds(2),
            TimeDelta::seconds(-1)
        );
        assert!(TimeDelta::zero().is_zero());
        assert_eq!(TimeDelta::default(), TimeDelta::zero());

        // chrono's longest span was `i64::MAX` milliseconds: this one's
        // counts the same, and is longer.
        assert_eq!(TimeDelta::MAX.num_milliseconds(), i64::MAX);
        assert_eq!(TimeDelta::MAX.num_microseconds(), None);
        assert_eq!(TimeDelta::MAX.checked_add(TimeDelta::nanoseconds(1)), None);
        assert_eq!(TimeDelta::MIN.checked_sub(TimeDelta::nanoseconds(1)), None);

        assert_eq!(
            TimeDelta::from_std(Duration::from_millis(1_500)),
            Ok(TimeDelta::milliseconds(1_500))
        );
        assert_eq!(TimeDelta::from_std(Duration::MAX), Err(OutOfRangeError));
        assert_eq!(
            TimeDelta::milliseconds(1_500).to_std(),
            Ok(Duration::from_millis(1_500))
        );
        assert_eq!(TimeDelta::seconds(-1).to_std(), Err(OutOfRangeError));

        // ISO 8601, as chrono's `Display`.
        assert_eq!(TimeDelta::zero().to_string(), "P0D");
        assert_eq!(TimeDelta::milliseconds(90_500).to_string(), "PT90.5S");
        assert_eq!(TimeDelta::milliseconds(-500).to_string(), "-PT0.5S");
        assert_eq!(TimeDelta::days(1).to_string(), "PT86400S");
        assert_eq!(TimeDelta::nanoseconds(1).to_string(), "PT0.000000001S");
        assert_eq!(format!("{:?}", TimeDelta::seconds(-1)), "-PT1S");
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        /// Any instant in the range, with each length of fraction that
        /// `AutoSi` writes: none, 3, 6 or 9 digits.
        fn any_time() -> impl Strategy<Value = Timestamp> {
            let nanos = prop_oneof![
                Just(0),
                (0..1_000_u32).prop_map(|millis| millis * 1_000_000),
                (0..1_000_000_u32).prop_map(|micros| micros * 1_000),
                0..NANOS_PER_SECOND,
            ];
            (
                Timestamp::MIN.timestamp()..=Timestamp::MAX.timestamp(),
                nanos,
            )
                .prop_map(|(seconds, nanos)| at(seconds, nanos))
        }

        /// Text near a time's: what times are written with, in any order,
        /// or a written time with one character added, dropped or changed.
        fn time_text() -> impl Strategy<Value = String> {
            const WRITTEN_WITH: &[char] = &[
                '0', '1', '2', '5', '9', '-', '+', '\u{2212}', ':', '.', ' ', 'T', 't', 'Z', 'z',
                'U', 'C',
            ];
            let character =
                prop_oneof![3 => prop::sample::select(WRITTEN_WITH), 1 => any::<char>()];
            let written = (any_time(), 0..3_u8).prop_map(|(at, form)| match form {
                0 => at.to_string(),
                1 => format!("{at:?}"),
                _ => at.to_rfc3339_opts(SecondsFormat::Nanos, false),
            });
            let edited = (
                written,
                any::<prop::sample::Index>(),
                character.clone(),
                0..3_u8,
            )
                .prop_map(|(text, index, character, edit)| {
                    let mut characters: Vec<char> = text.chars().collect();
                    let at = index.index(characters.len());
                    match edit {
                        0 => characters.insert(at, character),
                        1 => {
                            characters.remove(at);
                        }
                        _ => {
                            if let Some(changed) = characters.get_mut(at) {
                                *changed = character;
                            }
                        }
                    }
                    String::from_iter(characters)
                });
            prop_oneof![
                prop::collection::vec(character, 0..40).prop_map(String::from_iter),
                edited,
            ]
        }

        proptest! {
            #[test]
            fn reading_any_text_as_a_time_never_panics(text in time_text()) {
                let _ = text.parse::<Timestamp>();
                let _ = Timestamp::parse_from_rfc3339(&text);
                let _ = Timestamp::parse_from_ymd(&text);
            }

            #[test]
            fn every_time_reads_back_from_its_log_text_and_its_json(at in any_time()) {
                let json = format!("{at:?}");

                prop_assert_eq!(at.to_string().parse::<Timestamp>(), Ok(at));
                prop_assert_eq!(json.parse::<Timestamp>(), Ok(at));
                prop_assert_eq!(json, at.to_rfc3339_opts(SecondsFormat::AutoSi, true));
            }

            #[test]
            fn rfc_3339_with_every_digit_reads_back_as_a_policy_date_in_years_of_four_digits(
                at in any_time(),
                every_digit in prop_oneof![Just(SecondsFormat::Nanos), Just(SecondsFormat::AutoSi)],
                use_z in any::<bool>(),
            ) {
                let text = at.to_rfc3339_opts(every_digit, use_z);

                let read = Timestamp::parse_from_rfc3339(&text);

                if (0..=9999).contains(&at.0.year()) {
                    prop_assert_eq!(read, Ok(at));
                } else {
                    prop_assert!(read.is_err(), "{} has a sign before its year", text);
                }
            }
        }
    }
}
