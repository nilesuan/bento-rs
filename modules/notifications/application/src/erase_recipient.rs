use std::sync::Arc;

use async_trait::async_trait;
use kernel::{AppError, ErasedUser, UserEraser};
use notifications_domain::NotificationRepository;

/// The notifications module's [`UserEraser`]: deletes every email in the
/// outbox addressed to a user who was deleted, sent, pending or failed, so
/// that none still waiting is sent. The outbox knows people by address
/// only, which is why the users module passes it on.
///
/// What was sent is in the recipient's mailbox, and in the provider's
/// records for as long as it keeps them: erasing it there is not this
/// server's to do.
#[derive(Clone)]
pub struct EraseRecipient {
    notifications: Arc<dyn NotificationRepository>,
}

impl EraseRecipient {
    pub fn new(notifications: Arc<dyn NotificationRepository>) -> Self {
        Self { notifications }
    }
}

#[async_trait]
impl UserEraser for EraseRecipient {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.notifications
            .delete_addressed_to(user.id, &user.email, user.deleted_at)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeDelta, Utc};
    use kernel::{Clock, FixedClock, SystemClock};
    use notifications_domain::Message;
    use notifications_infrastructure::InMemoryNotificationRepository;
    use uuid::Uuid;

    use super::*;
    use crate::{QueueEmail, QueueEmailInput};

    async fn queue(outbox: &Arc<InMemoryNotificationRepository>, to: &str, at: DateTime<Utc>) {
        QueueEmail::new(outbox.clone(), Arc::new(FixedClock(at)))
            .execute(QueueEmailInput {
                account_id: None,
                to: to.to_owned(),
                subject: "Confirm your email address".to_owned(),
                body: "https://app.example/verify?token=secret".to_owned(),
            })
            .await
            .unwrap();
    }

    fn recipients(outbox: &InMemoryNotificationRepository) -> Vec<(String, DateTime<Utc>)> {
        outbox
            .all()
            .iter()
            .map(|notification| {
                let Message::Email(email) = notification.message();
                (email.to().as_str().to_owned(), notification.created_at())
            })
            .collect()
    }

    #[tokio::test]
    async fn deletes_the_emails_addressed_to_the_user_until_they_were_deleted() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let deleted_at = SystemClock.now();
        let (before, after) = (
            deleted_at - TimeDelta::minutes(1),
            deleted_at + TimeDelta::minutes(1),
        );
        queue(&outbox, "ada@example.com", before).await;
        queue(&outbox, "bob@example.com", before).await;
        // Someone signed up again with her address, before the erasure ran.
        queue(&outbox, "ada@example.com", after).await;
        let eraser = EraseRecipient::new(outbox.clone());
        let user = ErasedUser {
            id: Uuid::now_v7(),
            email: "ada@example.com".to_owned(),
            deleted_at,
        };

        eraser.erase_user(&user).await.unwrap();
        eraser.erase_user(&user).await.unwrap();

        assert_eq!(
            recipients(&outbox),
            [
                ("bob@example.com".to_owned(), before),
                ("ada@example.com".to_owned(), after),
            ]
        );
    }
}
