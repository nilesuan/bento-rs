//! A job, as the message that carries it through a broker holds it: the
//! body of an SQS or a RabbitMQ message, in JSON. A message cannot change
//! once sent, so giving a job back sends a new one.

use chrono::{DateTime, Utc};
use jobs_domain::{JobId, QueuedJob};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A job, as its message holds it.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Body {
    id: Uuid,
    kind: String,
    payload: String,
    pub(crate) run_at: DateTime<Utc>,
    /// The tries made before the message was sent. The broker counts those
    /// since.
    tries: u32,
    enqueued_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trace: Option<String>,
    /// Absent from the messages of a release that does not pass jobs over,
    /// and ignored by one: serde skips a field it does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    passed_over_at: Option<DateTime<Utc>>,
}

impl Body {
    /// `job`, due at `run_at` after the tries it has had.
    pub(crate) fn of(job: &QueuedJob, run_at: DateTime<Utc>, last_error: Option<&str>) -> Self {
        Self {
            id: job.id().as_uuid(),
            kind: job.kind().to_owned(),
            payload: job.payload().to_owned(),
            run_at,
            tries: job.attempts(),
            enqueued_at: job.enqueued_at(),
            last_error: last_error.map(str::to_owned),
            trace: job.trace().map(str::to_owned),
            passed_over_at: job.passed_over_at(),
        }
    }

    /// `job` after a try that failed with `error`, due again at `run_at`.
    /// A worker that knows its kind has tried it, so it is no longer passed
    /// over.
    pub(crate) fn retried(job: &QueuedJob, run_at: DateTime<Utc>, error: &str) -> Self {
        Self {
            passed_over_at: None,
            ..Self::of(job, run_at, Some(error))
        }
    }

    /// `job`, which a worker that does not know its kind has claimed and
    /// passes over, due again at `run_at`: without the try the claim
    /// counted, and passed over since `since`.
    pub(crate) fn passed_over(
        job: &QueuedJob,
        run_at: DateTime<Utc>,
        since: DateTime<Utc>,
    ) -> Self {
        Self {
            tries: job.attempts().saturating_sub(1),
            passed_over_at: Some(since),
            ..Self::of(job, run_at, job.last_error())
        }
    }

    pub(crate) fn id(&self) -> Uuid {
        self.id
    }

    /// The same job after `tries_since` tries that the broker counted: what
    /// a new message for it holds, since the broker counts again from
    /// nothing for each message.
    pub(crate) fn tried(mut self, tries_since: u32) -> Self {
        self.tries = self.tries.saturating_add(tries_since);
        self
    }

    /// The job, claimed until `lease_until`, after the tries its message
    /// holds and the `tries_since` that the broker counted, this one
    /// included.
    pub(crate) fn into_job(self, lease_until: DateTime<Utc>, tries_since: u32) -> QueuedJob {
        QueuedJob::restore(
            JobId::from_uuid(self.id),
            self.kind,
            self.payload,
            lease_until,
            self.tries.saturating_add(tries_since),
            self.enqueued_at,
            self.last_error,
            self.trace,
            self.passed_over_at,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_holds_the_job_and_its_tries() {
        let enqueued = DateTime::UNIX_EPOCH;
        let job = QueuedJob::restore(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent".to_owned(),
            r#"{"key":"files/1"}"#.to_owned(),
            enqueued,
            3,
            enqueued,
            None,
            None,
            None,
        );

        let text = serde_json::to_string(&Body::of(&job, enqueued, Some("down"))).unwrap();

        assert_eq!(
            text,
            r#"{"id":"00000000-0000-0000-0000-000000000000","kind":"files:DeleteContent","payload":"{\"key\":\"files/1\"}","runAt":"1970-01-01T00:00:00Z","tries":3,"enqueuedAt":"1970-01-01T00:00:00Z","lastError":"down"}"#
        );
        let read: Body = serde_json::from_str(&text).unwrap();
        let lease_until = enqueued + chrono::TimeDelta::minutes(2);
        let claimed = read.into_job(lease_until, 2);
        assert_eq!(
            (
                claimed.attempts(),
                claimed.last_error(),
                claimed.trace(),
                claimed.run_at()
            ),
            (5, Some("down"), None, lease_until),
            "three tries before it was sent, and two since"
        );
    }

    #[test]
    fn a_message_holds_its_times_as_it_always_has() {
        // A message waits in the broker while a deploy runs, so a new time
        // type writes the same text, and reads what this one wrote: 0, 3, 6
        // or 9 digits, the fewest that hold the time (#114).
        let at = |nanos| DateTime::from_timestamp(1_796_809_691, nanos).unwrap();
        let job = QueuedJob::restore(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent".to_owned(),
            "{}".to_owned(),
            at(0),
            1,
            at(120_000_000),
            None,
            None,
            None,
        );

        let text =
            serde_json::to_string(&Body::passed_over(&job, at(123_456_789), at(123_456_000)))
                .unwrap();

        assert_eq!(
            text,
            r#"{"id":"00000000-0000-0000-0000-000000000000","kind":"files:DeleteContent","payload":"{}","runAt":"2026-12-09T09:48:11.123456789Z","tries":0,"enqueuedAt":"2026-12-09T09:48:11.120Z","passedOverAt":"2026-12-09T09:48:11.123456Z"}"#
        );
        for (time, nanos) in [
            ("2026-12-09T09:48:11Z", 0),
            ("2026-12-09T09:48:11.120Z", 120_000_000),
            ("2026-12-09T09:48:11.123456Z", 123_456_000),
            ("2026-12-09T09:48:11.123456789Z", 123_456_789),
        ] {
            let read: Body = serde_json::from_str(&format!(
                r#"{{"id":"00000000-0000-0000-0000-000000000000","kind":"files:DeleteContent","payload":"{{}}","runAt":"{time}","tries":0,"enqueuedAt":"{time}","passedOverAt":"{time}"}}"#
            ))
            .unwrap();

            assert_eq!(
                (read.run_at, read.enqueued_at, read.passed_over_at),
                (at(nanos), at(nanos), Some(at(nanos))),
                "{time}"
            );
        }
    }

    #[test]
    fn a_job_sent_again_keeps_the_tries_the_broker_counted() {
        let at = DateTime::UNIX_EPOCH;
        let job = QueuedJob::restore(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent".to_owned(),
            "{}".to_owned(),
            at,
            3,
            at,
            None,
            None,
            None,
        );

        let again = Body::of(&job, at, None).tried(2);

        assert_eq!(
            again.into_job(at, 1).attempts(),
            6,
            "three in the first message, two that the broker counted, and this one"
        );
    }

    #[test]
    fn a_job_passed_over_is_sent_without_the_try_of_its_claim() {
        let at = DateTime::UNIX_EPOCH;
        let since = at + chrono::TimeDelta::seconds(30);
        let claimed = QueuedJob::restore(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent".to_owned(),
            "{}".to_owned(),
            at,
            3,
            at,
            Some("down".to_owned()),
            None,
            None,
        );

        let text = serde_json::to_string(&Body::passed_over(&claimed, at, since)).unwrap();
        let passed: Body = serde_json::from_str(&text).unwrap();
        let next = passed.into_job(at, 1);

        assert_eq!(
            (next.attempts(), next.last_error(), next.passed_over_at()),
            (3, Some("down"), Some(since)),
            "two tries before, none for the pass over, and this one"
        );
        let retried = Body::retried(&next, at, "still down").into_job(at, 1);
        assert_eq!(
            (retried.attempts(), retried.passed_over_at()),
            (4, None),
            "a worker that knows the kind tried it"
        );
    }

    #[test]
    fn a_message_of_a_release_that_passes_nothing_over_reads_as_never_passed_over() {
        let text = r#"{"id":"00000000-0000-0000-0000-000000000000","kind":"files:DeleteContent","payload":"{}","runAt":"1970-01-01T00:00:00Z","tries":0,"enqueuedAt":"1970-01-01T00:00:00Z"}"#;

        let read: Body = serde_json::from_str(text).unwrap();

        assert_eq!(
            read.into_job(DateTime::UNIX_EPOCH, 1).passed_over_at(),
            None
        );
    }
}
