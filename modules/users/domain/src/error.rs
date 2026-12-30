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
    /// What somebody may do goes by their id alone, so no person has an
    /// account under the id of a program's.
    #[error("a service account has this id, or had it, and no person ever does")]
    IdOfServiceAccount,
    /// As [`Self::IdOfServiceAccount`], by something in the database that
    /// whoever can write there can add about a person, too.
    #[error(
        "the database says that a service account had this id, and whoever can write there can \
         have it say so of a person. Make sure of it, as docs/product/runbook.md says in RB-12"
    )]
    SaidToBeServiceAccount,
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
            UserError::IdOfServiceAccount => {
                AppError::conflict("users.id_of_service_account", message)
            }
            UserError::SaidToBeServiceAccount => {
                AppError::conflict("users.said_to_be_service_account", message)
            }
        }
    }
}
