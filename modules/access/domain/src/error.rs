use kernel::AppError;

/// Everything that can go wrong in the access domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    #[error("role names are lower-case letters, digits and underscores, starting with a letter")]
    InvalidRoleName,
    #[error("role not found")]
    UnknownRole,
    #[error("user not found")]
    UnknownUser,
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<AccessError> for AppError {
    fn from(err: AccessError) -> Self {
        let message = err.to_string();
        match err {
            AccessError::InvalidRoleName => {
                AppError::validation("access.invalid_role_name", message)
            }
            AccessError::UnknownRole => AppError::not_found("access.unknown_role", message),
            AccessError::UnknownUser => AppError::not_found("access.unknown_user", message),
        }
    }
}
