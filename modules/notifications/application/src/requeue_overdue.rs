use std::{error::Error as _, sync::Arc};

use kernel::{AppError, Clock, Jobs, TimeDelta, Timestamp};
use notifications_domain::{NotificationId, NotificationRepository};

use crate::send_email::job_for;

/// Queues a job for each email that has been due for [`Self::OVERDUE`], and
/// for as long as it had waited before, as one whose job is missing has
/// (ADR 0103):
/// - the queue did not answer once the email was in the outbox, or the
///   process stopped in between;
/// - the queue lost its job;
/// - its job died with the email still pending, as when the process stopped
///   at each of its tries;
/// - an earlier release, which sent emails without jobs, queued it.
///
/// An email whose job is only late, in a queue that is behind, gets another
/// one all the same, which sends nothing once either has sent it. It gets
/// the next after twice as long each time
/// ([`Notification::is_overdue`](notifications_domain::Notification::is_overdue)),
/// so a queue that is a day behind holds 8 more jobs for it, not 144.
///
/// Each run takes at most [`Self::BATCH_SIZE`] emails; `framework` runs it
/// again while a batch is full, and every minute. Only the system runs it,
/// so it takes no actor (ADR 0033). Several instances may run it at once:
/// each takes other emails.
#[derive(Clone)]
pub struct RequeueOverdueEmails {
    notifications: Arc<dyn NotificationRepository>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl RequeueOverdueEmails {
    /// Longer than an email is due while its job waits for its next try, 8
    /// minutes at most, and then for its turn.
    pub const OVERDUE: TimeDelta = TimeDelta::minutes(10);

    /// The most emails that a run takes.
    pub const BATCH_SIZE: u32 = 50;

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

    /// Returns how many emails it queued a job for. If the queue fails, or
    /// once `stop` says so, it queues no other, and gives back the emails
    /// that it queued no job for: the next run, or another instance's, finds
    /// them again, and a queue that answers by then takes their jobs,
    /// however long it did not. If this is dropped before it ends, as when
    /// the process is killed, they are overdue again after twice as long.
    pub async fn execute(&self, stop: impl Fn() -> bool) -> Result<u32, AppError> {
        let now = self.clock.now();
        let overdue = self
            .notifications
            .take_overdue(now - Self::OVERDUE, now, Self::BATCH_SIZE)
            .await?;
        let mut left = overdue.as_slice();
        let mut queued = 0;
        while let [id, rest @ ..] = left {
            if stop() {
                self.give_back(left, now).await;
                break;
            }
            if let Err(err) = self.jobs.enqueue(job_for(*id)?).await {
                self.give_back(left, now).await;
                return Err(err);
            }
            left = rest;
            queued += 1;
        }
        Ok(queued)
    }

    /// Gives back `emails`, taken at `taken_at`. A failure is logged: they
    /// are found all the same, only later.
    async fn give_back(&self, emails: &[NotificationId], taken_at: Timestamp) {
        let given_back = self.notifications.give_back_overdue(emails, taken_at);
        if let Err(err) = given_back.await {
            tracing::warn!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                emails = emails.len(),
                "could not give back the overdue emails that no job could be queued for; they \
                 are looked for again after twice as long"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use kernel::{FixedClock, NewJob, SystemClock, testing::FakeJobs};
    use notifications_domain::{Claim, Email, EmailAddress, Message, Notification, Subject};
    use notifications_infrastructure::InMemoryNotificationRepository;
    use uuid::Uuid;

    use super::*;

    /// Puts an email due at `at` in the outbox, with no job, and returns
    /// its id.
    async fn email(outbox: &InMemoryNotificationRepository, at: Timestamp) -> NotificationId {
        let email = Email::new(
            EmailAddress::parse("ada@example.com").unwrap(),
            Subject::parse("Confirm your address").unwrap(),
            "Follow the link.",
        );
        let notification = Notification::new(Message::Email(email), at);
        outbox.insert(&notification).await.unwrap();
        notification.id()
    }

    async fn sweep(
        outbox: &InMemoryNotificationRepository,
        jobs: &Arc<impl Jobs + 'static>,
        at: Timestamp,
    ) -> Result<u32, AppError> {
        sweeper(outbox, jobs, at).execute(|| false).await
    }

    fn sweeper(
        outbox: &InMemoryNotificationRepository,
        jobs: &Arc<impl Jobs + 'static>,
        at: Timestamp,
    ) -> RequeueOverdueEmails {
        RequeueOverdueEmails::new(
            Arc::new(outbox.clone()),
            jobs.clone(),
            Arc::new(FixedClock(at)),
        )
    }

    #[tokio::test]
    async fn an_email_left_without_a_job_gets_one_ten_minutes_after_it_was_due() {
        let outbox = InMemoryNotificationRepository::default();
        let jobs = Arc::new(FakeJobs::new());
        let now = SystemClock.now();
        let id = email(&outbox, now).await;
        let overdue = now + RequeueOverdueEmails::OVERDUE;

        let early = sweep(&outbox, &jobs, overdue - TimeDelta::seconds(1)).await;
        assert_eq!(early.unwrap(), 0, "its job may only be late");
        assert_eq!(sweep(&outbox, &jobs, overdue).await.unwrap(), 1);

        let queued = jobs.enqueued();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].kind().name(), "notifications:SendEmail");
        assert_eq!(queued[0].payload(), format!(r#"{{"notification":"{id}"}}"#));
        assert_eq!(
            queued[0].unique_key(),
            None,
            "one that is lost blocks no other"
        );
    }

    #[tokio::test]
    async fn an_email_a_worker_holds_and_one_that_was_sent_get_none() {
        let outbox = InMemoryNotificationRepository::default();
        let jobs = Arc::new(FakeJobs::new());
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(1);
        let long_ago = now - RequeueOverdueEmails::OVERDUE;
        let mut claimed = Vec::new();
        for _ in 0..2 {
            let id = email(&outbox, long_ago).await;
            let Claim::Due(email) = outbox.claim(id, now, lease).await.unwrap() else {
                panic!("due")
            };
            claimed.push(email);
        }
        claimed[1].record_delivery(now);
        assert!(outbox.update(&claimed[1], lease, now).await.unwrap());

        assert_eq!(sweep(&outbox, &jobs, now).await.unwrap(), 0);

        assert!(jobs.enqueued().is_empty());
    }

    /// Its jobs are lost, each time, or wait in a queue that is behind:
    /// nothing tells the two apart.
    #[tokio::test]
    async fn an_email_that_no_job_sends_gets_another_after_twice_as_long_each_time() {
        let outbox = InMemoryNotificationRepository::default();
        let jobs = Arc::new(FakeJobs::new());
        let now = SystemClock.now();
        email(&outbox, now).await;

        let mut minutes = Vec::new();
        for minute in 1..=24 * 60 {
            let at = now + TimeDelta::minutes(minute);
            if sweep(&outbox, &jobs, at).await.unwrap() > 0 {
                minutes.push(minute);
            }
        }

        assert_eq!(minutes, [10, 20, 40, 80, 160, 320, 640, 1_280]);
        assert_eq!(jobs.enqueued().len(), 8);
    }

    /// Takes two jobs, then no more.
    struct TakesTwo(FakeJobs);

    #[async_trait]
    impl Jobs for TakesTwo {
        async fn enqueue(&self, job: NewJob) -> Result<Uuid, AppError> {
            if self.0.enqueued().len() == 2 {
                return Err(AppError::internal("the queue is full"));
            }
            self.0.enqueue(job).await
        }

        fn enqueue_without_waiting(&self, _: NewJob, _: Box<dyn FnOnce(AppError) + Send>) {
            unreachable!("a run waits, since it gives back the emails that got no job");
        }
    }

    /// Puts five emails that are overdue at `now` in the outbox.
    async fn five_overdue(now: Timestamp) -> InMemoryNotificationRepository {
        let outbox = InMemoryNotificationRepository::default();
        for _ in 0..5 {
            email(&outbox, now - RequeueOverdueEmails::OVERDUE).await;
        }
        outbox
    }

    /// Checks that the next run queues the jobs that the one at `now`, which
    /// queued `first`, did not.
    async fn assert_the_next_run_finds_the_rest(
        outbox: &InMemoryNotificationRepository,
        now: Timestamp,
        first: &FakeJobs,
    ) {
        assert_eq!(first.enqueued().len(), 2);
        let jobs = Arc::new(FakeJobs::new());
        let next = sweep(outbox, &jobs, now + TimeDelta::minutes(1)).await;

        assert_eq!(next.unwrap(), 3);
        let mut named: Vec<_> = first
            .enqueued()
            .iter()
            .chain(&jobs.enqueued())
            .map(|job| job.payload().to_owned())
            .collect();
        named.sort();
        named.dedup();
        assert_eq!(named.len(), 5, "each has one job");
    }

    #[tokio::test]
    async fn only_the_emails_that_got_no_job_are_found_by_the_next_run() {
        let now = SystemClock.now();
        let outbox = five_overdue(now).await;
        let two = Arc::new(TakesTwo(FakeJobs::new()));

        assert!(sweep(&outbox, &two, now).await.is_err());

        assert_the_next_run_finds_the_rest(&outbox, now, &two.0).await;
    }

    #[tokio::test]
    async fn told_to_stop_it_queues_no_other_job_and_gives_the_rest_of_the_emails_back() {
        let now = SystemClock.now();
        let outbox = five_overdue(now).await;
        let jobs = Arc::new(FakeJobs::new());

        let queued = sweeper(&outbox, &jobs, now)
            .execute(|| jobs.enqueued().len() == 2)
            .await;

        assert_eq!(queued.unwrap(), 2);
        assert_the_next_run_finds_the_rest(&outbox, now, &jobs).await;
    }

    #[tokio::test]
    async fn emails_the_queue_did_not_take_get_a_job_as_soon_as_it_answers_again() {
        let outbox = InMemoryNotificationRepository::default();
        let now = SystemClock.now();
        for _ in 0..3 {
            email(&outbox, now).await;
        }
        let down = Arc::new(FakeJobs::down());
        for minute in 10..=59 {
            let at = now + TimeDelta::minutes(minute);
            let failed = sweep(&outbox, &down, at).await.unwrap_err();
            assert_eq!(failed.code(), "internal", "minute {minute}: it finds them");
        }

        let jobs = Arc::new(FakeJobs::new());
        let next = sweep(&outbox, &jobs, now + TimeDelta::minutes(60)).await;

        assert_eq!(next.unwrap(), 3);
    }
}
