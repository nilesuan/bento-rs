use std::sync::Arc;

use async_trait::async_trait;
use kernel::{AppError, ErasedUser, UserEraser};
use notifications_domain::NotificationRepository;

/// The notifications module's [`UserEraser`]: deletes the emails in the
/// outbox to a user who was deleted, sent, pending or failed, so that none
/// still waiting is sent. Those about their account go whenever they were
/// queued, even by a request that was still running when the account went,
/// and to whatever address; those to their address that name no account,
/// only up to `until`, since someone else may have the address since. One
/// about another account is never theirs, even with their address: someone
/// who signed up again with it keeps their emails.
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
            .delete_addressed_to(user.id, &user.email, user.until)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Clock, FixedClock, SystemClock, TimeDelta, Timestamp, testing::FakeJobs};
    use notifications_domain::Message;
    use notifications_infrastructure::InMemoryNotificationRepository;
    use uuid::Uuid;

    use super::*;
    use crate::{QueueEmail, QueueEmailInput};

    async fn queue(
        outbox: &Arc<InMemoryNotificationRepository>,
        account: Option<Uuid>,
        to: &str,
        at: Timestamp,
    ) {
        QueueEmail::new(
            outbox.clone(),
            Arc::new(FakeJobs::new()),
            Arc::new(FixedClock(at)),
        )
        .execute(QueueEmailInput {
            account_id: account,
            to: to.to_owned(),
            subject: "Confirm your email address".to_owned(),
            body: "https://app.example/verify#token=secret".to_owned(),
        })
        .await
        .unwrap();
    }

    fn left(outbox: &InMemoryNotificationRepository) -> Vec<(Option<Uuid>, String, Timestamp)> {
        outbox
            .all()
            .iter()
            .map(|notification| {
                let Message::Email(email) = notification.message();
                (
                    notification.account_id(),
                    email.to().as_str().to_owned(),
                    notification.created_at(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn deletes_her_emails_whenever_queued_and_those_to_her_address_alone_until_then() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let until = SystemClock.now();
        let (before, after) = (until - TimeDelta::minutes(1), until + TimeDelta::minutes(1));
        let (ada, bob, new_ada) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        queue(&outbox, Some(ada), "ada@example.com", before).await;
        // Queued by a request that was still running when her account went,
        // and about her account at an address it had before.
        queue(&outbox, Some(ada), "ada@example.com", after).await;
        queue(&outbox, Some(ada), "ada@old.example.com", before).await;
        queue(&outbox, None, "Ada@Example.com", before).await;
        queue(&outbox, Some(bob), "bob@example.com", before).await;
        // Someone signed up again with her address, before the erasure ran:
        // the new account's emails, and one to the address alone, after.
        queue(&outbox, Some(new_ada), "ada@example.com", before).await;
        queue(&outbox, None, "ada@example.com", after).await;
        let eraser = EraseRecipient::new(outbox.clone());
        let user = ErasedUser {
            id: ada,
            email: "ada@example.com".to_owned(),
            until,
            deleted_by: kernel::Author::System,
        };

        eraser.erase_user(&user).await.unwrap();
        eraser.erase_user(&user).await.unwrap();

        assert_eq!(
            left(&outbox),
            [
                (Some(bob), "bob@example.com".to_owned(), before),
                (Some(new_ada), "ada@example.com".to_owned(), before),
                (None, "ada@example.com".to_owned(), after),
            ]
        );
    }
}
