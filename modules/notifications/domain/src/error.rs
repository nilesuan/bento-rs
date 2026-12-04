use kernel::AppError;

use crate::Subject;

/// Everything that can go wrong in the notifications domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotificationError {
    #[error("recipient is not a valid email address")]
    InvalidRecipient,
    #[error("subject must be one line of 1 to {} characters", Subject::MAX_CHARS)]
    InvalidSubject,
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<NotificationError> for AppError {
    fn from(err: NotificationError) -> Self {
        let message = err.to_string();
        match err {
            NotificationError::InvalidRecipient => {
                AppError::validation("notifications.invalid_recipient", message)
            }
            NotificationError::InvalidSubject => {
                AppError::validation("notifications.invalid_subject", message)
            }
        }
    }
}
