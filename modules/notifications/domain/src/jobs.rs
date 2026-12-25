//! The jobs the notifications module queues (`kernel::Jobs`), and runs with
//! its handler in `notifications-application`. See `kernel::JobKind`.

use kernel::JobKind;

use crate::Notification;

/// Sends one email of the outbox (ADR 0103). Its payload names the
/// notification, and nothing else: the address and the body stay in the
/// outbox, which says whether the email still has to be sent. It is tried
/// as often as a notification may be, 8 times rather than 10. The waits
/// between the tries, 15 seconds up to 16 minutes, take 16 to 32 minutes in
/// all, so that the last comes while the link in a password reset email,
/// which works for an hour, still does.
pub const SEND_EMAIL: JobKind =
    JobKind::new("notifications:SendEmail").with_max_attempts(Notification::MAX_ATTEMPTS);

/// Every kind of job the module runs, for `framework` to collect.
pub const JOBS: &[JobKind] = &[SEND_EMAIL];
