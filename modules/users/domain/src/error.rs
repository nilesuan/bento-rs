use kernel::AppError;

/// Everything that can go wrong in the users domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UserError {
    #[error("email address is invalid")]
    InvalidEmail,
    #[error("name must be between 1 and {} characters", crate::UserName::MAX_CHARS)]
    InvalidName,
    #[error("a user with this email already exists")]
    EmailTaken,
    #[error("user not found")]
    NotFound,
    /// A deleted user's data is still being erased under the id that an
    /// account would be made with (ADR 0094).
    #[error("a deleted user's data is still being erased under this id; try again later")]
    ErasurePending,
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<UserError> for AppError {
    fn from(err: UserError) -> Self {
        let message = err.to_string();
        match err {
            UserError::InvalidEmail => AppError::validation("users.invalid_email", message),
            UserError::InvalidName => AppError::validation("users.invalid_name", message),
            UserError::EmailTaken => AppError::conflict("users.email_taken", message),
            UserError::NotFound => AppError::not_found("users.not_found", message),
            UserError::ErasurePending => AppError::conflict("users.erasure_pending", message),
        }
    }
}
