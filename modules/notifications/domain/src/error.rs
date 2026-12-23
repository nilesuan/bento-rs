use std::time::Duration;

use kernel::AppError;

use crate::{NotificationId, Subject};

/// Everything that can go wrong in the notifications domain.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotificationError {
    #[error("recipient is not a valid email address")]
    InvalidRecipient,
    #[error("subject must be one line of 1 to {} characters", Subject::MAX_CHARS)]
    InvalidSubject,
    /// No job can send it any more. Why stays in the outbox, out of the
    /// job's error, which admins and the logs get: a mail server's reply
    /// often repeats the recipient's address.
    #[error("email {0} was given up on; its last_error in the outbox says why")]
    GivenUp(NotificationId),
    /// Its job is to come back once it is due: another job is sending it, or
    /// tried it a moment ago.
    #[error("the email is not due yet; another job is sending it, or has just tried it")]
    NotDue { retry_after: Duration },
    /// The outbox failed before the send, so nothing was tried. Its job is
    /// to come back, once the outbox may answer again.
    #[error("the outbox failed before the email could be sent; it waits there")]
    OutboxFailed { retry_after: Duration },
    /// The provider refuses the sender, whatever the email. Its job is to
    /// come back, once someone may have fixed that.
    #[error("the email provider refuses the sender; the email waits in the outbox")]
    SenderRefused { retry_after: Duration },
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
            NotificationError::GivenUp(_) => AppError::conflict("notifications.given_up", message),
            NotificationError::NotDue { retry_after } => {
                AppError::too_many_requests("notifications.not_due", message, retry_after)
            }
            NotificationError::OutboxFailed { retry_after } => {
                AppError::too_many_requests("notifications.outbox_failed", message, retry_after)
            }
            NotificationError::SenderRefused { retry_after } => {
                AppError::too_many_requests("notifications.sender_refused", message, retry_after)
            }
        }
    }
}
