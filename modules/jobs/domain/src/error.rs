use kernel::AppError;

/// The code of a request to a webhook that nothing shows to be its sender's.
pub const WEBHOOK_REFUSED: &str = "jobs.webhook_refused";

/// Everything that can go wrong in the jobs domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobsError {
    #[error("no dead job has that id")]
    NotFound,
    /// A module queued a job of a kind that no module declares: a bug.
    #[error("no module declares the job kind {0:?}; add it to the module's JOBS")]
    UnknownKind(String),
    /// A module queued a job whose payload is larger than any queue takes:
    /// a bug.
    #[error(
        "the payload of a {kind} job is {bytes} bytes, more than the {max} a job may carry: \
         put ids in it, not records",
        max = crate::MAX_PAYLOAD_BYTES
    )]
    PayloadTooLarge { kind: String, bytes: usize },
    /// A dead job that an admin retried is of a kind that no module
    /// declares any more: no handler would run it.
    #[error(
        "no module declares the job kind {0:?} any more, so nothing would run it: deploy one \
         that does, or delete the dead job"
    )]
    KindNotDeclared(String),
    /// An admin retried a dead job that the queue still holds: its worker
    /// has yet to take it out, or an earlier retry queued it. The retry
    /// changed nothing.
    #[error(
        "the queue still holds the job: its worker has yet to take it out, or an earlier retry \
         queued it. Nothing changed; retry in a moment"
    )]
    StillQueued,
    /// A request to a webhook does not show that the webhook's sender sent
    /// it. The caller is not told why, since it may be anybody: the log says
    /// it.
    #[error(
        "this request does not show that it is from the sender that this webhook takes requests \
         from; the server's log says why"
    )]
    WebhookRefused,
    /// A webhook's sender signed something that the module cannot read, for
    /// a reason that its error gives.
    #[error("{0}")]
    WebhookUnreadable(String),
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<JobsError> for AppError {
    fn from(err: JobsError) -> Self {
        match err {
            JobsError::NotFound => AppError::not_found("jobs.not_found", err.to_string()),
            JobsError::UnknownKind(_) | JobsError::PayloadTooLarge { .. } => {
                AppError::internal(err)
            }
            JobsError::KindNotDeclared(_) => {
                AppError::conflict("jobs.kind_not_declared", err.to_string())
            }
            JobsError::StillQueued => AppError::conflict("jobs.still_queued", err.to_string()),
            JobsError::WebhookRefused => AppError::unauthorized(WEBHOOK_REFUSED, err.to_string()),
            JobsError::WebhookUnreadable(_) => {
                AppError::validation(kernel::webhooks::UNREADABLE, err.to_string())
            }
        }
    }
}
