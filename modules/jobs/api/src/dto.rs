//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use async_graphql::{Json as JsonScalar, SimpleObject};
use jobs_application::{DeadJobView, Received};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;
use web::DateTime;

/// A job that died: it could never succeed, or it ran out of tries. Retry
/// it once what killed it is fixed, or delete it.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "DeadJob")]
pub struct DeadJobDto {
    pub id: Uuid,
    /// Its kind, such as `files:DeleteContent`.
    pub kind: String,
    /// What it carried, as its module wrote it.
    // Any JSON, in the OpenAPI document.
    #[schema(value_type = Value)]
    pub payload: JsonScalar<Value>,
    /// How many times it was tried.
    pub attempts: u32,
    pub enqueued_at: DateTime,
    pub died_at: DateTime,
    /// Why it died: the error of its last try, with its causes.
    pub error: String,
}

impl From<DeadJobView> for DeadJobDto {
    fn from(job: DeadJobView) -> Self {
        Self {
            id: job.id,
            kind: job.kind,
            // Modules write JSON; anything else would be a bug, shown as text.
            payload: JsonScalar(
                serde_json::from_str(&job.payload).unwrap_or_else(|_| Value::String(job.payload)),
            ),
            attempts: job.attempts,
            enqueued_at: job.enqueued_at.into(),
            died_at: job.died_at.into(),
            error: job.error,
        }
    }
}

/// What became of a request that a webhook's sender signed.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebhookAnswerDto {
    pub outcome: ReceivedDto,
}

/// What became of it: nothing more is to be sent, whichever it is.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReceivedDto {
    /// Its work is queued.
    Accepted,
    /// The same delivery came before, and its work was queued then.
    Repeated,
    /// It is nothing that this server needs to know.
    Ignored,
}

impl From<Received> for WebhookAnswerDto {
    fn from(received: Received) -> Self {
        Self {
            outcome: match received {
                Received::Accepted => ReceivedDto::Accepted,
                Received::Repeated => ReceivedDto::Repeated,
                Received::Ignored => ReceivedDto::Ignored,
            },
        }
    }
}
