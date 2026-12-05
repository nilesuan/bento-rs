use chrono::{DateTime, Utc};
use jobs_domain::DeadJob;
use uuid::Uuid;

/// A dead job as use cases return it: plain data, safe to hand to any
/// transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadJobView {
    pub id: Uuid,
    /// Its kind, such as `files:DeleteContent`.
    pub kind: String,
    /// What it carried, as JSON.
    pub payload: String,
    /// How many times it was tried.
    pub attempts: u32,
    pub enqueued_at: DateTime<Utc>,
    pub died_at: DateTime<Utc>,
    /// Why it died.
    pub error: String,
}

impl From<&DeadJob> for DeadJobView {
    fn from(job: &DeadJob) -> Self {
        Self {
            id: job.id().as_uuid(),
            kind: job.kind().to_owned(),
            payload: job.payload().to_owned(),
            attempts: job.attempts(),
            enqueued_at: job.enqueued_at(),
            died_at: job.died_at(),
            error: job.error().to_owned(),
        }
    }
}
