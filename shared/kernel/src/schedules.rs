//! Jobs that run on a schedule (ADR 0225).
//!
//! A module declares a [`Schedule`] beside the [`JobKind`] that it queues, in
//! `domain/src/jobs.rs`, and lists it in `SCHEDULES`. Whenever one of its
//! times comes ([`When`]), the server queues a job of that kind: one, however
//! many instances run. The kind's [`JobHandler`](crate::JobHandler) then runs
//! it as any other, and reads from it which time it is for
//! ([`ScheduledRun`]).

use std::fmt;

use serde::{Deserialize, Serialize};
use time::{Date, UtcDateTime};

use crate::{AppError, Feature, JobKind, NewJob, Timestamp};

/// A kind of job that runs on a schedule: what runs, when, and which feature
/// turns it on.
///
/// ```
/// use kernel::{Feature, JobKind, Schedule, Weekday, When};
///
/// pub const WEEKLY_REPORT: Feature = Feature::new("sales:WeeklyReport", "Email each week's sales.")
///     .lasting()
///     .all_or_nothing();
///
/// pub const SEND_WEEKLY_REPORT: JobKind = JobKind::new("sales:SendWeeklyReport");
/// pub const CLOSE_UNPAID: JobKind = JobKind::new("sales:CloseUnpaid").with_max_attempts(3);
///
/// pub const SCHEDULES: &[Schedule] = &[
///     Schedule::behind(
///         WEEKLY_REPORT,
///         SEND_WEEKLY_REPORT,
///         When::weekly_on(Weekday::Monday, 6, 30),
///     ),
///     Schedule::always(CLOSE_UNPAID, When::every_minutes(15)),
/// ];
/// ```
///
/// Two of its runs never go at once. A time that comes while the job of an
/// earlier one waits, runs or is to be tried again is left out. Where no
/// worker ran for a while, one job makes up for every time that was missed,
/// and is for the newest of them. A schedule that is new begins with its next
/// time.
///
/// As any job, one may run twice, so its handler must allow for that. Of
/// those that die, the newest is kept for an admin, and the one before goes,
/// unless the kind is [`never_swept`](JobKind::never_swept).
///
/// A module may queue the kind for other work too. A job that carries anything
/// but a [`ScheduledRun`], or that works for a [tenant](NewJob::in_tenant), has
/// nothing to do with the schedule, whose own jobs work for the deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    kind: JobKind,
    when: When,
    feature: Option<Feature>,
}

impl Schedule {
    /// Queues a job of `kind` at each time of `when`, once an admin has
    /// turned `feature` on, and until they turn it off. While it is off, its
    /// times pass, and nothing makes up for them. A job whose turn comes
    /// after the feature was turned off is dropped, so the handler need not
    /// ask for it.
    ///
    /// The system runs it, whom a rollout to some users never includes, so
    /// the feature has to be [`all_or_nothing`](Feature::all_or_nothing). One
    /// that is not does not compile.
    pub const fn behind(feature: Feature, kind: JobKind, when: When) -> Self {
        assert!(
            feature.is_all_or_nothing(),
            "the feature of a schedule has to be all_or_nothing(): the system runs the job, and \
             a rollout to some users never includes it"
        );
        Self {
            kind,
            when,
            feature: Some(feature),
        }
    }

    /// Queues a job of `kind` at each time of `when`, in every deployment
    /// that has the module on, and no flag stops it: for what the module
    /// cannot do without.
    pub const fn always(kind: JobKind, when: When) -> Self {
        Self {
            kind,
            when,
            feature: None,
        }
    }

    /// The kind of its jobs, which names it: a kind has one schedule at most.
    pub const fn kind(self) -> JobKind {
        self.kind
    }

    pub const fn when(self) -> When {
        self.when
    }

    /// What turns it on: `None` for one that always runs.
    pub const fn feature(self) -> Option<Feature> {
        self.feature
    }
}

/// What the job of a [`Schedule`] carries, for its handler:
///
/// ```
/// # use kernel::{AppError, Job, ScheduledRun, Timestamp};
/// # fn handle(job: &Job) -> Result<Timestamp, AppError> {
/// let ScheduledRun { time } = job.payload()?;
/// # Ok(time)
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledRun {
    /// The time that the job is for: the newest that had come as it began,
    /// and the same in each of its tries. Go by it, and not by the clock, to
    /// tell which day a daily summary is about. The job runs a moment later,
    /// or long after where no worker was free.
    pub time: Timestamp,
}

impl ScheduledRun {
    /// The job of `kind` that a use case queues where somebody asks for a run
    /// now. While one that was asked for waits, runs or is to be tried again,
    /// another queues nothing. The times of the schedule still get their jobs.
    ///
    /// A use case that does an earlier time again queues [`NewJob::new`] with
    /// this run, and no key. Either job waits for its turn, and runs for this
    /// time. One that a tenant's request queues is that tenant's alone, and no
    /// run of the schedule: it waits for none.
    pub fn job(self, kind: JobKind) -> Result<NewJob, AppError> {
        Ok(NewJob::new(kind, &self)?.unique_by("asked for"))
    }
}

/// The times of a [`Schedule`], in UTC. A mistake in a constant does not
/// compile:
///
/// ```compile_fail
/// const AT_25: kernel::When = kernel::When::daily_at(25, 0);
/// # fn main() { let _ = AT_25; }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct When(Times);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Times {
    EveryMinutes(u32),
    Daily(TimeOfDay),
    Weekly(Weekday, TimeOfDay),
    Monthly(u8, TimeOfDay),
}

/// A day of the week, for [`When::weekly_on`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimeOfDay {
    hour: u8,
    minute: u8,
}

const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;

impl When {
    /// The most that [`every_minutes`](Self::every_minutes) takes: 28 days.
    pub const MOST_MINUTES: u32 = 28 * 24 * 60;

    /// Every `minutes` minutes, from 1 to [`MOST_MINUTES`](Self::MOST_MINUTES),
    /// counted from the start of 1970: 15 is at :00, :15, :30 and :45 of each
    /// hour. A number that divides a day, of 1,440 minutes, begins again at
    /// each midnight, and any other shifts from one day to the next.
    pub const fn every_minutes(minutes: u32) -> Self {
        assert!(
            minutes >= 1 && minutes <= Self::MOST_MINUTES,
            "a schedule runs once a minute at most, and every 28 days at least"
        );
        Self(Times::EveryMinutes(minutes))
    }

    /// Each day, at a time from 0:00 to 23:59.
    pub const fn daily_at(hour: u8, minute: u8) -> Self {
        Self(Times::Daily(TimeOfDay::new(hour, minute)))
    }

    /// Each week, on `day`.
    pub const fn weekly_on(day: Weekday, hour: u8, minute: u8) -> Self {
        Self(Times::Weekly(day, TimeOfDay::new(hour, minute)))
    }

    /// Each month, on `day`, from 1 to 28: every month has those.
    pub const fn monthly_on(day: u8, hour: u8, minute: u8) -> Self {
        assert!(
            day >= 1 && day <= 28,
            "a day of the month is from 1 to 28: not every month has the others"
        );
        Self(Times::Monthly(day, TimeOfDay::new(hour, minute)))
    }

    /// The newest of its times that has come by `now`, which may be one.
    pub fn latest(self, now: Timestamp) -> Timestamp {
        let now = now.timestamp();
        let latest = match self.0 {
            Times::EveryMinutes(minutes) => Some(newest(i64::from(minutes) * MINUTE, 0, now)),
            Times::Daily(at) => Some(newest(DAY, at.seconds(), now)),
            Times::Weekly(day, at) => {
                // 1970 began on a Thursday.
                let days = day as i64 - Weekday::Thursday as i64;
                Some(newest(7 * DAY, days * DAY + at.seconds(), now))
            }
            Times::Monthly(day, at) => newest_of_months(day, at.seconds(), now),
        };
        // Only a clock at the very start of what a time can hold has none.
        latest
            .and_then(|seconds| Timestamp::from_timestamp(seconds, 0))
            .unwrap_or(Timestamp::MIN)
    }
}

/// The newest until `now` of the times that come every `span` seconds, one of
/// which is `one`. All are in seconds since 1970.
fn newest(span: i64, one: i64, now: i64) -> i64 {
    now - (now - one).rem_euclid(span)
}

/// The newest until `now` of the times that come `at` seconds into the `day`
/// of each month.
fn newest_of_months(day: u8, at: i64, now: i64) -> Option<i64> {
    let on = |date: Date| -> Option<i64> {
        let midnight = date.replace_day(day).ok()?.midnight().as_utc();
        Some(midnight.unix_timestamp() + at)
    };
    let today = UtcDateTime::from_unix_timestamp(now).ok()?.date();
    let of_this_month = on(today)?;
    if of_this_month <= now {
        return Some(of_this_month);
    }
    on(today.replace_day(1).ok()?.previous_day()?)
}

impl TimeOfDay {
    const fn new(hour: u8, minute: u8) -> Self {
        assert!(
            hour <= 23 && minute <= 59,
            "a time of day is from 0:00 to 23:59, in UTC"
        );
        Self { hour, minute }
    }

    fn seconds(self) -> i64 {
        (i64::from(self.hour) * 60 + i64::from(self.minute)) * MINUTE
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02} UTC", self.hour, self.minute)
    }
}

/// For the log: `every 15 minutes`, `each Monday at 06:30 UTC`.
impl fmt::Display for When {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Times::EveryMinutes(1) => f.write_str("every minute"),
            Times::EveryMinutes(minutes) => write!(f, "every {minutes} minutes"),
            Times::Daily(at) => write!(f, "each day at {at}"),
            Times::Weekly(day, at) => write!(f, "each {day:?} at {at}"),
            Times::Monthly(day, at) => write!(f, "on day {day} of each month at {at}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::panic::catch_unwind;

    use proptest::prelude::*;

    use super::*;
    use crate::{Job, TimeDelta};

    const DAILY_SUMMARY: Feature = Feature::new("orders:DailySummary", "Email a summary.");
    const SEND_DAILY_SUMMARY: JobKind = JobKind::new("orders:SendDailySummary");

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn a_schedule_is_behind_a_feature_or_always_runs() {
        let feature = DAILY_SUMMARY.all_or_nothing();
        let when = When::daily_at(6, 30);

        let behind = Schedule::behind(feature, SEND_DAILY_SUMMARY, when);
        let always = Schedule::always(SEND_DAILY_SUMMARY, when);

        assert_eq!(behind.feature(), Some(feature));
        assert_eq!(always.feature(), None);
        for schedule in [behind, always] {
            assert_eq!(
                (schedule.kind(), schedule.when()),
                (SEND_DAILY_SUMMARY, when)
            );
        }
    }

    /// A rollout to some users would show it as on, and it would never run.
    #[test]
    fn a_feature_that_may_be_on_for_some_users_turns_no_schedule_on() {
        let made = catch_unwind(|| {
            Schedule::behind(DAILY_SUMMARY, SEND_DAILY_SUMMARY, When::daily_at(6, 30))
        });

        assert!(made.is_err());
    }

    #[test]
    fn a_time_that_does_not_exist_is_refused() {
        let wrong: [fn() -> When; 9] = [
            || When::every_minutes(0),
            || When::every_minutes(40_321),
            || When::daily_at(24, 0),
            || When::daily_at(0, 60),
            || When::weekly_on(Weekday::Monday, 24, 0),
            || When::weekly_on(Weekday::Monday, 0, 60),
            || When::monthly_on(0, 0, 0),
            || When::monthly_on(29, 0, 0),
            || When::monthly_on(1, 24, 0),
        ];

        for (index, when) in wrong.into_iter().enumerate() {
            assert!(catch_unwind(when).is_err(), "the one at {index}");
        }
        // The last of each that does.
        When::every_minutes(40_320);
        When::daily_at(23, 59);
        When::monthly_on(28, 23, 59);
    }

    #[test]
    fn the_latest_time_is_the_newest_that_has_come() {
        let quarter_hours = When::every_minutes(15);
        let daily = When::daily_at(6, 30);
        let weekly = When::weekly_on(Weekday::Monday, 6, 30);
        let monthly = When::monthly_on(28, 6, 30);
        for (when, now, latest) in [
            (
                quarter_hours,
                "2027-01-01T00:14:59.999Z",
                "2027-01-01T00:00:00Z",
            ),
            (
                quarter_hours,
                "2027-01-01T00:15:00Z",
                "2027-01-01T00:15:00Z",
            ),
            (daily, "2027-01-01T06:29:59.999Z", "2026-12-31T06:30:00Z"),
            (daily, "2027-01-01T06:30:00Z", "2027-01-01T06:30:00Z"),
            // 2027-01-04 is a Monday.
            (weekly, "2027-01-04T06:29:59Z", "2026-12-28T06:30:00Z"),
            (weekly, "2027-01-04T06:30:00Z", "2027-01-04T06:30:00Z"),
            (weekly, "2027-01-10T23:59:59Z", "2027-01-04T06:30:00Z"),
            (monthly, "2027-01-28T06:29:59Z", "2026-12-28T06:30:00Z"),
            (monthly, "2027-01-28T06:30:00Z", "2027-01-28T06:30:00Z"),
            // The last day of a month, and the first of the next.
            (monthly, "2028-02-29T23:59:59Z", "2028-02-28T06:30:00Z"),
            (monthly, "2028-03-01T00:00:00Z", "2028-02-28T06:30:00Z"),
            // Before 1970, and at the start of all times.
            (daily, "1969-12-31T06:29:00Z", "1969-12-30T06:30:00Z"),
            (weekly, "1969-12-29T06:30:00Z", "1969-12-29T06:30:00Z"),
        ] {
            assert_eq!(when.latest(time(now)), time(latest), "{when} by {now}");
        }
        assert_eq!(monthly.latest(Timestamp::MIN), Timestamp::MIN);
    }

    #[test]
    fn the_log_reads_when_a_schedule_runs() {
        let said = [
            When::every_minutes(1),
            When::every_minutes(15),
            When::daily_at(6, 5),
            When::weekly_on(Weekday::Sunday, 23, 59),
            When::monthly_on(1, 0, 0),
        ]
        .map(|when| when.to_string());

        assert_eq!(
            said,
            [
                "every minute",
                "every 15 minutes",
                "each day at 06:05 UTC",
                "each Sunday at 23:59 UTC",
                "on day 1 of each month at 00:00 UTC",
            ]
        );
    }

    #[test]
    fn a_job_says_which_time_it_is_for() {
        let run = ScheduledRun {
            time: time("2027-01-01T06:30:00Z"),
        };

        let queued = run.job(SEND_DAILY_SUMMARY).unwrap();
        let job = Job::new(
            uuid::Uuid::nil(),
            queued.kind(),
            queued.payload(),
            1,
            run.time,
        );

        assert_eq!(queued.payload(), r#"{"time":"2027-01-01T06:30:00Z"}"#);
        assert_eq!(job.payload::<ScheduledRun>().unwrap(), run);
        assert_eq!(queued.unique_key(), Some("asked for"));
        assert_eq!(queued.run_at(), None, "at once, however late");
    }

    /// A clock and a calendar that only know how to go on by a minute.
    #[derive(Clone, Copy)]
    struct Calendar {
        minutes_since_1970: i64,
        minute: u8,
        hour: u8,
        /// From Monday, 0.
        weekday: u8,
        day: u8,
        month: u8,
        year: u32,
    }

    impl Calendar {
        const START: Self = Self {
            minutes_since_1970: 0,
            minute: 0,
            hour: 0,
            weekday: 3,
            day: 1,
            month: 1,
            year: 1970,
        };

        fn next_minute(&mut self) {
            self.minutes_since_1970 += 1;
            self.minute += 1;
            if self.minute == 60 {
                self.minute = 0;
                self.hour += 1;
            }
            if self.hour == 24 {
                self.hour = 0;
                self.turn_the_page();
            }
        }

        fn next_day(&mut self) {
            self.minutes_since_1970 += 24 * 60;
            self.turn_the_page();
        }

        fn turn_the_page(&mut self) {
            self.weekday = (self.weekday + 1) % 7;
            let leap = self.year.is_multiple_of(4)
                && (!self.year.is_multiple_of(100) || self.year.is_multiple_of(400));
            let days = match self.month {
                2 if leap => 29,
                2 => 28,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            self.day += 1;
            if self.day > days {
                self.day = 1;
                self.month += 1;
            }
            if self.month > 12 {
                self.month = 1;
                self.year += 1;
            }
        }

        fn is_one_of(&self, when: When) -> bool {
            let at = |time: TimeOfDay| (self.hour, self.minute) == (time.hour, time.minute);
            match when.0 {
                Times::EveryMinutes(minutes) => self.minutes_since_1970 % i64::from(minutes) == 0,
                Times::Daily(time) => at(time),
                Times::Weekly(day, time) => at(time) && self.weekday == day as u8,
                Times::Monthly(day, time) => at(time) && self.day == day,
            }
        }
    }

    fn any_when() -> impl Strategy<Value = When> {
        let weekday = prop_oneof![
            Just(Weekday::Monday),
            Just(Weekday::Tuesday),
            Just(Weekday::Wednesday),
            Just(Weekday::Thursday),
            Just(Weekday::Friday),
            Just(Weekday::Saturday),
            Just(Weekday::Sunday),
        ];
        prop_oneof![
            (1..=When::MOST_MINUTES).prop_map(When::every_minutes),
            (0..24_u8, 0..60_u8).prop_map(|(hour, minute)| When::daily_at(hour, minute)),
            (weekday, 0..24_u8, 0..60_u8)
                .prop_map(|(day, hour, minute)| When::weekly_on(day, hour, minute)),
            (1..=28_u8, 0..24_u8, 0..60_u8)
                .prop_map(|(day, hour, minute)| When::monthly_on(day, hour, minute)),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Over the 60 days after any day until 2200, which hold two times of
        /// every schedule but for the rarest.
        #[test]
        fn the_latest_time_is_the_one_that_a_plain_count_of_minutes_finds(
            when in any_when(),
            days in 0..84_000_u32,
            seconds in 0..60_i64,
        ) {
            let mut calendar = Calendar::START;
            for _ in 0..days {
                calendar.next_day();
            }
            let mut newest = None;
            for minute in 0..60 * 24 * 60 {
                let now = calendar.minutes_since_1970 * MINUTE;
                let is_one = calendar.is_one_of(when);
                if is_one {
                    newest = Some(now);
                }
                // At each of its times, a minute before, and now and then.
                let mut next = calendar;
                next.next_minute();
                if is_one || next.is_one_of(when) || minute % 997 == 0 {
                    let now = Timestamp::from_timestamp(now, 0).unwrap();
                    let now = now + TimeDelta::seconds(seconds);
                    let latest = when.latest(now);
                    match newest {
                        Some(newest) => prop_assert_eq!(latest.timestamp(), newest),
                        None => prop_assert!(latest < now),
                    }
                }
                calendar = next;
            }
        }
    }
}
