//! `PgNotificationRepository` against a real database. Ignored by default;
//! see `modules/users/infrastructure/tests/postgres.rs` for how to run them.

use chrono::TimeDelta;
use kernel::{Clock, SystemClock};
use notifications_domain::{
    DeliveryError, Email, EmailAddress, Message, Notification, NotificationRepository,
    NotificationStatus, Subject,
};
use notifications_infrastructure::PgNotificationRepository;
use sqlx::PgPool;

fn email_to(to: &str) -> Notification {
    let email = Email::new(
        EmailAddress::parse(to).expect("valid address"),
        Subject::parse("Hello").expect("valid subject"),
        "Hi there",
    );
    Notification::new(Message::Email(email), SystemClock.now())
}

#[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn claims_due_notifications_once_and_saves_outcomes(pool: PgPool) {
    let outbox = PgNotificationRepository::new(pool);
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);

    let mut claimed = outbox.claim_due(now, lease, 10).await.expect("claim");
    let again = outbox.claim_due(now, lease, 10).await.expect("claim again");

    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].message(), notification.message());
    assert_eq!(claimed[0].next_attempt_at(), lease);
    assert!(
        again.is_empty(),
        "a leased notification is not claimed twice"
    );

    let mut delivered = claimed.remove(0);
    delivered.record_delivery(now);
    outbox.update(&delivered).await.expect("update");
    let later = outbox
        .claim_due(lease + TimeDelta::minutes(1), lease, 10)
        .await
        .expect("claim later");
    assert!(
        later.is_empty(),
        "a sent notification is never claimed again"
    );
}

#[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn a_failed_attempt_is_retried_after_the_back_off(pool: PgPool) {
    let outbox = PgNotificationRepository::new(pool);
    outbox
        .insert(&email_to("ada@example.com"))
        .await
        .expect("insert");
    let now = SystemClock.now();
    let mut claimed = outbox
        .claim_due(now, now + TimeDelta::minutes(5), 10)
        .await
        .expect("claim");

    let mut attempt = claimed.remove(0);
    attempt.record_failure(&DeliveryError::temporary("timeout"), now);
    outbox.update(&attempt).await.expect("update");

    let retry = outbox
        .claim_due(attempt.next_attempt_at(), now + TimeDelta::minutes(10), 10)
        .await
        .expect("claim retry");
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].status(), NotificationStatus::Pending);
    assert_eq!(retry[0].attempts(), 1);
    assert_eq!(retry[0].last_error(), Some("timeout"));
}
