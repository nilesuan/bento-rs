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
    /// Given up on: the failure was permanent, every attempt failed, or the
    /// provider refused the sender for too long.
    Failed,
}

/// Why a delivery attempt failed, as a sender reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryError {
    pub reason: String,
    pub kind: DeliveryErrorKind,
}

/// What a failed delivery attempt says about the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryErrorKind {
    /// The next may succeed, as after an outage.
    Temporary,
    /// Retrying cannot help, for example because the mailbox does not exist.
    Permanent,
    /// None can succeed, for this email or another, until the provider
    /// accepts the sender again.
    SenderRefused(SenderRefusal),
}

impl DeliveryError {
    pub fn temporary(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            kind: DeliveryErrorKind::Temporary,
        }
    }

    pub fn permanent(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            kind: DeliveryErrorKind::Permanent,
        }
    }

    pub fn sender_refused(refusal: SenderRefusal, reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            kind: DeliveryErrorKind::SenderRefused(refusal),
        }
    }
}

/// A provider's refusal of whoever sends, rather than of one email: its key
/// or password is wrong or was revoked, or its account, role or address may
/// not send. The cause is a setting, here or at the provider, so emails wait
/// until someone has fixed it (ADR 0102).
///
/// Its text is safe to log: it leaves out what the provider said, which may
/// repeat the recipient's address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{provider} refuses the sender ({status})")]
pub struct SenderRefusal {
    /// The provider's name, or `smtp` for an SMTP server.
    pub provider: &'static str,
    /// What it answered: an HTTP status, such as 401, or the code of an SMTP
    /// reply, such as 535.
    pub status: u16,
}

impl SenderRefusal {
    /// How long, once the provider has refused its sender, a process holds
    /// other emails ([`Notification::is_held_by`]): the provider would
    /// refuse each, and a mail server may lock out whoever fails to sign in
    /// again and again.
    pub const PAUSE: TimeDelta = TimeDelta::minutes(1);

    /// How long an email that the provider took outweighs a refusal that is
    /// not [of the login](Self::is_of_the_login): since the provider accepts
    /// the sender, such a refusal is about its email's recipient alone, and
    /// holds no other. Every email that waits comes due once meanwhile, with
    /// a minute to spare for its job to start.
    pub const OUTWEIGHED_FOR: TimeDelta =
        TimeDelta::minutes(Notification::LATEST_FOR_SENDER.num_minutes() + 1);

    /// Whether the login itself was refused, before anyone looked at the
    /// email: an HTTP 401, or an SMTP reply that only a login gets (RFC 4954,
    /// section 6). Any other refusal may be about the email's recipient alone
    /// after all: a 403, as from Amazon SES under a policy that limits
    /// recipients, and a mail server's 530, since some ask for a login only
    /// to send outside their own domains.
    pub fn is_of_the_login(&self) -> bool {
        matches!(self.status, 401 | 534 | 535 | 538)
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
    /// starts ([`Self::start_try`]), unless it is taken back
    /// ([`Self::take_back_try`]). The jobs module times them: the eighth
    /// comes 16 to 32 minutes after the first, so an outage of a quarter of
    /// an hour loses no email, and while a link that works for an hour still
    /// does (ADR 0103).
    pub const MAX_ATTEMPTS: u32 = 8;

    /// How long it waits after its first try fails: see [`Self::wait_after`].
    const FIRST_WAIT: TimeDelta = TimeDelta::milliseconds(7_500);

    /// How long a notification may wait, from when it was made, for a
    /// provider that refuses the sender. Long enough for someone to notice
    /// and fix the setting, but no longer, since its contents may hold a
    /// working link.
    pub const LONGEST_WAIT_FOR_SENDER: TimeDelta = TimeDelta::hours(24);

    /// How soon, and how late, it is due again once the provider has refused
    /// the sender: not before the pause that follows has ended.
    const SOONEST_FOR_SENDER: TimeDelta = SenderRefusal::PAUSE;
    const LATEST_FOR_SENDER: TimeDelta = TimeDelta::minutes(15);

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
            self.give_up(Self::OUT_OF_TRIES);
            return false;
        }
        self.attempts += 1;
        true
    }

    /// Takes back the try that [`start_try`](Self::start_try) counted, once
    /// it is known to have handed nothing to a mail server: it does not
    /// count, and the notification is due again at `due_at`.
    pub fn take_back_try(&mut self, due_at: Timestamp) {
        self.attempts = self.attempts.saturating_sub(1);
        self.next_attempt_at = due_at;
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
    /// [`start_try`](Self::start_try) counted. After a temporary failure it
    /// is due again after a wait that doubles with each try, 7.5 seconds
    /// after the first and 8 minutes after the seventh. After
    /// [`Self::MAX_ATTEMPTS`] tries, or at the first permanent failure, it
    /// is given up on: nothing tries to deliver it again, and its contents
    /// are dropped as after a delivery.
    ///
    /// Once the provider has refused the sender, whose fault that is, the
    /// try does not count. It is due again after as long as it has waited
    /// since it was made, from 1 minute to 15, or given up on if that is
    /// [`Self::LONGEST_WAIT_FOR_SENDER`] or more.
    pub fn record_failure(&mut self, error: &DeliveryError, now: Timestamp) {
        let due_at = match error.kind {
            DeliveryErrorKind::Permanent => None,
            DeliveryErrorKind::Temporary => {
                (self.attempts < Self::MAX_ATTEMPTS).then(|| now + Self::wait_after(self.attempts))
            }
            DeliveryErrorKind::SenderRefused(_) => {
                self.attempts = self.attempts.saturating_sub(1);
                let waited = now - self.created_at;
                self.may_wait_for_sender(now)
                    .then(|| now + waited.clamp(Self::SOONEST_FOR_SENDER, Self::LATEST_FOR_SENDER))
            }
        };
        // A provider may answer with anything, such as a compressed page, and
        // no text in Postgres can hold a NUL.
        let reason = error.reason.replace('\0', "\u{fffd}");
        match due_at {
            Some(due_at) => {
                self.last_error = Some(reason);
                self.next_attempt_at = due_at;
            }
            None => self.give_up(&reason),
        }
    }

    /// Whether it waits at `now`, though its try has
    /// [started](Self::start_try), because the provider has just refused the
    /// sender with another, as `refusal` says.
    ///
    /// One that has waited [`Self::LONGEST_WAIT_FOR_SENDER`] does not: it is
    /// tried once more, and given up on if the provider refuses the sender
    /// then too. Nor does one that has not waited for the sender before,
    /// unless the login itself was refused: any other refusal may have been
    /// about the other's recipient alone, and a stranger who signs up with a
    /// few addresses that the provider refuses would hold up everyone's
    /// email for a day. One that has failed for another reason too, as in an
    /// outage, is taken for one that has not waited: nothing tells them
    /// apart.
    pub fn is_held_by(&self, refusal: SenderRefusal, now: Timestamp) -> bool {
        // It was not sent, and yet no try counts but the one under way.
        let waited_before = self.last_error.is_some() && self.attempts <= 1;
        self.may_wait_for_sender(now) && (waited_before || refusal.is_of_the_login())
    }

    /// Whether it may still wait at `now` for a provider that refuses the
    /// sender.
    fn may_wait_for_sender(&self, now: Timestamp) -> bool {
        now - self.created_at < Self::LONGEST_WAIT_FOR_SENDER
    }

    /// How long a notification waits once `tries` tries have failed: the
    /// least that the jobs module has a job wait between two tries. The job
    /// whose try failed comes back no sooner, so it finds the notification
    /// due, while any other job for it, and the worker of an earlier
    /// release, wait as long. Without it, each would try at once, and use up
    /// the tries within a minute (ADR 0103). 16 minutes at most, however
    /// many tries a project allows.
    fn wait_after(tries: u32) -> TimeDelta {
        Self::FIRST_WAIT * (1 << tries.saturating_sub(1).min(7))
    }

    fn give_up(&mut self, reason: &str) {
        self.status = NotificationStatus::Failed;
        self.last_error = Some(reason.to_owned());
        self.message.forget_contents();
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

    /// Whether, at `now`, it has waited so long for a job to deliver it that
    /// it may have none: it has been due since `due_before` or longer, and
    /// for as long as it had existed when it fell due. A notification made
    /// due again each time a job is queued for it is thus overdue after
    /// twice as long each time: one that waits in a queue that is behind
    /// gets a few more jobs, not one at every look.
    pub fn is_overdue(&self, due_before: Timestamp, now: Timestamp) -> bool {
        self.is_due(due_before)
            && now - self.next_attempt_at >= self.next_attempt_at - self.created_at
    }

    /// Leases a due notification to one worker until `until`, so no other
    /// worker picks it up meanwhile. If the worker dies, it is due again then.
    pub fn lease(&mut self, until: Timestamp) {
        self.next_attempt_at = until;
    }

    /// A time by which it was sent or given up on, `None` while it is
    /// pending: the end of the lease of its last try, since an outcome is
    /// saved only while the lease holds. At most a lease after the outcome.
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

        assert!(!notification.start_try(), "the one after is not sent");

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
    fn a_temporary_failure_is_tried_again_after_a_wait_until_the_last_gives_it_up() {
        let mut notification = notification();
        let error = DeliveryError::temporary("connection refused");
        let mut fail = |at: Timestamp| {
            notification.lease(at + TimeDelta::minutes(1));
            assert!(notification.start_try());
            notification.record_failure(&error, at);
            notification.clone()
        };

        let mut waits = Vec::new();
        for tries in 1..Notification::MAX_ATTEMPTS {
            let at = now() + TimeDelta::minutes(i64::from(tries));
            let failed = fail(at);
            assert_eq!(failed.status(), NotificationStatus::Pending);
            assert_eq!(failed.last_error(), Some("connection refused"));
            assert_eq!(body(&failed), "Hi Ada");
            waits.push((failed.next_attempt_at() - at).num_milliseconds());
        }
        assert_eq!(
            waits,
            [7_500, 15_000, 30_000, 60_000, 120_000, 240_000, 480_000]
        );
        let failed = fail(now() + TimeDelta::hours(1));

        assert_eq!(failed.status(), NotificationStatus::Failed);
        assert_eq!(failed.attempts(), Notification::MAX_ATTEMPTS);
        assert_eq!(failed.last_error(), Some("connection refused"));
        assert_eq!(body(&failed), "", "given up on, it keeps no body");
    }

    #[test]
    fn why_it_failed_holds_nothing_that_the_database_cannot() {
        let answer = "502: \u{1f}\u{8b}\0\0";
        for error in [
            DeliveryError::temporary(answer),
            DeliveryError::permanent(answer),
        ] {
            let mut notification = notification();
            assert!(notification.start_try());

            notification.record_failure(&error, now());

            let kept = "502: \u{1f}\u{8b}\u{fffd}\u{fffd}";
            assert_eq!(notification.last_error(), Some(kept));
        }
    }

    #[test]
    fn the_wait_after_a_failure_stops_growing_at_sixteen_minutes() {
        let wait = |tries| Notification::wait_after(tries).num_seconds();

        assert_eq!((wait(7), wait(8), wait(9)), (480, 960, 960));
        assert_eq!(wait(u32::MAX), 960);
    }

    #[test]
    fn it_is_overdue_after_twice_as_long_each_time_it_is_made_due_again() {
        let mut notification = notification();
        let patience = TimeDelta::minutes(10);
        let mut overdue_at = Vec::new();

        for minute in 0..=100 {
            let at = now() + TimeDelta::minutes(minute);
            if notification.is_overdue(at - patience, at) {
                overdue_at.push(minute);
                // As when a job is queued for it.
                notification.lease(at);
            }
        }

        assert_eq!(overdue_at, [10, 20, 40, 80]);
    }

    #[test]
    fn it_is_not_overdue_while_a_worker_holds_it_nor_once_it_is_settled() {
        let (long_ago, later) = (now(), now() + TimeDelta::hours(1));
        let mut held = notification();
        held.lease(later + TimeDelta::minutes(1));
        assert!(!held.is_overdue(long_ago, later));

        let mut refused = notification();
        assert!(refused.start_try());
        refused.record_failure(&DeliveryError::permanent("no such mailbox"), long_ago);
        assert!(!refused.is_overdue(long_ago, later));
        assert!(notification().is_overdue(long_ago, later));
    }

    #[test]
    fn a_try_taken_back_does_not_count() {
        let mut notification = notification();
        assert!(notification.start_try());
        notification.record_failure(&DeliveryError::temporary("busy"), now());
        let held_until = now() + TimeDelta::minutes(2);
        notification.lease(held_until);
        assert!(notification.start_try());
        let due_at = now() + TimeDelta::minutes(1);

        notification.take_back_try(due_at);

        assert_eq!(notification.status(), NotificationStatus::Pending);
        assert_eq!(notification.attempts(), 1, "the one before still counts");
        assert_eq!(notification.next_attempt_at(), due_at);
        assert_eq!(notification.last_error(), Some("busy"), "of that one");
        assert_eq!(body(&notification), "Hi Ada");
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

    fn refused() -> DeliveryError {
        let refusal = SenderRefusal {
            provider: "SendGrid",
            status: 401,
        };
        DeliveryError::sender_refused(refusal, "SendGrid answered 401: bad key")
    }

    #[test]
    fn a_refused_sender_costs_the_email_no_try_and_nothing_of_what_it_says() {
        let mut notification = notification();
        assert!(notification.start_try());
        notification.record_failure(&DeliveryError::temporary("busy"), now());

        for _ in 0..=Notification::MAX_ATTEMPTS {
            assert!(notification.start_try());
            notification.record_failure(&refused(), now());
        }

        assert_eq!(notification.status(), NotificationStatus::Pending);
        assert_eq!(notification.attempts(), 1, "the one before still counts");
        assert_eq!(
            notification.last_error(),
            Some("SendGrid answered 401: bad key")
        );
        assert_eq!(body(&notification), "Hi Ada", "the next try needs it");
    }

    #[test]
    fn an_email_waits_for_the_sender_as_long_as_it_has_waited_and_for_a_day_at_most() {
        let refused_after = |waited| {
            let mut notification = notification();
            let at = now() + waited;
            let lease = at + TimeDelta::minutes(5);
            notification.lease(lease);
            assert!(notification.start_try());
            notification.record_failure(&refused(), at);
            (notification, at, lease)
        };

        let second = TimeDelta::seconds(1);
        let day = TimeDelta::hours(24);
        for (waited, wait) in [
            // Its clock may be behind the one that made the email.
            (-second, 60),
            (TimeDelta::zero(), 60),
            (TimeDelta::seconds(61), 61),
            (TimeDelta::minutes(8), 480),
            (TimeDelta::minutes(16), 900),
            (day - second, 900),
        ] {
            let (kept, at, _) = refused_after(waited);
            assert_eq!(kept.status(), NotificationStatus::Pending, "{waited}");
            assert_eq!((kept.next_attempt_at() - at).num_seconds(), wait);
        }

        let (given_up, _, lease) = refused_after(day);
        assert_eq!(given_up.status(), NotificationStatus::Failed);
        assert_eq!(body(&given_up), "", "given up on, it keeps no body");
        assert_eq!(given_up.attempts(), 0, "no try of its own failed");
        assert_eq!(
            given_up.last_error(),
            Some("SendGrid answered 401: bad key")
        );
        assert_eq!(given_up.settled_by(), Some(lease));
    }

    #[test]
    fn a_refusal_of_another_email_holds_one_that_waited_before_and_others_only_if_of_the_login() {
        let started = |mut notification: Notification| {
            assert!(notification.start_try());
            notification
        };
        let failed_with = |error, mut notification: Notification| {
            notification.record_failure(&error, now());
            started(notification)
        };
        let new = started(notification());
        let waited_before = failed_with(refused(), new.clone());
        let failed_before = failed_with(DeliveryError::temporary("timed out"), new.clone());
        let failed_and_waited = failed_with(refused(), failed_before.clone());
        let others = [new, failed_before, failed_and_waited];
        let day = now() + TimeDelta::hours(24);
        let before = day - TimeDelta::seconds(1);

        // An API's of the key, and an SMTP server's of the login. Then those
        // that may be about the other's recipient: an API's, an SMTP
        // server's, and one that only a project's own sender reports.
        let of_the_login = [401, 534, 535, 538].map(|status| (status, true));
        let perhaps_of_its_recipient = [403, 523, 524, 525, 530, 402].map(|status| (status, false));
        for (status, holds_others) in of_the_login.into_iter().chain(perhaps_of_its_recipient) {
            let refusal = SenderRefusal {
                provider: "SendGrid",
                status,
            };
            for at in [now(), before] {
                assert!(waited_before.is_held_by(refusal, at), "{status} {at}");
                for other in &others {
                    let held = other.is_held_by(refusal, at);
                    assert_eq!(held, holds_others, "{status} {at}: {other:?}");
                }
            }
            for old in others.iter().chain([&waited_before]) {
                assert!(!old.is_held_by(refusal, day), "{status}: its last try");
            }
        }
    }

    #[test]
    fn a_refusal_of_the_sender_names_the_provider_and_the_status_alone() {
        let DeliveryErrorKind::SenderRefused(refusal) = refused().kind else {
            panic!("the sender was refused");
        };

        assert_eq!(refusal.to_string(), "SendGrid refuses the sender (401)");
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
