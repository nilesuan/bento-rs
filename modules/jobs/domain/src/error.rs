use kernel::AppError;

/// Everything that can go wrong in the jobs domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobsError {
    #[error("no dead job has that id")]
    NotFound,
    /// A module queued a job of a kind that no module declares: a bug.
    #[error("no module declares the job kind {0:?}; add it to the module's JOBS")]
    UnknownKind(String),
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<JobsError> for AppError {
    fn from(err: JobsError) -> Self {
        match err {
            JobsError::NotFound => AppError::not_found("jobs.not_found", err.to_string()),
            JobsError::UnknownKind(_) => AppError::internal(err),
        }
    }
}
