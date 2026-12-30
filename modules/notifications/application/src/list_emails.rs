use std::sync::Arc;

use kernel::AppError;
use notifications_domain::{EmailRecord, NotificationRepository, WhichEmails};

/// Shows an operator what became of emails: all that the outbox holds of
/// each but its text, which may hold a link with a token. They cannot look
/// with SQL, since an address is encrypted there, as is what the mail server
/// answered (ADR 0184). Only a command of the program asks, as the system,
/// so it takes no actor (ADR 0033).
#[derive(Clone)]
pub struct ListEmails {
    notifications: Arc<dyn NotificationRepository>,
}

impl ListEmails {
    /// How many it shows: the latest.
    pub const LATEST: u32 = 20;

    pub fn new(notifications: Arc<dyn NotificationRepository>) -> Self {
        Self { notifications }
    }

    /// Those that `which` names, the newest first.
    pub async fn execute(&self, which: &WhichEmails) -> Result<Vec<EmailRecord>, AppError> {
        self.notifications.latest(which, Self::LATEST).await
    }
}

#[cfg(test)]
mod tests {
    use kernel::{FixedClock, SystemClock, TimeDelta, testing::FakeJobs};
    use notifications_domain::EmailAddress;
    use notifications_infrastructure::InMemoryNotificationRepository;

    use super::*;
    use crate::{QueueEmail, QueueEmailInput};

    #[tokio::test]
    async fn shows_the_latest_twenty_to_an_address_and_shows_no_text() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let first = kernel::Clock::now(&SystemClock);
        for minute in 0..25 {
            let queue = QueueEmail::new(
                outbox.clone(),
                Arc::new(FakeJobs::new()),
                Arc::new(FixedClock(first + TimeDelta::minutes(minute))),
            );
            let input = QueueEmailInput {
                account_id: None,
                to: "ada@example.com".to_owned(),
                subject: format!("The {minute}th"),
                body: "https://app.example/verify#token=secret".to_owned(),
            };
            queue.execute(input).await.unwrap();
        }
        let to_ada = WhichEmails::To(EmailAddress::parse("Ada@Example.com").unwrap());

        let list = ListEmails::new(outbox);
        let found = list.execute(&to_ada).await.unwrap();

        let subjects: Vec<_> = found.iter().map(|email| email.subject.clone()).collect();
        let latest: Vec<_> = (5..25).rev().map(|n| Ok(format!("The {n}th"))).collect();
        assert_eq!(subjects, latest);
        for shown in [format!("{found:?}"), format!("{to_ada:?}")] {
            for value in ["ada@example.com", "Ada@Example.com", "The 24th", "secret"] {
                assert!(!shown.contains(value), "{shown}");
            }
        }
    }
}
