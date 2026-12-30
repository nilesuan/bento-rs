use std::{
    error::Error as _,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use kernel::{AppError, Clock, ErrorKind, Job, JobHandler, NewJob, TimeDelta, Timestamp};
use notifications_domain::{
    Claim, DeliveryError, DeliveryErrorKind, DeliveryHold, EmailSender, Message, Notification,
    NotificationError, NotificationId, NotificationRepository, NotificationStatus, SenderRefusal,
    jobs::SEND_EMAIL,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What a `notifications:SendEmail` job carries: which notification to
/// send, and nothing of what it says or whom it goes to. Payloads wait in
/// the queue, and admins see those of the jobs that die.
#[derive(Serialize, Deserialize)]
struct EmailToSend {
    notification: Uuid,
}

/// The job that sends the email `id`.
pub(crate) fn job_for(id: NotificationId) -> Result<NewJob, AppError> {
    let notification = id.as_uuid();
    NewJob::new(SEND_EMAIL, &EmailToSend { notification })
}

/// Runs `notifications:SendEmail` jobs: sends the email that the job names,
/// and saves what became of it in the outbox (ADR 0103).
///
/// The job says when to try, and the outbox whether there is still
/// something to send. So a job that runs twice, one that an admin retries
/// after it died, and a second job for the same email all send nothing once
/// the email was sent, given up on or erased.
///
/// One worker at a time tries an email: it claims the email for longer than
/// its try may take, and a job that finds it claimed comes back when that
/// claim ends, with no try counted. One that finds that another job has just
/// failed to send it comes back in the same way, when the email is due
/// again: however many jobs an email has, its tries stay as far apart. Each
/// try counts as it starts, saved before the send, so that one whose outcome
/// is never saved, as when the process stops mid-send, counts too. The email
/// is held through its send ([`NotificationRepository::hold_claimed`]): one
/// deleted since the claim, when its recipient was erased, is not sent, and
/// an erasure that comes during the send waits until it has ended.
///
/// A temporary failure fails the job's try with an internal error, so the
/// jobs module tries it again later. After a permanent one, or the email's
/// last try, the email is given up on, and the job dies, for an admin to
/// see. Neither error says why: that stays in the outbox, since a mail
/// server's reply often repeats the recipient's address.
///
/// A provider that refuses the sender, as when its key was revoked, would
/// refuse every other email too (ADR 0102). So an ERROR says so, and for
/// [`SenderRefusal::PAUSE`] this process holds the others: one whose job
/// comes meanwhile waits as the refused one does, unsent. Neither the
/// emails nor their jobs lose a try, and the first job to come after the
/// pause tries again. So the emails go once someone has fixed the setting.
/// Two are tried even in a pause ([`Notification::is_held_by`]): one that
/// has waited for [`Notification::LONGEST_WAIT_FOR_SENDER`], which is given
/// up on if the provider refuses the sender then too, and one that has not
/// waited for the sender before, if the refusal may have been about the
/// other's recipient alone. Such a refusal holds none at all while an email
/// that the provider took [outweighs](SenderRefusal::OUTWEIGHED_FOR) it.
///
/// The tries are those at sending the email: one that the outbox fails
/// before the send counts for neither the email nor its job, which is put
/// off, so that both wait out an outage of the outbox, however long. Only a
/// queue that fails with it, and so cannot put the job off, counts that one.
/// An outbox that does not answer fails within seconds
/// ([`NotificationRepository`]), long before the job's timeout would end the
/// try. A job that dies all the same with its email pending, as when the
/// process stops at each of its tries, leaves it to the email's next job
/// ([`RequeueOverdueEmails`](crate::RequeueOverdueEmails)).
#[derive(Clone)]
pub struct SendEmail {
    notifications: Arc<dyn NotificationRepository>,
    email: Arc<dyn EmailSender>,
    clock: Arc<dyn Clock>,
    pause: Pause,
}

impl SendEmail {
    /// What a send leaves of its try's time, for saving its outcome,
    /// however long it took.
    const RESERVE: Duration = Duration::from_secs(10);

    /// How much longer than its try may take an email is claimed for. The
    /// outbox checks a claim by its database's clock too, and nothing is
    /// sent under one that ends before the try may by that clock: so it may
    /// be this far ahead of this process's, and no further.
    const CLOCK_DRIFT: TimeDelta = TimeDelta::minutes(4);

    /// The least and the most that a job is put off for when the outbox
    /// fails before the send.
    const SHORTEST_WAIT: Duration = Duration::from_secs(15);
    const LONGEST_WAIT: Duration = Duration::from_secs(5 * 60);

    pub fn new(
        notifications: Arc<dyn NotificationRepository>,
        email: Arc<dyn EmailSender>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            notifications,
            email,
            clock,
            pause: Pause::default(),
        }
    }

    /// One try, by `job`, at sending the email `id`.
    async fn send(&self, id: NotificationId, job: &Job) -> Result<(), AppError> {
        // Before the claim, so that the try ends before the claim does.
        let started = Instant::now();
        let timeout = job.kind().timeout();
        let ends = started + timeout;
        let deadline = started + timeout.saturating_sub(Self::RESERVE);
        let now = self.clock.now();
        let timeout = TimeDelta::from_std(timeout).map_err(AppError::internal)?;
        let lease = now + timeout + Self::CLOCK_DRIFT;
        let claim = self.notifications.claim(id, now, lease).await;
        let mut notification = match claim.map_err(|err| self.outbox_failed(id, job, err))? {
            Claim::Due(notification) => notification,
            Claim::NotBefore(at) => {
                return Err(not_due((at - now).to_std().unwrap_or_default()));
            }
            // An earlier try of this job may be what gave it up, and the job
            // runs again since its death was never saved, as when the
            // process stopped first: it dies now, or no admin would see it.
            Claim::GivenUp if job.attempt() > 1 => {
                return Err(NotificationError::GivenUp(id).into());
            }
            Claim::GivenUp | Claim::Settled => return Ok(()),
        };

        // One claimed again after its last try, which never ended, is given
        // up on instead, unsent.
        let mut waits_for_sender = false;
        if notification.start_try() {
            let now = self.clock.now();
            let refusal = self.pause.at(now);
            let (outcome, now) = match refusal.filter(|it| notification.is_held_by(*it, now)) {
                // The provider would refuse this one too. Its try, never
                // saved, is taken back as if it had.
                Some(refusal) => {
                    let reason = format!("not sent: {refusal}");
                    let refused = DeliveryError::sender_refused(refusal, reason);
                    (Err(refused), now)
                }
                None => match self.start(&notification, lease, ends).await {
                    Ok(Some(held)) => {
                        let outcome = self.hand_over(&notification, deadline, held).await;
                        (outcome, self.clock.now())
                    }
                    Ok(None) => {
                        self.take_back(notification, lease).await;
                        return Err(not_held(id));
                    }
                    Err(err) => {
                        self.take_back(notification, lease).await;
                        return Err(self.outbox_failed(id, job, err));
                    }
                },
            };
            match outcome {
                Ok(()) => notification.record_delivery(now),
                Err(err) => {
                    notification.record_failure(&err, now);
                    waits_for_sender = matches!(err.kind, DeliveryErrorKind::SenderRefused(_))
                        && notification.status() == NotificationStatus::Pending;
                }
            }
        }
        let now = self.clock.now();
        let mut saved = self.notifications.update(&notification, lease, now).await;
        if waits_for_sender && saved.is_err() && Instant::now() < deadline {
            // Once more, while there is time for that: the count that was
            // saved before the send would stand.
            saved = self.notifications.update(&notification, lease, now).await;
        }
        if notification.status() == NotificationStatus::Sent && !matches!(saved, Ok(true)) {
            tracing::warn!(
                notification = %id,
                "an email was sent, but the outbox did not save that; unless it was erased \
                 meanwhile, it may be sent again"
            );
        }
        let saved = match saved {
            // Nothing was sent, so its job loses no try for it, though the
            // email's counts, if that was saved before the send. The job of
            // an email given up on does: if only the answer was lost, the
            // job dies at its next try, and would end well at its first.
            Err(err) if waits_for_sender => return Err(self.outbox_failed(id, job, err)),
            saved => saved?,
        };
        if !saved {
            // Deleted, as by an erasure that waited for the send to end, or
            // claimed by another worker, if this one stalled past its claim:
            // looking again tells which.
            return Err(not_due(Duration::ZERO));
        }
        match notification.status() {
            NotificationStatus::Sent => Ok(()),
            NotificationStatus::Failed => Err(NotificationError::GivenUp(id).into()),
            NotificationStatus::Pending if waits_for_sender => {
                let wait = notification.next_attempt_at() - now;
                let retry_after = wait.to_std().unwrap_or_default();
                Err(NotificationError::SenderRefused { retry_after }.into())
            }
            NotificationStatus::Pending => Err(AppError::internal(format!(
                "email {id} was not sent; its last_error in the outbox says why"
            ))),
        }
    }

    /// Saves the count of the try that `notification` starts, before its
    /// send, then holds the email until the send has ended. `None` if it is
    /// [not ours](not_held) until `ends`, by when the try has ended, its
    /// outcome saved.
    async fn start(
        &self,
        notification: &Notification,
        lease: Timestamp,
        ends: Instant,
    ) -> Result<Option<DeliveryHold>, AppError> {
        let now = self.clock.now();
        if !self.notifications.update(notification, lease, now).await? {
            return Ok(None);
        }
        let left = ends.saturating_duration_since(Instant::now());
        let left = TimeDelta::from_std(left).map_err(AppError::internal)?;
        let now = self.clock.now();
        self.notifications
            .hold_claimed(notification.id(), lease, now, left)
            .await
    }

    /// Hands `notification`, `held` through its send, to the provider. If
    /// that refuses the sender, a [`Pause`] [starts](Pause::start), unless
    /// one is on for as good a reason.
    async fn hand_over(
        &self,
        notification: &Notification,
        deadline: Instant,
        held: DeliveryHold,
    ) -> Result<(), DeliveryError> {
        let outcome = match notification.message() {
            Message::Email(email) => self.email.send(email, deadline).await,
        };
        // Before the outcome is saved, which takes the same lock.
        drop(held);
        let now = self.clock.now();
        match outcome.as_ref().map_err(|err| err.kind) {
            Ok(()) => self.pause.sender_accepted(now),
            // Once for each pause, however many sends were under way, and
            // without the provider's words, which may repeat the address:
            // the outbox keeps them.
            Err(DeliveryErrorKind::SenderRefused(refusal)) if self.pause.start(refusal, now) => {
                tracing::error!(
                    error = &refusal as &dyn std::error::Error,
                    provider = refusal.provider,
                    status = refusal.status,
                    notification = %notification.id(),
                    "the email provider refuses the sender: emails wait in the outbox until its \
                     key, its password or what it may do is put right"
                );
            }
            Err(_) => {}
        }
        outcome
    }

    /// What `job` ends with when the outbox failed with `err` before the
    /// send of the email `id`: it is put off for as long as it has waited
    /// since it was queued, from [`Self::SHORTEST_WAIT`] to
    /// [`Self::LONGEST_WAIT`].
    fn outbox_failed(&self, id: NotificationId, job: &Job, err: AppError) -> AppError {
        if err.kind() != ErrorKind::Internal {
            return err;
        }
        tracing::warn!(
            error = err.source().unwrap_or(&err),
            details = ?err,
            notification = %id,
            "the outbox failed before an email could be sent; its job is put off"
        );
        let waited = (self.clock.now() - job.enqueued_at())
            .to_std()
            .unwrap_or_default();
        let retry_after = waited.clamp(Self::SHORTEST_WAIT, Self::LONGEST_WAIT);
        NotificationError::OutboxFailed { retry_after }.into()
    }

    /// Takes back the try of `notification` that the outbox failed or
    /// refused as it [started](Self::start): nothing was sent, so it does
    /// not count, and the email is due again at once. If the outbox does
    /// not take that either, the count stands, if it was saved, and the
    /// email is due once its claim ends.
    async fn take_back(&self, mut notification: Notification, lease: Timestamp) {
        let now = self.clock.now();
        notification.take_back_try(now);
        if let Err(err) = self.notifications.update(&notification, lease, now).await {
            tracing::warn!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                notification = %notification.id(),
                "could not take back an email's try that ended before its send; it may count"
            );
        }
    }
}

/// For [`SenderRefusal::PAUSE`] after the provider has refused the sender,
/// the process holds other emails. All its jobs share this.
#[derive(Debug, Clone, Default)]
struct Pause(Arc<Mutex<LastHeard>>);

/// What a process last heard of the sender from the provider.
#[derive(Debug, Default)]
struct LastHeard {
    /// The refusal that began the last pause, and when it came.
    refused: Option<(SenderRefusal, Timestamp)>,
    /// When the provider last took an email.
    accepted: Option<Timestamp>,
}

impl Pause {
    /// The refusal for which the process holds emails at `now`, if any: the
    /// one of the pause in force, unless an email that the provider took
    /// [outweighs](SenderRefusal::OUTWEIGHED_FOR) it.
    fn at(&self, now: Timestamp) -> Option<SenderRefusal> {
        let last = self.lock();
        let accepts = last
            .accepted
            .is_some_and(|at| is_within(SenderRefusal::OUTWEIGHED_FOR, at, now));
        Self::in_force(&last, now).filter(|refusal| refusal.is_of_the_login() || !accepts)
    }

    /// The provider took an email at `now`, so it accepts the sender.
    fn sender_accepted(&self, now: Timestamp) {
        self.lock().accepted = Some(now);
    }

    /// Starts a pause at `now`, for `refusal`, unless one is in force. A
    /// refusal of the login, for which more emails are held, takes over from
    /// any other. Returns whether it did.
    fn start(&self, refusal: SenderRefusal, now: Timestamp) -> bool {
        let mut last = self.lock();
        let starts = Self::in_force(&last, now)
            .is_none_or(|on| refusal.is_of_the_login() && !on.is_of_the_login());
        if starts {
            last.refused = Some((refusal, now));
        }
        starts
    }

    /// The refusal of the pause that is in force at `now`, if any.
    fn in_force(last: &LastHeard, now: Timestamp) -> Option<SenderRefusal> {
        let (refusal, began) = last.refused?;
        is_within(SenderRefusal::PAUSE, began, now).then_some(refusal)
    }

    fn lock(&self) -> MutexGuard<'_, LastHeard> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether what came at `since` came less than `limit` ago at `now`. Not if
/// it is yet to come: the clock was set back since, by who knows how far.
fn is_within(limit: TimeDelta, since: Timestamp, now: Timestamp) -> bool {
    since <= now && now < since + limit
}

/// The email is due in `retry_after`, when its job is to come back.
fn not_due(retry_after: Duration) -> AppError {
    NotificationError::NotDue { retry_after }.into()
}

/// The outbox does not hold the email `id` for this try. Erasing its
/// recipient may have deleted it since it was claimed, and even since its
/// try was counted (ADR 0042): the job's next try then finds nothing to
/// send. Clocks that are further apart than [`SendEmail::CLOCK_DRIFT`] fail
/// every try like this, and the job that dies of it says why.
fn not_held(id: NotificationId) -> AppError {
    AppError::internal(format!(
        "email {id} was not sent: the outbox does not hold it for this try, since its \
         recipient was erased, or this server's clock is minutes behind the database's"
    ))
}

#[async_trait]
impl JobHandler for SendEmail {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let EmailToSend { notification } = job.payload()?;
        self.send(NotificationId::from_uuid(notification), job)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use kernel::{
        ErrorKind, FixedClock, SystemClock,
        testing::{FakeJobs, TracedErrors},
    };
    use notifications_domain::{Backlog, Email, EmailAddress, Subject};
    use notifications_infrastructure::{
        InMemoryMailbox, InMemoryNotificationRepository, PgNotificationRepository,
    };

    use super::*;
    use crate::{QueueEmail, QueueEmailInput};

    const ADA: &str = "ada@example.com";

    /// How long an email stays claimed for a try.
    fn claim() -> Duration {
        SEND_EMAIL.timeout() + SendEmail::CLOCK_DRIFT.to_std().unwrap()
    }

    /// Queues an email to `to`, and returns its id.
    async fn queue(outbox: &InMemoryNotificationRepository, to: &str) -> NotificationId {
        queue_by(Arc::new(SystemClock), outbox, to).await
    }

    async fn queue_by(
        clock: Arc<dyn Clock>,
        outbox: &InMemoryNotificationRepository,
        to: &str,
    ) -> NotificationId {
        let queued = QueueEmail::new(Arc::new(outbox.clone()), Arc::new(FakeJobs::new()), clock)
            .execute(QueueEmailInput {
                account_id: None,
                to: to.to_owned(),
                subject: "Reset your password".to_owned(),
                body: "https://app.example/reset-password#token=secret".to_owned(),
            })
            .await
            .unwrap();
        NotificationId::from_uuid(queued)
    }

    /// Try number `attempt` of a job that sends the email `id`.
    fn job(id: NotificationId, attempt: u32) -> Job {
        let new = job_for(id).unwrap();
        Job::new(
            Uuid::now_v7(),
            new.kind(),
            new.payload(),
            attempt,
            SystemClock.now(),
        )
    }

    fn sending(
        outbox: &InMemoryNotificationRepository,
        sender: &Arc<impl EmailSender + 'static>,
    ) -> SendEmail {
        SendEmail::new(
            Arc::new(outbox.clone()),
            sender.clone(),
            Arc::new(SystemClock),
        )
    }

    fn body(notification: &Notification) -> &str {
        let Message::Email(email) = notification.message();
        email.body()
    }

    /// What the logs and admins see of `err`: its code, its message, and
    /// its causes. It may name the email's id, a random UUIDv7, and the
    /// wait before its next try, counted on the system clock, whose digits
    /// can be any: look in it for a status with [`holds_number`].
    fn told(err: &AppError) -> String {
        let cause = err.source().map(ToString::to_string).unwrap_or_default();
        format!("{}: {err}: {cause}: {err:?}", err.code())
    }

    /// Whether `text` holds `number` as a number of its own, and not among
    /// the letters and digits of a longer word, such as an id or a wait.
    fn holds_number(text: &str, number: &str) -> bool {
        text.match_indices(number).any(|(at, _)| {
            let before = text.get(..at).and_then(|it| it.chars().next_back());
            let after = text
                .get(at + number.len()..)
                .and_then(|it| it.chars().next());
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        })
    }

    #[test]
    fn a_status_is_found_as_a_number_of_its_own_and_not_among_other_digits() {
        assert!(holds_number("451 <ada@example.com> try later", "451"));
        assert!(holds_number("email 1 was not sent: (451)", "451"));
        assert!(holds_number("the mail server answered 451.", "451"));
        assert!(holds_number("SendGrid answered 401: no mail", "401"));
        // Digits of an id, as on `main` once, and of a wait.
        for told in [
            "email 01a2a604-87ae-7451-9b6a-01081259baae was not sent",
            "email 01a2a604-87ae-7000-9b6a-01081259b451 was not sent",
        ] {
            assert!(!holds_number(told, "451"), "{told}");
        }
        for wait in ["Some(59.999401s)", "Some(59.401s)", "Some(401µs)"] {
            assert!(!holds_number(wait, "401"), "{wait}");
        }
    }

    /// Refuses every email, with a reply that repeats the address, as mail
    /// servers do.
    struct Refuses(fn(String) -> DeliveryError);

    fn refusing(how: fn(String) -> DeliveryError) -> Arc<Refuses> {
        Arc::new(Refuses(how))
    }

    #[async_trait]
    impl EmailSender for Refuses {
        async fn send(&self, email: &Email, _: Instant) -> Result<(), DeliveryError> {
            Err((self.0)(format!("451 <{}> try later", email.to())))
        }
    }

    #[tokio::test]
    async fn an_email_is_sent_once_however_often_its_job_runs() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let mailbox = Arc::new(InMemoryMailbox::default());
        let send = sending(&outbox, &mailbox);

        send.handle(&job(id, 1)).await.unwrap();
        send.handle(&job(id, 1)).await.unwrap();

        let sent = mailbox.take();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to().as_str(), ADA);
        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Sent);
        assert_eq!((stored.attempts(), body(stored)), (1, ""));
    }

    #[tokio::test]
    async fn a_temporary_failure_is_tried_again_and_names_no_one() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let send = sending(&outbox, &refusing(DeliveryError::temporary));

        let err = send.handle(&job(id, 1)).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "the job is tried again");
        let told = told(&err);
        assert!(!told.contains(ADA) && !holds_number(&told, "451"), "{told}");
        assert!(told.contains(&id.to_string()), "{told}");
        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Pending);
        assert_eq!(stored.attempts(), 1);
        assert_eq!(
            stored.last_error(),
            Some("451 <ada@example.com> try later"),
            "why stays in the outbox"
        );
        assert!(!body(stored).is_empty(), "the next try needs the body");
        let soonest = SystemClock.now() + TimeDelta::milliseconds(7_500);
        assert!(stored.is_due(soonest), "by when its job may run again");
    }

    #[tokio::test]
    async fn a_permanent_failure_gives_the_email_up_and_kills_its_job() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let send = sending(&outbox, &refusing(DeliveryError::permanent));

        let err = send.handle(&job(id, 1)).await.unwrap_err();

        assert_eq!(err.code(), "notifications.given_up");
        assert_ne!(err.kind(), ErrorKind::Internal, "nothing tries it again");
        assert_eq!(err.retry_after(), None, "nor later");
        let told = told(&err);
        assert!(!told.contains(ADA) && !holds_number(&told, "451"), "{told}");
        assert!(told.contains(&id.to_string()), "{told}");
        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Failed);
        assert_eq!((stored.attempts(), body(stored)), (1, ""));
        assert_eq!(stored.last_error(), Some("451 <ada@example.com> try later"));

        // As when an admin retries the dead job.
        // The process may stop before the job's death is saved.
        let again = send.handle(&job(id, 2)).await.unwrap_err();
        assert_eq!(again.code(), "notifications.given_up", "it dies now");
        // Queued again by an admin, or another job of the email.
        send.handle(&job(id, 1)).await.unwrap();
        assert_eq!(outbox.all()[0].attempts(), 1, "nothing is left to send");
    }

    #[tokio::test]
    async fn an_email_keeps_the_tries_it_has_left_when_its_job_has_none() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let send = sending(&outbox, &refusing(DeliveryError::temporary));

        // The tries before it ended with the process, before they counted.
        let last = job(id, SEND_EMAIL.max_attempts());
        let err = send.handle(&last).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Pending);
        assert_eq!(stored.attempts(), 1);
        assert!(!body(stored).is_empty(), "for its next job");
    }

    /// The real time, moved on as far as a test asks.
    #[derive(Default)]
    struct MovingClock(Mutex<TimeDelta>);

    impl MovingClock {
        fn advance(&self, by: Duration) {
            *self.0.lock().unwrap() += TimeDelta::from_std(by).unwrap();
        }
    }

    impl Clock for MovingClock {
        fn now(&self) -> Timestamp {
            SystemClock.now() + *self.0.lock().unwrap()
        }
    }

    #[tokio::test]
    async fn a_second_job_brings_the_tries_no_closer_together_and_adds_none() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let clock = Arc::new(MovingClock::default());
        let send = SendEmail::new(
            Arc::new(outbox.clone()),
            refusing(DeliveryError::temporary),
            clock.clone(),
        );

        for tries in 1..Notification::MAX_ATTEMPTS {
            let err = send.handle(&job(id, tries)).await.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Internal);

            // The other job for it runs right after.
            let err = send.handle(&job(id, 1)).await.unwrap_err();

            assert_eq!(err.code(), "notifications.not_due");
            let wait = err.retry_after().expect("put off, no try counted");
            let full = Duration::from_millis(7_500 << (tries - 1));
            assert!(
                wait <= full && wait > full.saturating_sub(Duration::from_secs(5)),
                "{wait:?} after {tries} tries"
            );
            assert_eq!(outbox.all()[0].attempts(), tries);
            clock.advance(wait);
        }
        let err = send.handle(&job(id, 1)).await.unwrap_err();

        assert_eq!(err.code(), "notifications.given_up", "of the other job");
        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Failed);
        assert_eq!(stored.attempts(), Notification::MAX_ATTEMPTS);
    }

    /// Hands each email to the mailbox once `go` lets it: it counts the
    /// sends, tells `sending` of each, and keeps the deadline of the last.
    #[derive(Default)]
    struct Waits {
        mailbox: InMemoryMailbox,
        sends: AtomicUsize,
        sending: tokio::sync::Notify,
        go: tokio::sync::Notify,
        deadline: Mutex<Option<Instant>>,
    }

    #[async_trait]
    impl EmailSender for Waits {
        async fn send(&self, email: &Email, deadline: Instant) -> Result<(), DeliveryError> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            *self.deadline.lock().unwrap() = Some(deadline);
            self.sending.notify_one();
            self.go.notified().await;
            self.mailbox.send(email, deadline).await
        }
    }

    #[tokio::test]
    async fn a_job_that_finds_the_email_being_sent_comes_back_when_its_claim_ends() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let sender = Arc::new(Waits::default());
        let send = sending(&outbox, &sender);
        let first = job(id, 1);
        let mut first = std::pin::pin!(send.handle(&first));
        tokio::select! {
            _ = &mut first => panic!("the send waits"),
            () = sender.sending.notified() => {}
        }

        let err = send.handle(&job(id, 1)).await.unwrap_err();

        assert_eq!(err.code(), "notifications.not_due");
        let wait = err.retry_after().expect("put off, no try counted");
        assert!(
            wait <= claim() && wait > claim().saturating_sub(Duration::from_secs(10)),
            "{wait:?}"
        );
        sender.go.notify_one();
        first.await.unwrap();
        send.handle(&job(id, 1)).await.unwrap();
        assert_eq!(sender.sends.load(Ordering::SeqCst), 1);
        assert_eq!(sender.mailbox.take().len(), 1);
        assert_eq!(outbox.all()[0].attempts(), 1);
    }

    #[tokio::test]
    async fn jobs_that_race_for_an_email_send_it_once() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let mailbox = Arc::new(InMemoryMailbox::default());
        let send = sending(&outbox, &mailbox);

        let mut tries = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let send = send.clone();
            tries.spawn(async move { send.handle(&job(id, 1)).await });
        }
        while let Some(ended) = tries.join_next().await {
            if let Err(err) = ended.unwrap() {
                assert_eq!(err.code(), "notifications.not_due");
            }
        }

        assert_eq!(mailbox.take().len(), 1);
        assert_eq!(outbox.all()[0].attempts(), 1);
    }

    /// Else its job's timeout would end it, and the job lose a try, though
    /// nothing was sent.
    #[test]
    fn a_try_has_time_to_wait_for_an_outbox_that_does_not_answer() {
        let answer = PgNotificationRepository::ANSWERS_WITHIN;
        // It claims the email, counts the try, holds the email, and takes
        // the try back.
        assert!(answer * 4 < SEND_EMAIL.timeout());
        // Or it saves the outcome of a send that took all its time.
        assert!(answer < SendEmail::RESERVE);
    }

    #[tokio::test]
    async fn a_send_must_end_in_time_to_save_its_outcome() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let sender = Arc::new(Waits::default());
        sender.go.notify_one();
        let before = SystemClock.now();

        let send = sending(&outbox, &sender);
        send.handle(&job(id, 1)).await.unwrap();

        let deadline = sender.deadline.lock().unwrap().expect("sent");
        let budget = SEND_EMAIL.timeout().saturating_sub(SendEmail::RESERVE);
        assert!(deadline <= Instant::now() + budget);
        let claimed_until = outbox.all()[0].next_attempt_at();
        assert!(claimed_until - before >= TimeDelta::from_std(claim()).unwrap());
    }

    /// The outbox holds a claim by its own clock too, here the real one.
    #[tokio::test]
    async fn a_clock_minutes_behind_the_outboxs_does_no_harm_and_one_further_behind_shows() {
        let outbox = InMemoryNotificationRepository::default();
        let mailbox = Arc::new(InMemoryMailbox::default());
        let behind = |by| {
            let clock = Arc::new(FixedClock(SystemClock.now() - by));
            let send = SendEmail::new(Arc::new(outbox.clone()), mailbox.clone(), clock.clone());
            (clock, send)
        };

        let (clock, send) = behind(SendEmail::CLOCK_DRIFT - TimeDelta::seconds(10));
        let id = queue_by(clock, &outbox, ADA).await;
        send.handle(&job(id, 1)).await.unwrap();
        assert_eq!(mailbox.take().len(), 1);

        // By the outbox's clock, the claim ends a second before the try
        // may, then before the try is even counted.
        for further in [1, 120] {
            let (clock, send) = behind(SendEmail::CLOCK_DRIFT + TimeDelta::seconds(further));
            let id = queue_by(clock, &outbox, ADA).await;
            let err = send.handle(&job(id, 1)).await.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Internal, "its job dies of it");
            let told = told(&err);
            assert!(told.contains("clock is minutes behind"), "{told}");
            assert!(mailbox.take().is_empty(), "{further} s further behind");
            let all = outbox.all();
            let stored = all.iter().find(|stored| stored.id() == id).unwrap();
            assert_eq!(stored.attempts(), 0, "it keeps its tries for its next job");
        }
    }

    #[tokio::test]
    async fn tries_with_no_saved_outcome_count_and_after_the_last_the_email_fails_unsent() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let sender = Arc::new(Waits::default());
        let clock = Arc::new(MovingClock::default());
        let send = SendEmail::new(Arc::new(outbox.clone()), sender.clone(), clock.clone());

        for tries in 1..=Notification::MAX_ATTEMPTS {
            // The process stops in the middle of the send, and no outcome
            // is saved.
            let try_job = job(id, 1);
            tokio::select! {
                _ = send.handle(&try_job) => panic!("the send never ends"),
                () = sender.sending.notified() => {}
            }
            let stored = &outbox.all()[0];
            assert_eq!(
                (stored.status(), stored.attempts()),
                (NotificationStatus::Pending, tries),
                "the try counts, though its outcome was never saved"
            );
            // Its job runs again once the claim has run out.
            clock.advance(claim());
        }

        let err = send.handle(&job(id, 1)).await.unwrap_err();

        assert_eq!(err.code(), "notifications.given_up");
        assert_eq!(
            sender.sends.load(Ordering::SeqCst),
            Notification::MAX_ATTEMPTS as usize,
            "one send for each try, and none once it is out of tries"
        );
        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Failed);
        assert_eq!(stored.attempts(), Notification::MAX_ATTEMPTS);
        assert!(
            stored
                .last_error()
                .is_some_and(|error| error.starts_with("out of tries")),
            "{:?}",
            stored.last_error()
        );
        assert_eq!(body(stored), "", "given up on, it keeps no body");
    }

    async fn erase(outbox: &InMemoryNotificationRepository, address: &str) -> u64 {
        outbox
            .delete_addressed_to(Uuid::now_v7(), address, SystemClock.now())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn an_email_erased_before_its_job_runs_is_not_sent() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        assert_eq!(erase(&outbox, ADA).await, 1);
        let mailbox = Arc::new(InMemoryMailbox::default());

        let send = sending(&outbox, &mailbox);
        send.handle(&job(id, 1)).await.unwrap();

        assert!(mailbox.take().is_empty());
    }

    /// Tries, for a moment, to erase the recipient of the email it sends,
    /// as a deleted user's erasure that came during the send would: records
    /// whether it could.
    struct ErasingWhatItSends {
        mailbox: InMemoryMailbox,
        outbox: InMemoryNotificationRepository,
        erased_during_the_send: Mutex<Vec<bool>>,
    }

    #[async_trait]
    impl EmailSender for ErasingWhatItSends {
        async fn send(&self, email: &Email, deadline: Instant) -> Result<(), DeliveryError> {
            let erasing = erase(&self.outbox, email.to().as_str());
            let erased = tokio::time::timeout(Duration::from_millis(100), erasing)
                .await
                .is_ok();
            self.erased_during_the_send.lock().unwrap().push(erased);
            self.mailbox.send(email, deadline).await
        }
    }

    #[tokio::test]
    async fn an_erasure_that_comes_during_a_send_waits_until_it_has_ended() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let sender = Arc::new(ErasingWhatItSends {
            mailbox: InMemoryMailbox::default(),
            outbox: outbox.clone(),
            erased_during_the_send: Mutex::default(),
        });

        let send = sending(&outbox, &sender);
        send.handle(&job(id, 1)).await.unwrap();

        assert_eq!(
            *sender.erased_during_the_send.lock().unwrap(),
            [false],
            "the erasure waited while the email was being sent"
        );
        assert_eq!(sender.mailbox.take().len(), 1);
        assert_eq!(
            outbox.all()[0].status(),
            NotificationStatus::Sent,
            "the outcome is saved once the send has ended"
        );
        assert_eq!(erase(&outbox, ADA).await, 1, "and then it is deleted");
    }

    /// What happens to the outbox as a job is to send an email.
    #[derive(Debug, Clone, Copy)]
    enum Mishap {
        /// It does not answer the claim.
        NoAnswer,
        /// It cannot read the email that is claimed, and gives it up.
        Unreadable,
        /// Its recipient is erased, right after its try was counted.
        Erased,
        /// The count of its try is saved, but the outbox's answer is lost.
        AnswerLost,
        /// Its try is counted, then the outbox fails to hold it.
        NotHeld,
        /// The count of its try is saved, and nothing after that.
        DownOnceCounted,
        /// The count of its try is saved, and what became of it only when
        /// the outbox is asked once more.
        FailsOnceCounted,
        /// What became of its try is saved, but the outbox's answer is lost.
        LastAnswerLost,
        /// The outbox saves nothing more.
        Down,
    }

    /// The in-memory outbox, with a mishap.
    struct With {
        outbox: InMemoryNotificationRepository,
        mishap: Mishap,
        /// How often it was asked to save something.
        saves: AtomicUsize,
    }

    impl With {
        fn mishap(outbox: &InMemoryNotificationRepository, mishap: Mishap) -> Arc<Self> {
            Arc::new(Self {
                outbox: outbox.clone(),
                mishap,
                saves: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl NotificationRepository for With {
        async fn insert(&self, _: &Notification) -> Result<(), AppError> {
            unreachable!("a job inserts nothing")
        }

        async fn claim(
            &self,
            id: NotificationId,
            now: Timestamp,
            lease_until: Timestamp,
        ) -> Result<Claim, AppError> {
            match self.mishap {
                Mishap::NoAnswer => Err(AppError::internal("the connection broke")),
                Mishap::Unreadable => Err(NotificationError::GivenUp(id).into()),
                _ => self.outbox.claim(id, now, lease_until).await,
            }
        }

        async fn take_overdue(
            &self,
            _: Timestamp,
            _: Timestamp,
            _: u32,
        ) -> Result<Vec<NotificationId>, AppError> {
            unreachable!("a job looks for no other email")
        }

        async fn give_back_overdue(
            &self,
            _: &[NotificationId],
            _: Timestamp,
        ) -> Result<(), AppError> {
            unreachable!("a job looks for no other email")
        }

        async fn update(
            &self,
            notification: &Notification,
            lease_until: Timestamp,
            now: Timestamp,
        ) -> Result<bool, AppError> {
            let before = self.saves.fetch_add(1, Ordering::SeqCst);
            let fails = match self.mishap {
                Mishap::Down => true,
                Mishap::DownOnceCounted => before > 0,
                Mishap::FailsOnceCounted => before == 1,
                _ => false,
            };
            if fails {
                return Err(AppError::internal("the connection broke"));
            }
            let saved = self.outbox.update(notification, lease_until, now).await?;
            match (self.mishap, before) {
                (Mishap::Erased, 0) => assert_eq!(erase(&self.outbox, ADA).await, 1),
                (Mishap::AnswerLost, 0) | (Mishap::LastAnswerLost, 1) => {
                    return Err(AppError::internal("the connection broke"));
                }
                _ => {}
            }
            Ok(saved)
        }

        async fn hold_claimed(
            &self,
            id: NotificationId,
            lease_until: Timestamp,
            now: Timestamp,
            send: TimeDelta,
        ) -> Result<Option<DeliveryHold>, AppError> {
            if matches!(self.mishap, Mishap::NotHeld) {
                return Err(AppError::internal("the connection broke"));
            }
            self.outbox.hold_claimed(id, lease_until, now, send).await
        }

        async fn delete_addressed_to(
            &self,
            _: Uuid,
            _: &str,
            _: Timestamp,
        ) -> Result<u64, AppError> {
            unreachable!("a job erases nothing")
        }

        async fn backlog(&self, _: Timestamp) -> Result<Backlog, AppError> {
            unreachable!("a job counts nothing")
        }

        async fn delete_settled(&self, _: Timestamp, _: u32) -> Result<u64, AppError> {
            unreachable!("a job deletes nothing")
        }

        async fn latest(
            &self,
            _: &notifications_domain::WhichEmails,
            _: u32,
        ) -> Result<Vec<notifications_domain::EmailRecord>, AppError> {
            unreachable!("a job shows nothing")
        }
    }

    #[tokio::test]
    async fn an_email_erased_once_its_try_was_counted_is_not_sent() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let mailbox = Arc::new(InMemoryMailbox::default());
        let send = SendEmail::new(
            With::mishap(&outbox, Mishap::Erased),
            mailbox.clone(),
            Arc::new(SystemClock),
        );

        let err = send.handle(&job(id, 1)).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "to look again");
        send.handle(&job(id, 2)).await.unwrap();
        assert!(mailbox.take().is_empty());
    }

    #[tokio::test]
    async fn a_try_that_the_outbox_fails_before_the_send_does_not_count() {
        for mishap in [Mishap::NoAnswer, Mishap::AnswerLost, Mishap::NotHeld] {
            let outbox = InMemoryNotificationRepository::default();
            let id = queue(&outbox, ADA).await;
            let mailbox = Arc::new(InMemoryMailbox::default());
            let send = SendEmail::new(
                With::mishap(&outbox, mishap),
                mailbox.clone(),
                Arc::new(SystemClock),
            );

            let err = send.handle(&job(id, 1)).await.unwrap_err();

            assert_eq!(err.code(), "notifications.outbox_failed", "{mishap:?}");
            assert!(err.retry_after().is_some(), "the job loses no try either");
            assert!(mailbox.take().is_empty(), "{mishap:?}: nothing was sent");
            assert_eq!(outbox.all()[0].attempts(), 0, "{mishap:?}");
            // The job comes back, once the outbox answers.
            sending(&outbox, &mailbox)
                .handle(&job(id, 1))
                .await
                .unwrap();
            assert_eq!(mailbox.take().len(), 1);
            assert_eq!(outbox.all()[0].attempts(), 1);
        }
    }

    #[tokio::test]
    async fn a_job_that_the_outbox_fails_comes_back_after_as_long_as_it_has_waited() {
        let outbox = InMemoryNotificationRepository::default();
        let new = job_for(queue(&outbox, ADA).await).unwrap();
        let now = SystemClock.now();
        let send = SendEmail::new(
            With::mishap(&outbox, Mishap::NoAnswer),
            Arc::new(InMemoryMailbox::default()),
            Arc::new(FixedClock(now)),
        );

        let mut waits = Vec::new();
        for waited in [-5, 0, 20, 100, 299, 86_400] {
            let queued = now - TimeDelta::seconds(waited);
            let job = Job::new(Uuid::now_v7(), new.kind(), new.payload(), 1, queued);
            let err = send.handle(&job).await.unwrap_err();
            waits.push(err.retry_after().expect("later").as_secs());
        }

        assert_eq!(waits, [15, 15, 20, 100, 299, 300]);
    }

    #[tokio::test]
    async fn the_job_of_an_email_that_cannot_be_read_dies() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let send = SendEmail::new(
            With::mishap(&outbox, Mishap::Unreadable),
            Arc::new(InMemoryMailbox::default()),
            Arc::new(SystemClock),
        );

        let err = send.handle(&job(id, 1)).await.unwrap_err();

        assert_eq!(err.code(), "notifications.given_up");
        assert_eq!(err.retry_after(), None, "it is not put off");
    }

    #[tokio::test]
    async fn an_email_whose_try_cannot_be_counted_is_not_sent() {
        let outbox = InMemoryNotificationRepository::default();
        let id = queue(&outbox, ADA).await;
        let mailbox = Arc::new(InMemoryMailbox::default());
        let send = SendEmail::new(
            With::mishap(&outbox, Mishap::Down),
            mailbox.clone(),
            Arc::new(SystemClock),
        );

        let err = send.handle(&job(id, 1)).await.unwrap_err();

        assert_eq!(err.code(), "notifications.outbox_failed");
        assert!(mailbox.take().is_empty());
        let stored = &outbox.all()[0];
        assert_eq!(stored.attempts(), 0);
        assert!(!stored.is_due(SystemClock.now()), "it keeps its claim");
    }

    const REVOKED: SenderRefusal = SenderRefusal {
        provider: "SendGrid",
        status: 401,
    };
    const FORBIDDEN: SenderRefusal = SenderRefusal {
        provider: "SendGrid",
        status: 403,
    };

    /// A provider that refuses the sender, with a reply that repeats the
    /// address, until it accepts it again.
    #[derive(Default)]
    struct Provider {
        accepts: AtomicBool,
        /// Whether it has an outage, and refuses nobody.
        is_down: AtomicBool,
        /// Whether it refuses with a 403, rather than a 401.
        forbids: AtomicBool,
        /// How often it was asked to take an email.
        asked: AtomicUsize,
        mailbox: InMemoryMailbox,
    }

    impl Provider {
        /// How often it was asked since the last call.
        fn asked(&self) -> usize {
            self.asked.swap(0, Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl EmailSender for Provider {
        async fn send(&self, email: &Email, deadline: Instant) -> Result<(), DeliveryError> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            // While another job's send may be under way too.
            tokio::task::yield_now().await;
            if self.is_down.load(Ordering::SeqCst) {
                return Err(DeliveryError::temporary("timed out"));
            }
            if self.accepts.load(Ordering::SeqCst) {
                return self.mailbox.send(email, deadline).await;
            }
            let forbids = self.forbids.load(Ordering::SeqCst);
            let refusal = if forbids { FORBIDDEN } else { REVOKED };
            let status = refusal.status;
            let reason = format!("SendGrid answered {status}: no mail for {}", email.to());
            Err(DeliveryError::sender_refused(refusal, reason))
        }
    }

    /// Sends through `provider`, by a clock that the test moves on.
    fn sending_by(
        clock: &Arc<MovingClock>,
        outbox: Arc<dyn NotificationRepository>,
        provider: &Arc<Provider>,
    ) -> SendEmail {
        SendEmail::new(outbox, provider.clone(), clock.clone())
    }

    fn minutes(minutes: u64) -> Duration {
        Duration::from_secs(minutes * 60)
    }

    #[tokio::test]
    async fn once_the_provider_refuses_the_sender_no_other_email_is_tried_for_a_while() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(queue(&outbox, ADA).await);
        }
        let traced = TracedErrors::start();
        let began = clock.now();

        for &id in &ids {
            // Whichever clone runs the job: a worker's is one.
            let err = send.clone().handle(&job(id, 1)).await.unwrap_err();

            assert_eq!(err.code(), "notifications.sender_refused");
            let wait = err.retry_after().expect("put off, no try counted");
            assert!(wait > Duration::from_secs(55), "{wait:?}");
            let told = told(&err);
            assert!(!told.contains(ADA) && !holds_number(&told, "401"), "{told}");
        }

        assert_eq!(provider.asked(), 1, "one email is tried");
        for stored in outbox.all() {
            assert_eq!(stored.status(), NotificationStatus::Pending);
            assert_eq!(stored.attempts(), 0, "no try counts");
            assert!(!body(&stored).is_empty(), "it is sent later");
            let last = began + SenderRefusal::PAUSE - TimeDelta::milliseconds(1);
            assert!(!stored.is_due(last), "not before the pause ends");
            let reason = stored.last_error().expect("why it waits");
            if stored.id() == ids[0] {
                assert_eq!(reason, "SendGrid answered 401: no mail for ada@example.com");
            } else {
                assert_eq!(reason, "not sent: SendGrid refuses the sender (401)");
            }
        }
        let events = traced.events();
        let [event] = events.as_slice() else {
            panic!("one ERROR for them all, not {events:?}");
        };
        assert_eq!(event.errors["error"], ["SendGrid refuses the sender (401)"]);
        assert_eq!(event.fields["provider"], "SendGrid");
        assert_eq!(event.fields["status"], "401");
        assert_eq!(event.fields["notification"], ids[0].to_string());
        assert!(!format!("{event:?}").contains(ADA), "{event:?}");
    }

    #[tokio::test]
    async fn emails_that_waited_for_the_sender_go_once_it_is_accepted() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let ids = [queue(&outbox, ADA).await, queue(&outbox, ADA).await];
        let traced = TracedErrors::start();

        // Far more often than an email may be tried.
        for looks in 1..=10 {
            for id in ids {
                let err = send.handle(&job(id, 1)).await.unwrap_err();
                assert_eq!(err.code(), "notifications.sender_refused");
            }
            assert_eq!(provider.asked(), 1, "after each pause, one is tried");
            assert_eq!(traced.events().len(), looks, "and the log says so again");
            clock.advance(minutes(15));
        }
        provider.accepts.store(true, Ordering::SeqCst);
        for id in ids {
            send.handle(&job(id, 1)).await.unwrap();
        }

        assert_eq!(provider.mailbox.take().len(), 2);
        for stored in outbox.all() {
            assert_eq!(stored.status(), NotificationStatus::Sent);
            assert_eq!((stored.attempts(), body(&stored)), (1, ""));
        }
    }

    #[tokio::test]
    async fn sends_under_way_as_the_sender_is_refused_pause_once() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let (first, second) = (queue(&outbox, ADA).await, queue(&outbox, ADA).await);
        let traced = TracedErrors::start();

        let (first, second) = (job(first, 1), job(second, 1));
        let (first, second) = tokio::join!(send.handle(&first), send.handle(&second));

        assert_eq!(first.unwrap_err().code(), "notifications.sender_refused");
        assert_eq!(second.unwrap_err().code(), "notifications.sender_refused");
        assert_eq!(provider.asked(), 2);
        assert_eq!(traced.events().len(), 1);
    }

    #[tokio::test]
    async fn a_login_refused_just_after_an_address_shows_at_once_and_holds_new_emails() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let traced = TracedErrors::start();
        provider.forbids.store(true, Ordering::SeqCst);
        let forbidden = queue(&outbox, "stranger@example.com").await;
        send.handle(&job(forbidden, 1)).await.unwrap_err();

        provider.forbids.store(false, Ordering::SeqCst);
        for _ in 0..3 {
            let id = queue(&outbox, ADA).await;
            let err = send.handle(&job(id, 1)).await.unwrap_err();
            assert_eq!(err.code(), "notifications.sender_refused");
        }

        assert_eq!(provider.asked(), 2, "the stranger's, and Ada's first");
        let logged = traced.events();
        let statuses: Vec<_> = logged.iter().map(|event| &event.fields["status"]).collect();
        assert_eq!(statuses, ["403", "401"]);
    }

    #[tokio::test]
    async fn an_address_that_a_provider_forbids_holds_up_no_other_email() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        provider.is_down.store(true, Ordering::SeqCst);
        let failed = queue_by(clock.clone(), &outbox, ADA).await;
        send.handle(&job(failed, 1)).await.unwrap_err();
        provider.is_down.store(false, Ordering::SeqCst);
        assert_eq!(provider.asked(), 1);

        provider.forbids.store(true, Ordering::SeqCst);
        let traced = TracedErrors::start();
        let forbidden = queue(&outbox, "stranger@example.com").await;
        send.handle(&job(forbidden, 1)).await.unwrap_err();
        clock.advance(minutes(1));
        let another = queue_by(clock.clone(), &outbox, "stranger@example.com").await;
        send.handle(&job(another, 1)).await.unwrap_err();
        assert_eq!(provider.asked(), 2);

        let err = send.handle(&job(forbidden, 1)).await.unwrap_err();
        assert_eq!(err.code(), "notifications.sender_refused");
        assert_eq!(provider.asked(), 0, "one refused before waits");

        // It takes Ada's, in the pause that the last refusal began: a new
        // one, and the one that its outage had failed.
        provider.accepts.store(true, Ordering::SeqCst);
        let new = queue_by(clock.clone(), &outbox, ADA).await;
        send.handle(&job(new, 1)).await.unwrap();
        send.handle(&job(failed, 2)).await.unwrap();

        assert_eq!(provider.mailbox.take().len(), 2);
        assert_eq!(provider.asked(), 2);
        assert_eq!(traced.events().len(), 2, "one for each pause");
    }

    #[tokio::test]
    async fn once_the_provider_takes_an_email_no_forbidden_address_holds_up_those_that_waited() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let waited = queue_by(clock.clone(), &outbox, ADA).await;
        send.handle(&job(waited, 1)).await.unwrap_err();
        // The key is right again, but for a stranger's address, and that one
        // is refused each time just before Ada's is due.
        clock.advance(minutes(15));
        provider.forbids.store(true, Ordering::SeqCst);
        let forbidden = queue_by(clock.clone(), &outbox, "stranger@example.com").await;
        send.handle(&job(forbidden, 1)).await.unwrap_err();
        send.handle(&job(waited, 1)).await.unwrap_err();
        assert_eq!(provider.asked(), 2, "Ada's was held");

        provider.accepts.store(true, Ordering::SeqCst);
        let new = queue_by(clock.clone(), &outbox, ADA).await;
        send.handle(&job(new, 1)).await.unwrap();
        clock.advance(minutes(15));
        provider.accepts.store(false, Ordering::SeqCst);
        send.handle(&job(forbidden, 1)).await.unwrap_err();
        provider.accepts.store(true, Ordering::SeqCst);

        send.handle(&job(waited, 1)).await.unwrap();

        assert_eq!(provider.mailbox.take().len(), 2);
    }

    #[tokio::test]
    async fn while_a_provider_forbids_the_sender_each_new_email_is_tried_once() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        provider.forbids.store(true, Ordering::SeqCst);
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let traced = TracedErrors::start();
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(queue(&outbox, ADA).await);
        }

        for tried in [3, 1, 1] {
            for &id in &ids {
                let err = send.handle(&job(id, 1)).await.unwrap_err();
                assert_eq!(err.code(), "notifications.sender_refused");
            }
            assert_eq!(provider.asked(), tried, "then one after each pause");
            clock.advance(minutes(15));
        }

        assert_eq!(traced.events().len(), 3, "one for each pause");
        for stored in outbox.all() {
            assert_eq!(stored.status(), NotificationStatus::Pending);
            assert_eq!(stored.attempts(), 0, "no try counts");
        }
    }

    #[tokio::test]
    async fn an_email_that_waited_a_day_for_the_sender_is_given_up_on() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let ids = [queue(&outbox, ADA).await, queue(&outbox, ADA).await];
        clock.advance(minutes(24 * 60));
        let traced = TracedErrors::start();

        for id in ids {
            let err = send.handle(&job(id, 1)).await.unwrap_err();
            assert_eq!(err.code(), "notifications.given_up");
            assert_eq!(err.retry_after(), None, "its job dies");
        }

        assert_eq!(provider.asked(), 2, "each has a last try");
        assert_eq!(traced.events().len(), 1);
        for stored in outbox.all() {
            assert_eq!(stored.status(), NotificationStatus::Failed);
            assert_eq!(body(&stored), "", "given up on, it keeps no body");
            let reason = stored.last_error().expect("the provider's words");
            assert!(reason.starts_with("SendGrid answered 401"), "{reason}");
        }
    }

    #[tokio::test]
    async fn an_email_that_waited_a_day_is_not_given_up_on_for_what_another_was_told() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let old = queue(&outbox, ADA).await;
        clock.advance(minutes(24 * 60));
        let refused = queue_by(clock.clone(), &outbox, ADA).await;
        let new = queue_by(clock.clone(), &outbox, ADA).await;
        send.handle(&job(refused, 1)).await.unwrap_err();
        // As when only that one's recipient was refused.
        provider.accepts.store(true, Ordering::SeqCst);

        send.handle(&job(old, 1)).await.unwrap();

        assert_eq!(provider.mailbox.take().len(), 1);
        let err = send.handle(&job(new, 1)).await.unwrap_err();
        assert_eq!(err.code(), "notifications.sender_refused", "it may wait");
        assert_eq!(provider.asked(), 2);
    }

    #[tokio::test]
    async fn the_job_of_an_email_given_up_on_after_a_day_dies_though_the_outbox_lost_its_answer() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let losing = With::mishap(&outbox, Mishap::LastAnswerLost);
        let id = queue(&outbox, ADA).await;
        clock.advance(minutes(24 * 60));

        let err = sending_by(&clock, losing, &provider)
            .handle(&job(id, 1))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(err.retry_after(), None, "a try of the job, so that it dies");
        assert_eq!(outbox.all()[0].status(), NotificationStatus::Failed);
        let err = sending_by(&clock, Arc::new(outbox), &provider)
            .handle(&job(id, 2))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "notifications.given_up");
        assert_eq!(err.retry_after(), None);
    }

    #[tokio::test]
    async fn an_email_out_of_tries_does_not_wait_for_the_sender() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let send = sending_by(&clock, Arc::new(outbox.clone()), &provider);
        let email = Email::new(
            EmailAddress::parse(ADA).unwrap(),
            Subject::parse("Reset your password").unwrap(),
            "https://app.example/reset-password#token=secret",
        );
        let mut tried = Notification::new(Message::Email(email), clock.now());
        for _ in 0..Notification::MAX_ATTEMPTS {
            assert!(tried.start_try());
        }
        outbox.insert(&tried).await.unwrap();
        let refused = queue(&outbox, ADA).await;
        send.handle(&job(refused, 1)).await.unwrap_err();

        let err = send.handle(&job(tried.id(), 1)).await.unwrap_err();

        assert_eq!(err.code(), "notifications.given_up");
        let all = outbox.all();
        let stored = all.iter().find(|stored| stored.id() == tried.id()).unwrap();
        assert_eq!(stored.attempts(), Notification::MAX_ATTEMPTS);
        assert!(stored.last_error().unwrap().starts_with("out of tries"));
        assert_eq!(body(stored), "");
    }

    #[tokio::test]
    async fn no_try_counts_if_the_outbox_fails_once_to_save_that_the_sender_was_refused() {
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        for (mishap, code) in [
            (Mishap::FailsOnceCounted, "notifications.sender_refused"),
            // Saved, though it did not say so: the job looks again.
            (Mishap::LastAnswerLost, "notifications.not_due"),
        ] {
            let outbox = InMemoryNotificationRepository::default();
            let id = queue(&outbox, ADA).await;

            let err = sending_by(&clock, With::mishap(&outbox, mishap), &provider)
                .handle(&job(id, 1))
                .await
                .unwrap_err();

            assert_eq!(err.code(), code, "{mishap:?}");
            assert!(err.retry_after().is_some(), "its job is put off");
            let stored = &outbox.all()[0];
            assert_eq!(stored.attempts(), 0, "{mishap:?}: the email's");
            assert!(stored.last_error().unwrap().contains("401"), "{mishap:?}");
        }
        assert_eq!(provider.asked(), 2);
    }

    #[tokio::test]
    async fn a_job_loses_no_try_when_the_outbox_cannot_save_that_the_sender_was_refused() {
        let outbox = InMemoryNotificationRepository::default();
        let clock = Arc::new(MovingClock::default());
        let provider = Arc::new(Provider::default());
        let failing = With::mishap(&outbox, Mishap::DownOnceCounted);
        let send = sending_by(&clock, failing, &provider);

        // The first is refused, and the second not even tried.
        for _ in 0..2 {
            let id = queue(&outbox, ADA).await;
            let err = send.handle(&job(id, 1)).await.unwrap_err();
            assert_eq!(err.code(), "notifications.outbox_failed");
            assert!(err.retry_after().is_some(), "its job is put off");
        }

        assert_eq!(provider.asked(), 1);
    }

    #[test]
    fn a_pause_lasts_a_minute_and_ends_if_the_clock_is_set_back() {
        let pause = Pause::default();
        let began = SystemClock.now();
        let after = |seconds| began + TimeDelta::seconds(seconds);
        assert_eq!(pause.at(began), None);

        assert!(pause.start(REVOKED, began));

        assert_eq!(pause.at(began), Some(REVOKED));
        assert_eq!(pause.at(after(59)), Some(REVOKED));
        assert!(!pause.start(REVOKED, after(59)), "it is on already");
        assert_eq!(pause.at(after(60)), None, "and no longer for that");
        assert_eq!(pause.at(after(-1)), None);
        assert!(pause.start(REVOKED, after(60)));
        assert_eq!(pause.at(after(119)), Some(REVOKED));
    }

    #[test]
    fn a_refusal_of_the_login_takes_over_from_another_and_gives_way_to_none() {
        let pause = Pause::default();
        let began = SystemClock.now();
        let after = |seconds| began + TimeDelta::seconds(seconds);
        assert!(pause.start(FORBIDDEN, began));
        assert!(!pause.start(FORBIDDEN, after(30)), "it is on already");

        assert!(pause.start(REVOKED, after(30)));

        assert!(!pause.start(FORBIDDEN, after(31)));
        assert_eq!(pause.at(after(89)), Some(REVOKED), "a minute from then");
        assert_eq!(pause.at(after(90)), None);
    }

    #[test]
    fn an_email_that_the_provider_took_outweighs_every_refusal_but_of_the_login() {
        let pause = Pause::default();
        let took = SystemClock.now();
        let after = |minutes| took + TimeDelta::minutes(minutes);
        pause.sender_accepted(took);

        assert!(pause.start(FORBIDDEN, took), "the log says so all the same");
        assert_eq!(pause.at(took), None);
        assert!(pause.start(FORBIDDEN, after(15)));
        assert_eq!(pause.at(after(15)), None, "as the last that waited is due");
        assert_eq!(pause.at(after(-1)), None);
        assert!(pause.start(FORBIDDEN, after(16)));
        assert_eq!(pause.at(after(16)), Some(FORBIDDEN), "but no longer");

        pause.sender_accepted(after(16));
        assert_eq!(pause.at(after(16)), None, "also one that has begun");
        assert!(pause.start(REVOKED, after(16)));
        assert_eq!(pause.at(after(16)), Some(REVOKED));
    }
}
