//! What only the Postgres outbox can show: the columns it stores, and rows
//! that it did not write itself. Ignored by default, like the contract's
//! Postgres run.

use kernel::{TimeDelta, Timestamp};
use notifications_domain::{
    DeliveryError, Email, EmailAddress, Message, Notification, NotificationRepository, Subject,
};
use notifications_infrastructure::PgNotificationRepository;
use platform::database::PgTimestamp;
use sqlx::PgPool;
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    fn email(to: &str, body: &str) -> Notification {
        let email = Email::new(
            EmailAddress::parse(to).expect("valid address"),
            Subject::parse("Reset your password").expect("valid subject"),
            body,
        );
        Notification::new(Message::Email(email), Timestamp::now())
    }

    async fn stored_body(pool: &PgPool, notification: &Notification) -> String {
        sqlx::query_scalar("SELECT body FROM notifications.notifications WHERE id = $1")
            .bind(notification.id().as_uuid())
            .fetch_one(pool)
            .await
            .expect("read the body")
    }

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_body_is_kept_only_until_the_email_is_sent_or_given_up(pool: PgPool) {
        let outbox = PgNotificationRepository::new(pool.clone());
        let sent = email(
            "ada@example.com",
            "https://example.com/reset?token=secret-1",
        );
        let refused = email(
            "bob@example.com",
            "https://example.com/reset?token=secret-2",
        );
        let retried = email("cy@example.com", "https://example.com/reset?token=secret-3");
        let out_of_tries = email("dee@example.com", "https://example.com/reset?token=secret");
        for notification in [&sent, &refused, &retried, &out_of_tries] {
            outbox.insert(notification).await.expect("insert");
        }
        let now = Timestamp::now();
        let lease = now + TimeDelta::minutes(5);

        for mut claimed in outbox.claim_due(now, lease, 10).await.expect("claim") {
            if claimed.id() == sent.id() {
                claimed.record_delivery(now);
            } else if claimed.id() == refused.id() {
                claimed.record_failure(&DeliveryError::permanent("no such mailbox"), now);
            } else if claimed.id() == out_of_tries.id() {
                // Claimed again after its last try, which never ended.
                for _ in 0..Notification::MAX_ATTEMPTS {
                    assert!(claimed.start_try());
                }
                assert!(!claimed.start_try());
            } else {
                claimed.record_failure(&DeliveryError::temporary("busy"), now);
            }
            assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        }

        assert_eq!(
            stored_body(&pool, &sent).await,
            "",
            "a sent email's link is gone"
        );
        assert_eq!(
            stored_body(&pool, &refused).await,
            "",
            "so is one given up on"
        );
        assert_eq!(
            stored_body(&pool, &out_of_tries).await,
            "",
            "and one out of tries"
        );
        assert_eq!(
            stored_body(&pool, &retried).await,
            "https://example.com/reset?token=secret-3",
            "an email still to be retried keeps its body"
        );
    }

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_unreadable_row_is_set_aside_and_the_rest_are_claimed(pool: PgPool) {
        let outbox = PgNotificationRepository::new(pool.clone());
        let good = email("ada@example.com", "Hi Ada");
        outbox.insert(&good).await.expect("insert");
        // Due by the test's clock, which the claim uses. The database's own
        // clock may run ahead of it, as Docker Desktop's can by milliseconds:
        // a row due at its now() would not be due yet.
        let now = Timestamp::now();
        // Written by hand, as a later build or an edit could: no address in it.
        let broken = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO notifications.notifications \
         (id, channel, recipient, subject, body, status, attempts, created_at, next_attempt_at) \
         VALUES ($1, 'email', 'not an address', 'Hello', 'Hi', 'pending', 0, $2, $2)",
        )
        .bind(broken)
        .bind(PgTimestamp::from(now))
        .execute(&pool)
        .await
        .expect("insert a broken row");

        let claimed = outbox
            .claim_due(now, now + TimeDelta::minutes(5), 10)
            .await
            .expect("the batch is claimed despite the broken row");

        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id(), good.id());
        let (status, last_error): (String, Option<String>) = sqlx::query_as(
            "SELECT status, last_error FROM notifications.notifications WHERE id = $1",
        )
        .bind(broken)
        .fetch_one(&pool)
        .await
        .expect("read the broken row");
        assert_eq!(status, "failed");
        assert_eq!(last_error.as_deref(), Some("unreadable: invalid recipient"));
    }

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_subject_that_an_earlier_release_stored_is_still_sent(pool: PgPool) {
        let outbox = PgNotificationRepository::new(pool.clone());
        let now = Timestamp::now();
        // Earlier releases accepted U+2028 and U+2029 inside a subject.
        let queued = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO notifications.notifications \
         (id, channel, recipient, subject, body, status, attempts, created_at, next_attempt_at) \
         VALUES ($1, 'email', 'ada@example.com', $2, 'Hi Ada', 'pending', 0, $3, $3)",
        )
        .bind(queued)
        .bind("Welcome\u{2028}to Bento")
        .bind(PgTimestamp::from(now))
        .execute(&pool)
        .await
        .expect("insert a row as an earlier release could");

        let claimed = outbox
            .claim_due(now, now + TimeDelta::minutes(5), 10)
            .await
            .expect("claim");

        assert_eq!(claimed.len(), 1, "claimed, not set aside");
        assert_eq!(claimed[0].id().as_uuid(), queued);
        let Message::Email(email) = claimed[0].message();
        assert_eq!(email.subject().as_str(), "Welcome to Bento");
    }
}
