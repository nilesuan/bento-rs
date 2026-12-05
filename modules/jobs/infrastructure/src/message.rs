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
        );

        let again = Body::of(&job, at, None).tried(2);

        assert_eq!(
            again.into_job(at, 1).attempts(),
            6,
            "three in the first message, two that the broker counted, and this one"
        );
    }
}
