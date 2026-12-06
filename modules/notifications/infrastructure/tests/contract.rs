//! The contract of [`NotificationRepository`], the outbox, run against both
//! adapters: the in-memory one, and `PgNotificationRepository` against a
//! real database (ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`).

use chrono::{DateTime, TimeDelta, Utc};
use kernel::{Clock, SystemClock};
use notifications_domain::{
    DeliveryError, Email, EmailAddress, Message, Notification, NotificationRepository,
    NotificationStatus, Subject,
};
use notifications_infrastructure::{InMemoryNotificationRepository, PgNotificationRepository};
use platform::testing::with_read_only_reader;
use sqlx::PgPool;

kernel::contract_tests! {
    checks: [
        claims_due_notifications_once_and_saves_outcomes,
        a_failed_attempt_is_retried_after_the_back_off,
        claims_the_longest_waiting_first_up_to_the_limit,
        does_not_claim_what_is_not_due,
        rejects_stale_results,
        rejects_results_saved_after_the_lease,
        deletes_every_email_addressed_to_someone,
        erasure_waits_for_a_send_and_invalidates_the_claim,
    ];

    #[tokio::test]
    in_memory() => InMemoryNotificationRepository::default();

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => PgNotificationRepository::new(with_read_only_reader(pool));
}

fn email_at(to: &str, at: DateTime<Utc>) -> Notification {
    let email = Email::new(
        EmailAddress::parse(to).expect("valid address"),
        Subject::parse("Hello").expect("valid subject"),
        "Hi there",
    );
    Notification::new(Message::Email(email), at)
}

fn email_to(to: &str) -> Notification {
    email_at(to, SystemClock.now())
}

async fn claims_due_notifications_once_and_saves_outcomes(outbox: &dyn NotificationRepository) {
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

async fn a_failed_attempt_is_retried_after_the_back_off(outbox: &dyn NotificationRepository) {
    outbox
        .insert(&email_to("ada@example.com"))
        .await
        .expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    let mut claimed = outbox.claim_due(now, lease, 10).await.expect("claim");

    let mut attempt = claimed.remove(0);
    attempt.record_failure(&DeliveryError::temporary("timeout"), now);
    assert!(outbox.update(&attempt, lease, now).await.expect("update"));

    let retry = outbox
        .claim_due(attempt.next_attempt_at(), now + TimeDelta::minutes(10), 10)
        .await
        .expect("claim retry");
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].status(), NotificationStatus::Pending);
    assert_eq!(retry[0].attempts(), 1);
    assert_eq!(retry[0].last_error(), Some("timeout"));
}

async fn claims_the_longest_waiting_first_up_to_the_limit(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    let recent = email_at("recent@example.com", now);
    let oldest = email_at("oldest@example.com", now - TimeDelta::hours(2));
    let older = email_at("older@example.com", now - TimeDelta::hours(1));
    for notification in [&recent, &oldest, &older] {
        outbox.insert(notification).await.expect("insert");
    }
    let lease = now + TimeDelta::minutes(5);

    let first = outbox.claim_due(now, lease, 2).await.expect("claim");
    let rest = outbox
        .claim_due(now, lease, 2)
        .await
        .expect("claim the rest");

    let ids = |claimed: &[Notification]| claimed.iter().map(Notification::id).collect::<Vec<_>>();
    assert_eq!(ids(&first), [oldest.id(), older.id()]);
    assert_eq!(ids(&rest), [recent.id()]);
}

async fn does_not_claim_what_is_not_due(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    outbox
        .insert(&email_at("later@example.com", now + TimeDelta::hours(1)))
        .await
        .expect("insert");

    let claimed = outbox
        .claim_due(now, now + TimeDelta::minutes(5), 10)
        .await
        .expect("claim");

    assert!(claimed.is_empty());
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

async fn erasure_waits_for_a_send_and_invalidates_the_claim(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    let owner = uuid::Uuid::now_v7();
    let old = email_at("previous@example.com", now).for_account(Some(owner));
    let new = email_at("ada@example.com", now).for_account(Some(uuid::Uuid::now_v7()));
    for email in [&old, &new] {
        outbox.insert(email).await.expect("insert");
    }
    let rows = outbox
        .claim_due(now, now + TimeDelta::minutes(5), 2)
        .await
        .expect("claim");
    let claim = rows.iter().find(|n| n.id() == old.id()).expect("old claim");
    let sending = outbox
        .admit_delivery(claim)
        .await
        .expect("check claim")
        .expect("claimed");
    // The old account's request queued late; the timestamp alone would miss it.
    let mut erase =
        Box::pin(outbox.delete_addressed_to(owner, "ada@example.com", now - TimeDelta::minutes(1)));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut erase)
            .await
            .is_err()
    );
    drop(sending);
    assert_eq!(erase.await.expect("erase"), 1);
    assert!(
        outbox
            .admit_delivery(claim)
            .await
            .expect("recheck")
            .is_none()
    );
    let kept = rows.iter().find(|n| n.id() == new.id()).expect("new claim");
    assert!(
        outbox
            .admit_delivery(kept)
            .await
            .expect("recheck")
            .is_some()
    );
}

async fn deletes_every_email_addressed_to_someone(outbox: &dyn NotificationRepository) {
    let deleted_at = SystemClock.now();
    let pending = email_at("ada@example.com", deleted_at - TimeDelta::minutes(2));
    let sent = email_at("Ada@Example.com", deleted_at - TimeDelta::minutes(1));
    let bobs = email_at("bob@example.com", deleted_at - TimeDelta::minutes(1));
    let new_adas = email_at("ada@example.com", deleted_at + TimeDelta::seconds(1));
    for notification in [&pending, &sent, &bobs, &new_adas] {
        outbox.insert(notification).await.expect("insert");
    }
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    for mut claimed in outbox.claim_due(now, lease, 10).await.expect("claim") {
        if claimed.id() == sent.id() {
            claimed.record_delivery(now);
            assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        }
    }

    assert_eq!(
        outbox
            .delete_addressed_to(uuid::Uuid::nil(), "ada@example.com", deleted_at)
            .await
            .expect("delete"),
        2,
        "sent or not, in any letter case, until she was deleted"
    );
    assert_eq!(
        outbox
            .delete_addressed_to(uuid::Uuid::nil(), "ada@example.com", deleted_at)
            .await
            .expect("delete again"),
        0
    );

    let after = lease + TimeDelta::minutes(1);
    let mut left: Vec<_> = outbox
        .claim_due(after, after + TimeDelta::minutes(5), 10)
        .await
        .expect("claim")
        .iter()
        .map(Notification::id)
        .collect();
    left.sort();
    let mut kept = vec![bobs.id(), new_adas.id()];
    kept.sort();
    assert_eq!(left, kept, "bob's, and the new account's with her address");
}
