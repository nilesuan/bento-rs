use async_trait::async_trait;
use kernel::AppError;
use notifications_contracts::{EmailMessage, Notifier};

use crate::{QueueEmail, QueueEmailInput};

/// The notifications module's implementation of its public contract,
/// [`Notifier`]. `framework` passes it to the modules that need it.
#[derive(Clone)]
pub struct NotifierService {
    queue_email: QueueEmail,
}

impl NotifierService {
    pub fn new(queue_email: QueueEmail) -> Self {
        Self { queue_email }
    }
}

#[async_trait]
impl Notifier for NotifierService {
    async fn send_email(&self, message: EmailMessage) -> Result<(), AppError> {
        self.queue_email
            .execute(QueueEmailInput {
                account_id: message.account_id,
                to: message.to,
                subject: message.subject,
                body: message.body,
            })
            .await?;
        Ok(())
    }
}
