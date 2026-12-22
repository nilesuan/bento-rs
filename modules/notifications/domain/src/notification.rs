use std::fmt;

use kernel::{TimeDelta, Timestamp};
use uuid::Uuid;

use crate::Email;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NotificationId(Uuid);

impl NotificationId {
    /// A new, time-ordered (UUIDv7) id.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for NotificationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// What to deliver, by channel. SMS and push would be new variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Email(Email),
}

impl Message {
    /// Drops what the message says, keeping where it goes: an email's body
    /// may carry a link that signs someone in or resets a password.
    fn forget_contents(&mut self) {
        match self {
            Self::Email(email) => email.forget_body(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationStatus {
    /// Waiting for its first or next delivery attempt.
    Pending,
    /// Delivered.
    Sent,
    /// Given up on: the failure was permanent, or every attempt failed.
    Failed,
}

/// Why a delivery attempt failed, as a sender reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryError {
    pub reason: String,
    /// Retrying cannot help, for example because the mailbox does not exist.
    pub permanent: bool,
}

impl DeliveryError {
    pub fn temporary(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            permanent: false,
        }
    }

    pub fn permanent(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            permanent: true,
        }
    }
}

/// A message on its way to someone, with the history of its delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    id: NotificationId,
    /// The account it is about, when the module that sent it said so:
    /// erasing that account's user deletes it, and no other account's.
    account_id: Option<Uuid>,
    message: Message,
    status: NotificationStatus,
    attempts: u32,
    last_error: Option<String>,
    created_at: Timestamp,
    next_attempt_at: Timestamp,
    sent_at: Option<Timestamp>,
}

impl Notification {
    /// Attempts before a notification is given up on. Each counts once it
    /// starts ([`Self::start_try`]).
    pub const MAX_ATTEMPTS: u32 = 5;

    /// The reason a notification claimed again after its last try is given
    /// up on.
    const OUT_OF_TRIES: &str = "out of tries: its last try never ended";

    /// A new notification, due at once.
    pub fn new(message: Message, now: Timestamp) -> Self {
        Self {
            id: NotificationId::generate(),
            account_id: None,
            message,
            status: NotificationStatus::Pending,
            attempts: 0,
            last_error: None,
            created_at: now,
            next_attempt_at: now,
            sent_at: None,
        }
    }

    /// Starts a try at delivering it, and counts the try now, before the
    /// send, so that a try whose outcome is never recorded, as when the
    /// process stops mid-send, counts all the same. Returns whether to send
    /// it.
    ///
    /// With [`Self::MAX_ATTEMPTS`] tries counted already, the last of them
    /// never ended, since its outcome would have settled the notification:
    /// it is given up on instead, unsent, with "out of tries" in
    /// [`last_error`](Self::last_error), and its contents are dropped, as
    /// after a failure. One that is not pending is left as it is, unsent.
    #[must_use = "only a try that started may send the notification"]
    pub fn start_try(&mut self) -> bool {
        if self.status != NotificationStatus::Pending {
            return false;
        }
        if self.attempts >= Self::MAX_ATTEMPTS {
            self.status = NotificationStatus::Failed;
            self.last_error = Some(Self::OUT_OF_TRIES.to_owned());
            self.message.forget_contents();
            return false;
        }
        self.attempts += 1;
        true
    }

    /// Records a successful delivery, by the try that
    /// [`start_try`](Self::start_try) counted. The message's contents are
    /// dropped: nothing sends it again, and an email's body may hold a
    /// working link.
    pub fn record_delivery(&mut self, now: Timestamp) {
        self.status = NotificationStatus::Sent;
        self.last_error = None;
        self.sent_at = Some(now);
        self.message.forget_contents();
    }

    /// Records a failed delivery, by the try that
    /// [`start_try`](Self::start_try) counted. A temporary failure is
    /// retried after 1, 2, 4 and 8 minutes; after [`Self::MAX_ATTEMPTS`]
    /// tries, or at the first permanent failure, the notification is given
    /// up on, and its contents are dropped as after a delivery.
    pub fn record_failure(&mut self, error: &DeliveryError, now: Timestamp) {
        self.last_error = Some(error.reason.clone());
        if error.permanent || self.attempts >= Self::MAX_ATTEMPTS {
            self.status = NotificationStatus::Failed;
            self.message.forget_contents();
        } else {
            self.next_attempt_at = now + Self::retry_delay(self.attempts);
        }
    }

    /// The wait after the `attempts`-th failure: one minute, doubled each time.
    fn retry_delay(attempts: u32) -> TimeDelta {
        TimeDelta::minutes(1 << attempts.saturating_sub(1).min(10))
    }

    /// Rebuilds a notification from storage. For repository adapters only.
    #[allow(clippy::too_many_arguments)] // one argument per stored column
    pub fn restore(
        id: NotificationId,
        message: Message,
        status: NotificationStatus,
        attempts: u32,
        last_error: Option<String>,
        created_at: Timestamp,
        next_attempt_at: Timestamp,
        sent_at: Option<Timestamp>,
    ) -> Self {
        Self {
            id,
            account_id: None,
            message,
            status,
            attempts,
            last_error,
            created_at,
            next_attempt_at,
            sent_at,
        }
    }

    /// The same notification, about the account `id`, if any: what erasing
    /// a user finds it by, rather than by its address alone (ADR 0042).
    pub fn for_account(mut self, id: Option<Uuid>) -> Self {
        self.account_id = id;
        self
    }

    pub fn account_id(&self) -> Option<Uuid> {
        self.account_id
    }

    pub fn id(&self) -> NotificationId {
        self.id
    }

    pub fn message(&self) -> &Message {
        &self.message
    }

    pub fn status(&self) -> NotificationStatus {
        self.status
    }

    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    pub fn next_attempt_at(&self) -> Timestamp {
        self.next_attempt_at
    }

    pub fn sent_at(&self) -> Option<Timestamp> {
        self.sent_at
    }

    /// Whether a worker may try to deliver it at `now`.
    pub fn is_due(&self, now: Timestamp) -> bool {
        self.status == NotificationStatus::Pending && self.next_attempt_at <= now
    }

    /// Leases a due notification to one worker until `until`, so no other
    /// worker picks it up meanwhile. If the worker dies, it is due again then.
    pub fn lease(&mut self, until: Timestamp) {
        self.next_attempt_at = until;
    }

    /// A time by which it was sent or given up on, `None` while it is
    /// pending: the end of the lease of its last try, since an outcome is
    /// saved only while the lease holds. At most a lease, 5 minutes, after
    /// the outcome.
    pub fn settled_by(&self) -> Option<Timestamp> {
        (self.status != NotificationStatus::Pending).then_some(self.next_attempt_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EmailAddress, Subject};

    fn now() -> Timestamp {
        Timestamp::from_timestamp(1_767_225_600, 0).unwrap()
    }

    fn notification() -> Notification {
        let email = Email::new(
            EmailAddress::parse("ada@example.com").unwrap(),
            Subject::parse("Hello").unwrap(),
            "Hi Ada",
        );
        Notification::new(Message::Email(email), now())
    }

    fn body(notification: &Notification) -> &str {
        let Message::Email(email) = notification.message();
        email.body()
    }

    #[test]
    fn the_body_is_kept_only_while_it_may_be_sent() {
        let mut sent = notification();
        sent.record_delivery(now());
        assert_eq!(body(&sent), "", "a delivered email keeps no body");

        let mut retried = notification();
        retried.record_failure(&DeliveryError::temporary("busy"), now());
        assert_eq!(body(&retried), "Hi Ada", "a retry still needs the body");

        let mut refused = notification();
        refused.record_failure(&DeliveryError::permanent("no such mailbox"), now());
        assert_eq!(body(&refused), "", "an email given up on keeps no body");
    }

    #[test]
    fn a_new_notification_is_due_at_once() {
        let notification = notification();

        assert_eq!(notification.status(), NotificationStatus::Pending);
        assert!(notification.is_due(now()));
    }

    #[test]
    fn a_delivery_is_recorded() {
        let mut notification = notification();

        assert!(notification.start_try());
        notification.record_delivery(now());

        assert_eq!(notification.status(), NotificationStatus::Sent);
        assert_eq!(notification.attempts(), 1);
        assert_eq!(notification.sent_at(), Some(now()));
        assert!(!notification.is_due(now()));
    }

    #[test]
    fn a_try_counts_once_it_starts_and_its_outcome_counts_none() {
        let mut notification = notification();

        assert!(notification.start_try(), "a pending email is sent");
        assert_eq!(notification.attempts(), 1);
        notification.record_failure(&DeliveryError::temporary("busy"), now());
        assert_eq!(notification.attempts(), 1, "its failure counts no try");

        assert!(notification.start_try());
        notification.record_delivery(now());
        assert_eq!(notification.attempts(), 2, "nor does its delivery");

        assert!(!notification.start_try(), "a sent email is not sent again");
        assert_eq!(notification.attempts(), 2);
        assert_eq!(notification.status(), NotificationStatus::Sent);
    }

    #[test]
    fn the_try_after_the_last_gives_the_email_up_unsent() {
        let mut notification = notification();
        // Tries that never ended: none of their outcomes was recorded.
        for _ in 0..Notification::MAX_ATTEMPTS {
            assert!(notification.start_try());
        }
        assert_eq!(notification.status(), NotificationStatus::Pending);
        assert_eq!(body(&notification), "Hi Ada");

        assert!(!notification.start_try(), "the sixth is not sent");

        assert_eq!(notification.status(), NotificationStatus::Failed);
        assert_eq!(notification.attempts(), Notification::MAX_ATTEMPTS);
        assert_eq!(
            notification.last_error(),
            Some("out of tries: its last try never ended")
        );
        assert_eq!(body(&notification), "", "given up on, it keeps no body");
        assert_eq!(notification.sent_at(), None);
        assert!(!notification.is_due(now()));
    }

    #[test]
    fn temporary_failures_back_off_then_give_up() {
        let mut notification = notification();
        let error = DeliveryError::temporary("connection refused");
        let fail = |notification: &mut Notification| {
            assert!(notification.start_try());
            notification.record_failure(&error, now());
        };

        fail(&mut notification);
        assert_eq!(notification.status(), NotificationStatus::Pending);
        assert_eq!(
            notification.next_attempt_at(),
            now() + TimeDelta::minutes(1)
        );
        fail(&mut notification);
        assert_eq!(
            notification.next_attempt_at(),
            now() + TimeDelta::minutes(2)
        );

        for _ in 2..Notification::MAX_ATTEMPTS {
            fail(&mut notification);
        }
        assert_eq!(notification.status(), NotificationStatus::Failed);
        assert_eq!(notification.attempts(), Notification::MAX_ATTEMPTS);
        assert_eq!(notification.last_error(), Some("connection refused"));
    }

    #[test]
    fn it_is_settled_by_the_end_of_the_lease_of_its_last_try() {
        let lease = now() + TimeDelta::minutes(5);
        let mut sent = notification();
        sent.lease(lease);
        assert_eq!(sent.settled_by(), None, "pending");
        sent.record_delivery(now());
        assert_eq!(sent.settled_by(), Some(lease));

        let mut retried = notification();
        retried.lease(lease);
        retried.record_failure(&DeliveryError::temporary("busy"), now());
        assert_eq!(retried.settled_by(), None, "tried again later");

        let mut refused = notification();
        refused.lease(lease);
        refused.record_failure(&DeliveryError::permanent("no such mailbox"), now());
        assert_eq!(refused.settled_by(), Some(lease));
    }

    #[test]
    fn a_permanent_failure_gives_up_at_once() {
        let mut notification = notification();

        assert!(notification.start_try());
        notification.record_failure(&DeliveryError::permanent("no such mailbox"), now());

        assert_eq!(notification.status(), NotificationStatus::Failed);
        assert_eq!(notification.attempts(), 1);
    }
}
