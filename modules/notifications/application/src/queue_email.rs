use std::{error::Error as _, fmt, sync::Arc};

use kernel::{AppError, Clock, Jobs};
use notifications_domain::{
    Email, EmailAddress, Message, Notification, NotificationRepository, Subject,
};
use uuid::Uuid;

use crate::send_email::job_for;

/// Input of [`QueueEmail`]. Raw strings: validating them is the domain's job.
#[derive(Clone)]
pub struct QueueEmailInput {
    /// The account the email is about, if any: see
    /// `notifications_contracts::EmailMessage`.
    pub account_id: Option<uuid::Uuid>,
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// Written by hand so that the body never reaches the logs: it may hold a
/// link that verifies an address or resets a password.
impl fmt::Debug for QueueEmailInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueEmailInput")
            .field("to", &self.to)
            .field("subject", &self.subject)
            .field("body", &"<redacted>")
            .finish()
    }
}

/// Puts an email in the outbox, and queues the job that sends it,
/// [`SendEmail`](crate::SendEmail). Returns the notification's id.
///
/// Once the email is in the outbox, it will be sent, whatever the queue
/// does. So this returns then, without waiting for the queue. If queuing
/// the job fails, the log says so, and
/// [`RequeueOverdueEmails`](crate::RequeueOverdueEmails) queues one within
/// 11 minutes, or once the queue answers again. A caller that got the error
/// would tell its own caller that nothing was sent. And a request for a
/// password reset, which answers alike whether or not the address has an
/// account, would fail, or take as long as the queue does, only for one
/// that has.
///
/// Only other modules call it, through the public contract, so it takes no
/// actor.
#[derive(Clone)]
pub struct QueueEmail {
    notifications: Arc<dyn NotificationRepository>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl QueueEmail {
    pub fn new(
        notifications: Arc<dyn NotificationRepository>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            notifications,
            jobs,
            clock,
        }
    }

    pub async fn execute(&self, input: QueueEmailInput) -> Result<Uuid, AppError> {
        let email = Email::new(
            EmailAddress::parse(&input.to)?,
            Subject::parse(&input.subject)?,
            input.body,
        );
        let notification = Notification::new(Message::Email(email), self.clock.now())
            .for_account(input.account_id);
        let id = notification.id();
        let job = job_for(id)?;
        self.notifications.insert(&notification).await?;
        let failed = move |err: AppError| {
            tracing::error!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                notification = %id,
                "could not queue the job that sends an email; the email waits in the outbox, and \
                 gets its job within 11 minutes, or once the queue answers again"
            );
        };
        self.jobs.enqueue_without_waiting(job, Box::new(failed));
        Ok(id.as_uuid())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;
    use kernel::{
        NewJob, SystemClock,
        testing::{FakeJobs, TracedErrors},
    };
    use notifications_domain::NotificationStatus;
    use notifications_infrastructure::InMemoryNotificationRepository;

    use super::*;

    fn email(to: &str) -> QueueEmailInput {
        QueueEmailInput {
            account_id: None,
            to: to.to_owned(),
            subject: "Hello".to_owned(),
            body: "Hi".to_owned(),
        }
    }

    #[tokio::test]
    async fn queues_a_job_that_names_the_email_and_tells_nothing_of_it() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let jobs = Arc::new(FakeJobs::new());
        let queue = QueueEmail::new(outbox.clone(), jobs.clone(), Arc::new(SystemClock));

        let id = queue.execute(email("ada@example.com")).await.unwrap();

        let stored = outbox.all();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id().as_uuid(), id);
        let queued = jobs.enqueued();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind().name(), "notifications:SendEmail");
        assert_eq!(
            queued[0].payload(),
            format!(r#"{{"notification":"{id}"}}"#),
            "and nothing else"
        );
        assert_eq!(queued[0].run_at(), None, "due at once");
        assert_eq!(queued[0].unique_key(), None);
    }

    #[tokio::test]
    async fn a_bad_recipient_is_refused_and_queues_nothing() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let jobs = Arc::new(FakeJobs::new());
        let queue = QueueEmail::new(outbox.clone(), jobs.clone(), Arc::new(SystemClock));

        let err = queue.execute(email("nobody")).await.unwrap_err();

        assert_eq!(err.code(), "notifications.invalid_recipient");
        assert!(outbox.all().is_empty() && jobs.enqueued().is_empty());
    }

    /// Keeps whoever waits for it waiting.
    struct NoAnswer;

    #[async_trait]
    impl Jobs for NoAnswer {
        async fn enqueue(&self, _: NewJob) -> Result<Uuid, AppError> {
            std::future::pending().await
        }

        fn enqueue_without_waiting(&self, _: NewJob, _: Box<dyn FnOnce(AppError) + Send>) {}
    }

    /// A password reset that waited would take longer for an address that
    /// has an account, the only one it queues an email for (THR-02).
    #[tokio::test]
    async fn nobody_waits_for_the_job_queue_to_answer() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let queue = QueueEmail::new(outbox.clone(), Arc::new(NoAnswer), Arc::new(SystemClock));

        let queued = queue.execute(email("ada@example.com"));

        tokio::time::timeout(Duration::from_secs(10), queued)
            .await
            .expect("it does not wait")
            .unwrap();
        assert_eq!(outbox.all().len(), 1);
    }

    #[tokio::test]
    async fn while_the_queue_is_down_an_email_waits_in_the_outbox_and_the_log_says_so() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let queue = QueueEmail::new(
            outbox.clone(),
            Arc::new(FakeJobs::down()),
            Arc::new(SystemClock),
        );
        let traced = TracedErrors::start();

        let id = queue.execute(email("ada@example.com")).await.unwrap();

        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Pending);
        let events = traced.events();
        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        assert_eq!(event.fields["notification"], id.to_string());
        assert!(event.errors.contains_key("error"), "{event:?}");
        assert!(
            !format!("{event:?}").contains("ada@example.com"),
            "{event:?}"
        );
    }

    #[test]
    fn debug_output_leaves_out_the_body() {
        let input = QueueEmailInput {
            account_id: None,
            to: "ada@example.com".to_owned(),
            subject: "Reset your password".to_owned(),
            body: "https://app.example/reset-password#token=s3cr3t".to_owned(),
        };

        let debug = format!("{input:?}");

        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(debug.contains("ada@example.com"), "{debug}");
    }
}
