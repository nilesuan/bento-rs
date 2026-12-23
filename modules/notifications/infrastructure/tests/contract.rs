//! The contract of [`NotificationRepository`], the outbox, run against both
//! adapters: the in-memory one, and `PgNotificationRepository` against a
//! real database (ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`).

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use kernel::{Clock, SystemClock, TimeDelta, Timestamp};
use notifications_domain::{
    DeliveryError, Email, EmailAddress, Message, Notification, NotificationRepository,
    NotificationStatus, Subject,
};
use notifications_infrastructure::{InMemoryNotificationRepository, PgNotificationRepository};
use platform::testing::with_read_only_reader;
use sqlx::PgPool;
use uuid::Uuid;

kernel::contract_tests! {
    checks: [
        claims_due_notifications_once_and_saves_outcomes,
        a_failed_attempt_is_retried_after_the_back_off,
        a_try_counted_with_no_outcome_is_claimed_again_with_its_count,
        claims_the_longest_waiting_first_up_to_the_limit,
        does_not_claim_what_is_not_due,
        rejects_stale_results,
        rejects_results_saved_after_the_lease,
        deletes_every_email_addressed_to_someone,
        holds_a_claim_through_each_send,
        one_given_back_is_due_at_once_with_no_try_counted,
        deletes_what_was_settled_first_and_nothing_pending,
    ];

    #[tokio::test]
    in_memory() => InMemoryNotificationRepository::default();

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => PgNotificationRepository::new(with_read_only_reader(pool));
}

fn email_at(to: &str, at: Timestamp) -> Notification {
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

/// A worker told to stop gives back what it claimed and did not try: its
/// lease ends then, and the notification is claimed again before the lease
/// would have run out, as it was.
async fn one_given_back_is_due_at_once_with_no_try_counted(outbox: &dyn NotificationRepository) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    let mut claimed = outbox.claim_due(now, lease, 10).await.expect("claim");

    let mut given_back = claimed.remove(0);
    let back = SystemClock.now();
    given_back.lease(back);
    assert!(
        outbox
            .update(&given_back, lease, back)
            .await
            .expect("update")
    );

    let again = outbox
        .claim_due(SystemClock.now(), now + TimeDelta::minutes(10), 10)
        .await
        .expect("claim again");
    assert_eq!(again.len(), 1, "due before its lease would have run out");
    assert_eq!(again[0].status(), NotificationStatus::Pending);
    assert_eq!(again[0].attempts(), 0);
    assert_eq!(again[0].message(), notification.message());
}

/// A worker's try: counted and saved, held through its send, then its
/// outcome saved, all under one claim.
async fn a_failed_attempt_is_retried_after_the_back_off(outbox: &dyn NotificationRepository) {
    outbox
        .insert(&email_to("ada@example.com"))
        .await
        .expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    let mut claimed = outbox.claim_due(now, lease, 10).await.expect("claim");

    let mut attempt = claimed.remove(0);
    assert!(attempt.start_try());
    assert!(
        outbox
            .update(&attempt, lease, now)
            .await
            .expect("count the try")
    );
    let sending = outbox
        .hold_claimed(attempt.id(), lease, now)
        .await
        .expect("hold")
        .expect("still claimed once its try is counted");
    drop(sending);
    attempt.record_failure(&DeliveryError::temporary("timeout"), now);
    assert!(
        outbox
            .update(&attempt, lease, now)
            .await
            .expect("save the outcome")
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

/// A try whose outcome is never saved, as when its worker stops mid-send,
/// leaves the notification claimed until its lease runs out, and then due,
/// with that try counted.
async fn a_try_counted_with_no_outcome_is_claimed_again_with_its_count(
    outbox: &dyn NotificationRepository,
) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    let mut claimed = outbox
        .claim_due(now, lease, 10)
        .await
        .expect("claim")
        .remove(0);

    assert!(claimed.start_try());
    assert!(
        outbox
            .update(&claimed, lease, now)
            .await
            .expect("count the try")
    );

    assert!(
        outbox
            .claim_due(now, lease, 10)
            .await
            .expect("claim again")
            .is_empty(),
        "still claimed until its lease runs out"
    );
    let again = outbox
        .claim_due(lease, lease + TimeDelta::minutes(5), 10)
        .await
        .expect("claim after the lease");
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].status(), NotificationStatus::Pending);
    assert_eq!(again[0].attempts(), 1, "the try counts");
    assert_eq!(
        again[0].message(),
        notification.message(),
        "with its body, to be sent again"
    );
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

async fn holds_a_claim_through_each_send(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    let (ada, new_ada) = (Uuid::now_v7(), Uuid::now_v7());
    let hers = email_at("ada@example.com", now).for_account(Some(ada));
    let new_accounts = email_at("ada@example.com", now).for_account(Some(new_ada));
    for email in [&hers, &new_accounts] {
        outbox.insert(email).await.expect("insert");
    }
    let lease = now + TimeDelta::minutes(5);
    let claimed = outbox.claim_due(now, lease, 10).await.expect("claim");
    assert!(
        claimed
            .iter()
            .any(|email| email.id() == hers.id() && email.account_id() == Some(ada)),
        "the account it is about is kept"
    );
    // A worker sends each, holding it until the send has ended.
    let sending_hers = outbox
        .hold_claimed(hers.id(), lease, now)
        .await
        .expect("hold")
        .expect("hers may be sent");
    let sending_theirs = outbox
        .hold_claimed(new_accounts.id(), lease, now)
        .await
        .expect("hold")
        .expect("the new account's may be sent");

    // Hers, though queued after the cutoff: by a request that was still
    // running when her account went. The erasure waits for her send, and
    // for nothing else.
    let mut erasing = std::pin::pin!(outbox.delete_addressed_to(
        ada,
        "ada@example.com",
        now - TimeDelta::minutes(1)
    ));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut erasing)
            .await
            .is_err(),
        "the erasure waits while her email is being sent"
    );
    drop(sending_hers);
    let erased = tokio::time::timeout(std::time::Duration::from_secs(5), erasing)
        .await
        .expect("once her send has ended, the erasure does not wait for the new account's")
        .expect("erase");
    drop(sending_theirs);

    assert_eq!(erased, 1, "only hers, claimed as it is");
    assert!(
        outbox
            .hold_claimed(hers.id(), lease, now)
            .await
            .expect("hold")
            .is_none(),
        "deleted, so no worker starts to send it"
    );
    assert!(
        outbox
            .hold_claimed(new_accounts.id(), lease, now)
            .await
            .expect("hold")
            .is_some(),
        "the new account's, with her address, is still there"
    );
    assert!(
        outbox
            .hold_claimed(new_accounts.id(), lease + TimeDelta::seconds(1), now)
            .await
            .expect("hold")
            .is_none(),
        "not under another claim"
    );
    assert!(
        outbox
            .hold_claimed(new_accounts.id(), lease, lease)
            .await
            .expect("hold")
            .is_none(),
        "nor once the lease has run out"
    );

    // Saving the outcome of a send is a write too: it waits for the send.
    let sending = outbox
        .hold_claimed(new_accounts.id(), lease, now)
        .await
        .expect("hold")
        .expect("still claimed");
    let mut sent = claimed
        .into_iter()
        .find(|email| email.id() == new_accounts.id())
        .expect("claimed");
    sent.record_delivery(now);
    let mut saving = std::pin::pin!(outbox.update(&sent, lease, now));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut saving)
            .await
            .is_err(),
        "its outcome waits until the send has ended"
    );
    drop(sending);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), saving)
            .await
            .expect("then it is saved")
            .expect("update")
    );
}

async fn deletes_every_email_addressed_to_someone(outbox: &dyn NotificationRepository) {
    let until = SystemClock.now();
    let (ada, bob, new_ada) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    // To her address, about no account, until the cutoff, sent or not.
    let pending = email_at("ada@example.com", until - TimeDelta::minutes(2));
    let sent = email_at("Ada@Example.com", until - TimeDelta::minutes(1));
    // About her account: after the cutoff, and to an address it had before.
    let late = email_at("ada@example.com", until + TimeDelta::seconds(1)).for_account(Some(ada));
    let old_address =
        email_at("ada@old.example.com", until - TimeDelta::minutes(1)).for_account(Some(ada));
    // Not hers: Bob's, the new account's with her address, and one to her
    // address about no account, after the cutoff.
    let bobs = email_at("bob@example.com", until - TimeDelta::minutes(1)).for_account(Some(bob));
    let new_adas =
        email_at("ada@example.com", until - TimeDelta::minutes(1)).for_account(Some(new_ada));
    let later = email_at("ada@example.com", until + TimeDelta::seconds(1));
    for notification in [
        &pending,
        &sent,
        &late,
        &old_address,
        &bobs,
        &new_adas,
        &later,
    ] {
        outbox.insert(notification).await.expect("insert");
    }
    let now = SystemClock.now() + TimeDelta::seconds(1);
    let lease = now + TimeDelta::minutes(5);
    for mut claimed in outbox.claim_due(now, lease, 10).await.expect("claim") {
        if claimed.id() == sent.id() {
            claimed.record_delivery(now);
            assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        }
    }

    assert_eq!(
        outbox
            .delete_addressed_to(ada, "ada@example.com", until)
            .await
            .expect("delete"),
        4,
        "hers: about her account, and to her address alone until the cutoff"
    );
    assert_eq!(
        outbox
            .delete_addressed_to(ada, "ada@example.com", until)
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
        .map(|notification| (notification.id(), notification.account_id()))
        .collect();
    left.sort();
    let mut kept = vec![
        (bobs.id(), Some(bob)),
        (new_adas.id(), Some(new_ada)),
        (later.id(), None),
    ];
    kept.sort();
    assert_eq!(left, kept, "the account each is about is kept too");
}

/// Sent and failed notifications are deleted once settled before the time
/// given, a batch at a time; pending ones never are.
async fn deletes_what_was_settled_first_and_nothing_pending(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    // An outcome is saved only while its lease holds, by the store's clock
    // too: the leases end in the real future.
    let (first_lease, second_lease) = (now + TimeDelta::minutes(5), now + TimeDelta::minutes(6));
    let settle = |mut notification: Notification, lease| async move {
        let Message::Email(email) = notification.message().clone();
        match email.to().as_str() {
            "sent@example.com" => notification.record_delivery(now),
            "failed@example.com" => {
                notification.record_failure(&DeliveryError::permanent("no such mailbox"), now);
            }
            "busy@example.com" => {
                notification.record_failure(&DeliveryError::temporary("busy"), now);
            }
            // Still held by its worker.
            _ => return,
        }
        assert!(
            outbox
                .update(&notification, lease, now)
                .await
                .expect("update")
        );
    };

    outbox
        .insert(&email_at("sent@example.com", now))
        .await
        .expect("insert");
    for claimed in outbox.claim_due(now, first_lease, 10).await.expect("claim") {
        settle(claimed, first_lease).await;
    }
    for to in ["failed@example.com", "busy@example.com", "held@example.com"] {
        outbox.insert(&email_at(to, now)).await.expect("insert");
    }
    for claimed in outbox
        .claim_due(now, second_lease, 10)
        .await
        .expect("claim")
    {
        settle(claimed, second_lease).await;
    }

    let delete = |before, limit| outbox.delete_settled(before, limit);
    assert_eq!(
        delete(first_lease, 10).await.expect("delete"),
        0,
        "settled by the end of its lease, not before"
    );
    let after_both = second_lease + TimeDelta::seconds(1);
    assert_eq!(delete(after_both, 1).await.expect("delete"), 1);
    assert_eq!(
        delete(second_lease, 10).await.expect("delete"),
        0,
        "the one settled first went first"
    );
    assert_eq!(delete(after_both, 10).await.expect("delete"), 1);
    let much_later = second_lease + TimeDelta::days(365);
    assert_eq!(
        delete(much_later, 10).await.expect("delete"),
        0,
        "never a pending one"
    );

    let pending = outbox
        .claim_due(much_later, much_later + TimeDelta::minutes(5), 10)
        .await
        .expect("claim");
    let mut recipients: Vec<String> = pending
        .iter()
        .map(|notification| {
            let Message::Email(email) = notification.message();
            email.to().as_str().to_owned()
        })
        .collect();
    recipients.sort();
    assert_eq!(recipients, ["busy@example.com", "held@example.com"]);
}
