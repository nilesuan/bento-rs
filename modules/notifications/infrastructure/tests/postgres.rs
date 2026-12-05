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
    assert!(outbox.update(&delivered, lease, now).await.expect("update"));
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
    assert!(
        outbox
            .update(&attempt, now + TimeDelta::minutes(5), now)
            .await
            .expect("update")
    );

    let retry = outbox
        .claim_due(attempt.next_attempt_at(), now + TimeDelta::minutes(10), 10)
        .await
        .expect("claim retry");
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].status(), NotificationStatus::Pending);
    assert_eq!(retry[0].attempts(), 1);
    assert_eq!(retry[0].last_error(), Some("timeout"));
}

async fn rejects_stale_results(outbox: &dyn NotificationRepository) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("queue email");
    let now = SystemClock.now();
    let first = now + TimeDelta::seconds(5);
    let second = first + TimeDelta::seconds(5);
    let mut stale = outbox
        .claim_due(now, first, 1)
        .await
        .expect("claim first lease")
        .remove(0);
    stale.record_delivery(first);
    assert!(
        !outbox
            .update(&stale, first, first + TimeDelta::microseconds(1))
            .await
            .expect("reject an expired lease even without a reclaim")
    );
    let mut current = outbox
        .claim_due(first, second, 1)
        .await
        .expect("claim second lease")
        .remove(0);
    assert!(
        !outbox
            .update(&stale, first, now)
            .await
            .expect("reject stale result")
    );
    current.record_failure(&DeliveryError::temporary("timeout"), first);
    assert!(
        outbox
            .update(&current, second, first)
            .await
            .expect("save current result")
    );
}

/// A worker that read the time before its lease ended, and saves after it
/// did, is refused by the store's own clock.
async fn rejects_results_saved_after_the_lease(outbox: &dyn NotificationRepository) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("queue email");
    let now = SystemClock.now();
    let lease = now + TimeDelta::milliseconds(50);
    let mut claimed = outbox
        .claim_due(now, lease, 1)
        .await
        .expect("claim")
        .remove(0);
    claimed.record_delivery(now);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !outbox
            .update(&claimed, lease, now)
            .await
            .expect("reject a save after the lease")
    );
}

#[tokio::test]
async fn memory_rejects_results_saved_after_the_lease() {
    rejects_results_saved_after_the_lease(
        &notifications_infrastructure::InMemoryNotificationRepository::default(),
    )
    .await;
}

#[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn postgres_rejects_results_saved_after_the_lease(pool: PgPool) {
    rejects_results_saved_after_the_lease(&PgNotificationRepository::new(pool)).await;
}

#[tokio::test]
async fn memory_rejects_stale_results() {
    rejects_stale_results(&notifications_infrastructure::InMemoryNotificationRepository::default())
        .await;
}

#[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
#[ignore = "needs DATABASE_URL; run with --include-ignored"]
async fn postgres_rejects_stale_results(pool: PgPool) {
    rejects_stale_results(&PgNotificationRepository::new(pool)).await;
}
