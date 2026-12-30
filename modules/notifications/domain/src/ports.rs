use std::fmt;

use async_trait::async_trait;
use kernel::{AppError, TimeDelta, Timestamp};
use uuid::Uuid;

use crate::{DeliveryError, Email, EmailAddress, Notification, NotificationId, NotificationStatus};

/// What a worker holds while it sends a notification that it claimed:
/// until it is dropped, a deletion of the notification waits. See
/// [`NotificationRepository::hold_claimed`].
pub type DeliveryHold = Box<dyn Send>;

/// What [`NotificationRepository::claim`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// It was due, and is now leased to whoever asked.
    Due(Notification),
    /// It is pending, and not due before this time: another worker holds it
    /// until then, or its last try has just failed. A time that has passed
    /// means that a worker holds it at this moment: ask again soon.
    NotBefore(Timestamp),
    /// It was given up on: nothing delivers it any more.
    GivenUp,
    /// There is nothing to deliver: it was sent or deleted.
    Settled,
}

/// The outbox: where notifications wait for delivery. Implemented in
/// `notifications-infrastructure` (Postgres and in-memory); every
/// implementation must behave the same.
///
/// What a try at sending one asks of it, [`claim`](Self::claim),
/// [`update`](Self::update) and [`hold_claimed`](Self::hold_claimed), waits
/// for seconds only, for whoever holds the notification or for a store that
/// does not answer, then fails. A try that waited for longer would end by
/// its job's timeout, and count, though nothing was sent.
#[async_trait]
pub trait NotificationRepository: Send + Sync {
    async fn insert(&self, notification: &Notification) -> Result<(), AppError>;

    /// Takes the notification `id` if it is due at `now`, and leases it
    /// until `lease_until` (see [`Notification::lease`]): two workers never
    /// get the same one. One that a send still
    /// [holds](Self::hold_claimed), though its lease has run out, is not
    /// taken, and is not waited for. One that cannot be read, as after an
    /// edit by hand, is given up on, and this fails with
    /// [`NotificationError::GivenUp`](crate::NotificationError::GivenUp).
    async fn claim(
        &self,
        id: NotificationId,
        now: Timestamp,
        lease_until: Timestamp,
    ) -> Result<Claim, AppError>;

    /// Finds up to `limit` notifications that are
    /// [overdue](Notification::is_overdue) at `now`, having been due since
    /// `due_before` or longer, those due the longest first, makes each due
    /// at `now`, and returns their ids. So callers that run at once find
    /// different ones, and one is found again only after twice as long. One
    /// that a worker holds is not found.
    async fn take_overdue(
        &self,
        due_before: Timestamp,
        now: Timestamp,
        limit: u32,
    ) -> Result<Vec<NotificationId>, AppError>;

    /// Undoes what [`take_overdue`](Self::take_overdue) did at `taken_at`
    /// to `ids`: they are due since they were created, as if they had never
    /// been taken, so the next call finds them. One that has changed since,
    /// as when a job claimed it, is left as it is.
    async fn give_back_overdue(
        &self,
        ids: &[NotificationId],
        taken_at: Timestamp,
    ) -> Result<(), AppError>;

    /// Saves a try's count or its outcome, only while the lease that the
    /// notification was claimed with, until `lease_until`, still holds at
    /// `now`. Returns whether it did. It waits for longer than the others,
    /// for over 5 seconds if it must, as while a migration waits for its own
    /// lock: an email that went out goes out again if this fails.
    async fn update(
        &self,
        notification: &Notification,
        lease_until: Timestamp,
        now: Timestamp,
    ) -> Result<bool, AppError>;

    /// Holds the notification for its send, if it may be sent now: it is
    /// still in the outbox, pending, and the claim that leased it until
    /// `lease_until` lasts longer than `send` from `now`, and from now by
    /// the outbox's own clock. `send` is the most that the send and saving
    /// its outcome may take: under a claim that ends sooner, an email could
    /// go out and its outcome be refused, and it would go out again. `None`
    /// if not.
    ///
    /// The hold is the notification's lock, which a write takes too: taking
    /// it waits for a [`delete_addressed_to`](Self::delete_addressed_to)
    /// that is deleting the notification, and then finds it gone, and a
    /// deletion of it that comes while it is held waits until it is
    /// dropped. A worker takes it right before each send and drops it once
    /// the send has ended, so that once a deletion has returned, no send of
    /// what it deleted is under way or starts. A deletion of other
    /// notifications does not wait for it.
    async fn hold_claimed(
        &self,
        id: NotificationId,
        lease_until: Timestamp,
        now: Timestamp,
        send: TimeDelta,
    ) -> Result<Option<DeliveryHold>, AppError>;

    /// Deletes the emails of a user being erased, whatever their status,
    /// claimed ones included: those about the account `account_id`, to
    /// whatever address and whenever they were made, and those to
    /// `address`, in any letter case, that are about no account and were
    /// made at `until` or before. Another account's are kept, even with the
    /// same address: someone who signed up again with it keeps theirs. It
    /// waits for a worker that holds one of them for its send
    /// ([`hold_claimed`](Self::hold_claimed)), so that once this has
    /// returned, no send of what it deleted is under way or starts.
    /// Returns how many there were.
    async fn delete_addressed_to(
        &self,
        account_id: Uuid,
        address: &str,
        until: Timestamp,
    ) -> Result<u64, AppError>;

    /// Deletes up to `limit` notifications that were sent or given up on
    /// before `before` (see [`Notification::settled_by`]), those settled
    /// first first, and returns how many it deleted. Never a pending one.
    /// Callers that run at once delete different notifications, and none
    /// waits for one another holds.
    async fn delete_settled(&self, before: Timestamp, limit: u32) -> Result<u64, AppError>;

    /// What waits in the outbox at `now`, for those who watch it. It changes
    /// nothing, waits for no send that holds a notification, and is asked
    /// for often: Postgres stops counting at 100,000 emails, those due the
    /// longest, and the longest wait is then among those.
    async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError>;

    /// The latest emails that `which` names, up to `limit`, the newest
    /// first, whatever their status, for an operator to see what became of
    /// them. It changes nothing, and waits for no send.
    async fn latest(&self, which: &WhichEmails, limit: u32) -> Result<Vec<EmailRecord>, AppError>;
}

/// Which emails an operator asks for.
#[derive(Clone, PartialEq, Eq)]
pub enum WhichEmails {
    /// The one with this id.
    WithId(NotificationId),
    /// Those to this address, in any letter case.
    To(EmailAddress),
    /// Those whose last try failed: they were given up on, or wait for the
    /// next.
    Failing,
}

/// Written by hand so that no address reaches the logs.
impl fmt::Debug for WhichEmails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WithId(id) => f.debug_tuple("WithId").field(id).finish(),
            Self::To(_) => f.debug_tuple("To").field(&"<redacted>").finish(),
            Self::Failing => f.write_str("Failing"),
        }
    }
}

/// What the outbox holds of an email, but for its text, which may hold a link
/// with a token.
#[derive(Clone, PartialEq, Eq)]
pub struct EmailRecord {
    pub id: NotificationId,
    /// The account that it is about, if any.
    pub account_id: Option<Uuid>,
    pub status: NotificationStatus,
    pub attempts: u32,
    pub to: Shown,
    pub subject: Shown,
    /// Why its last try failed, if it did, as whoever refused it said it: it
    /// may repeat the address.
    pub last_error: Option<Shown>,
    pub created_at: Timestamp,
    /// When it may be tried next, while it is pending.
    pub next_attempt_at: Timestamp,
    pub sent_at: Option<Timestamp>,
}

/// A value of an email; or, where it cannot be read, why not, which holds
/// nothing of it.
pub type Shown = Result<String, String>;

/// Written by hand so that whom an email is to, and about what, never reach
/// the logs.
impl fmt::Debug for EmailRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailRecord")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

/// What waits in the outbox at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backlog {
    /// How many emails are pending, neither sent nor given up on, whatever
    /// each waits for: a worker, its turn, its next try, or a provider that
    /// refuses the sender.
    pub pending: u64,
    /// For how long the one of them that was queued first has waited since
    /// then: zero when none is pending, or when it is from a time to come, as
    /// one is from an instance whose clock is ahead.
    pub longest_wait: TimeDelta,
}

/// Hands emails to a mail server. Implemented in
/// `notifications-infrastructure`: SMTP, a log for development, and an
/// in-memory mailbox for tests.
#[async_trait]
pub trait EmailSender: Send + Sync {
    /// Hands `email` over, and stops trying at `deadline`.
    async fn send(&self, email: &Email, deadline: std::time::Instant) -> Result<(), DeliveryError>;
}
