//! The contract of [`NotificationRepository`], the outbox, run against both
//! adapters: the in-memory one, and `PgNotificationRepository` against a
//! real database (ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`).

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::time::Duration;

use kernel::{Clock, ErrorKind, SystemClock, TimeDelta, Timestamp};
use notifications_domain::{
    Backlog, Claim, DeliveryError, Email, EmailAddress, EmailRecord, Message, Notification,
    NotificationId, NotificationRepository, NotificationStatus, Subject, WhichEmails,
};
use notifications_infrastructure::{
    ENCRYPTED, InMemoryNotificationRepository, PgNotificationRepository,
};
use platform::{
    config::EncryptionMode,
    testing::{module_keys, with_read_only_reader},
};
use sqlx::PgPool;
use uuid::Uuid;

kernel::contract_tests! {
    checks: [
        claims_a_due_notification_once_and_saves_its_outcome,
        a_failed_try_leaves_the_notification_due_after_a_wait_with_its_count,
        a_try_counted_with_no_outcome_is_claimed_again_with_its_count,
        a_try_taken_back_leaves_the_notification_due_with_the_count_it_had,
        says_when_a_notification_that_is_not_due_will_be,
        finds_nothing_to_send_once_it_is_deleted,
        finds_the_longest_overdue_first_up_to_the_limit_and_each_once,
        finds_what_was_given_back_again_unless_it_has_changed,
        rejects_stale_results,
        rejects_results_saved_after_the_lease,
        deletes_every_email_addressed_to_someone,
        holds_a_claim_through_each_send,
        holds_no_claim_that_a_send_could_outlive,
        a_send_that_outlives_its_claim_keeps_other_workers_away,
        deletes_what_was_settled_first_and_nothing_pending,
        the_backlog_is_the_emails_that_are_pending,
        an_email_from_a_clock_that_is_ahead_has_waited_for_no_time,
        shows_the_latest_to_an_address_and_those_that_failed,
    ];

    #[tokio::test]
    in_memory() => InMemoryNotificationRepository::default();

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    postgres(pool: PgPool) => postgres_outbox(pool, EncryptionMode::On).await;
}

/// The outbox in `pool`'s database, with `APP_ENCRYPTION` set to `mode`.
async fn postgres_outbox(pool: PgPool, mode: EncryptionMode) -> PgNotificationRepository {
    let keys = module_keys(&pool, "notifications", ENCRYPTED, mode).await;
    PgNotificationRepository::new(with_read_only_reader(pool), keys)
}

/// What becomes of what an email holds, with `APP_ENCRYPTION` set to `both`:
/// it is stored encrypted and readable.
mod both {
    use super::*;

    kernel::contract_tests! {
        checks: [
            claims_a_due_notification_once_and_saves_its_outcome,
            a_failed_try_leaves_the_notification_due_after_a_wait_with_its_count,
            a_try_counted_with_no_outcome_is_claimed_again_with_its_count,
            deletes_every_email_addressed_to_someone,
            shows_the_latest_to_an_address_and_those_that_failed,
        ];

        #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_outbox(pool, EncryptionMode::Both).await;
    }
}

/// As [`both`], with `APP_ENCRYPTION` set to `off`: it is stored readable.
mod off {
    use super::*;

    kernel::contract_tests! {
        checks: [
            claims_a_due_notification_once_and_saves_its_outcome,
            a_failed_try_leaves_the_notification_due_after_a_wait_with_its_count,
            a_try_counted_with_no_outcome_is_claimed_again_with_its_count,
            deletes_every_email_addressed_to_someone,
            shows_the_latest_to_an_address_and_those_that_failed,
        ];

        #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_outbox(pool, EncryptionMode::Off).await;
    }
}

/// What a send takes, where that is not what a check is about.
const NO_TIME: TimeDelta = TimeDelta::zero();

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

/// Claims the notification `id`, which must be due at `now`.
async fn claim(
    outbox: &dyn NotificationRepository,
    id: NotificationId,
    now: Timestamp,
    lease: Timestamp,
) -> Notification {
    match outbox.claim(id, now, lease).await.expect("claim") {
        Claim::Due(notification) => notification,
        other => panic!("not due: {other:?}"),
    }
}

async fn claims_a_due_notification_once_and_saves_its_outcome(outbox: &dyn NotificationRepository) {
    let (notification, other) = (email_to("ada@example.com"), email_to("bob@example.com"));
    for email in [&notification, &other] {
        outbox.insert(email).await.expect("insert");
    }
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);

    let mut claimed = claim(outbox, notification.id(), now, lease).await;
    let again = outbox
        .claim(notification.id(), now, lease + TimeDelta::minutes(1))
        .await
        .expect("claim again");

    assert_eq!(claimed.id(), notification.id());
    assert_eq!(claimed.message(), notification.message());
    assert_eq!(claimed.next_attempt_at(), lease);
    assert_eq!(
        again,
        Claim::NotBefore(lease),
        "one worker at a time holds it, and the others know until when"
    );
    let mut refused = claim(outbox, other.id(), now, lease).await;

    claimed.record_delivery(now);
    refused.record_failure(&DeliveryError::permanent("no such mailbox"), now);
    let later = lease + TimeDelta::minutes(1);
    for (settled, found) in [(&claimed, Claim::Settled), (&refused, Claim::GivenUp)] {
        assert!(outbox.update(settled, lease, now).await.expect("update"));
        assert_eq!(
            outbox
                .claim(settled.id(), later, later + TimeDelta::minutes(5))
                .await
                .expect("claim later"),
            found,
            "it is never claimed again"
        );
    }
}

/// A worker's try: counted and saved, held through its send, then its
/// outcome saved, all under one claim, which ends with it.
async fn a_failed_try_leaves_the_notification_due_after_a_wait_with_its_count(
    outbox: &dyn NotificationRepository,
) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);

    let mut attempt = claim(outbox, notification.id(), now, lease).await;
    assert!(attempt.start_try());
    assert!(
        outbox
            .update(&attempt, lease, now)
            .await
            .expect("count the try")
    );
    let sending = outbox
        .hold_claimed(attempt.id(), lease, now, NO_TIME)
        .await
        .expect("hold")
        .expect("still claimed once its try is counted");
    drop(sending);
    // As a proxy may answer, with a page that is compressed.
    attempt.record_failure(&DeliveryError::temporary("502: \u{1f}\0"), now);
    assert!(
        outbox
            .update(&attempt, lease, now)
            .await
            .expect("save the outcome")
    );

    let due_at = attempt.next_attempt_at();
    assert!(due_at > now, "it waits before its next try");
    assert_eq!(
        outbox
            .claim(notification.id(), now, lease)
            .await
            .expect("claim too soon"),
        Claim::NotBefore(due_at),
        "whichever job comes"
    );
    let retry = claim(outbox, notification.id(), due_at, lease).await;
    assert_eq!(retry.status(), NotificationStatus::Pending);
    assert_eq!(retry.attempts(), 1);
    assert_eq!(retry.last_error(), Some("502: \u{1f}\u{fffd}"));
    assert_eq!(retry.message(), notification.message(), "with its body");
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
    let mut claimed = claim(outbox, notification.id(), now, lease).await;

    assert!(claimed.start_try());
    assert!(
        outbox
            .update(&claimed, lease, now)
            .await
            .expect("count the try")
    );

    assert_eq!(
        outbox
            .claim(notification.id(), now, lease)
            .await
            .expect("claim again"),
        Claim::NotBefore(lease),
        "still claimed until its lease runs out"
    );
    let again = claim(
        outbox,
        notification.id(),
        lease,
        lease + TimeDelta::minutes(5),
    )
    .await;
    assert_eq!(again.status(), NotificationStatus::Pending);
    assert_eq!(again.attempts(), 1, "the try counts");
    assert_eq!(
        again.message(),
        notification.message(),
        "with its body, to be sent again"
    );
}

/// A try that ended before its send, taken back under the claim it was made
/// with.
async fn a_try_taken_back_leaves_the_notification_due_with_the_count_it_had(
    outbox: &dyn NotificationRepository,
) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    let mut claimed = claim(outbox, notification.id(), now, lease).await;
    assert!(claimed.start_try());
    assert!(
        outbox
            .update(&claimed, lease, now)
            .await
            .expect("count the try")
    );

    claimed.take_back_try(now);
    assert!(
        outbox
            .update(&claimed, lease, now)
            .await
            .expect("take it back")
    );

    let again = claim(outbox, notification.id(), now, lease).await;
    assert_eq!(again.attempts(), 0, "it does not count");
    assert_eq!(again.message(), notification.message(), "with its body");
}

async fn says_when_a_notification_that_is_not_due_will_be(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    let due_at = now + TimeDelta::hours(1);
    let later = email_at("later@example.com", due_at);
    outbox.insert(&later).await.expect("insert");

    let found = outbox
        .claim(later.id(), now, now + TimeDelta::minutes(5))
        .await
        .expect("claim");

    assert_eq!(found, Claim::NotBefore(due_at));
    claim(outbox, later.id(), due_at, due_at + TimeDelta::minutes(5)).await;
}

async fn finds_nothing_to_send_once_it_is_deleted(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    let erased = email_at("ada@example.com", now);
    outbox.insert(&erased).await.expect("insert");
    let deleted = outbox
        .delete_addressed_to(Uuid::now_v7(), "ada@example.com", now)
        .await
        .expect("erase");
    assert_eq!(deleted, 1);

    let found = outbox
        .claim(erased.id(), now, now + TimeDelta::minutes(5))
        .await
        .expect("claim");

    assert_eq!(found, Claim::Settled);
}

/// The sweep of emails that no job has sent for a while: each is found once
/// it has been due for long enough, by one sweep, and not again until it
/// has been due for as long as it had existed.
async fn finds_the_longest_overdue_first_up_to_the_limit_and_each_once(
    outbox: &dyn NotificationRepository,
) {
    let now = SystemClock.now();
    let (hours_ago, in_hours) = (
        |hours| now - TimeDelta::hours(hours),
        |hours| now + TimeDelta::hours(hours),
    );
    let recent = email_at("recent@example.com", hours_ago(1));
    let oldest = email_at("oldest@example.com", hours_ago(4));
    let older = email_at("older@example.com", hours_ago(3));
    let held = email_at("held@example.com", hours_ago(5));
    let sent = email_at("sent@example.com", hours_ago(5));
    let last = email_at("last@example.com", hours_ago(2));
    for notification in [&recent, &oldest, &older, &held, &sent, &last] {
        outbox.insert(notification).await.expect("insert");
    }
    let lease = now + TimeDelta::minutes(5);
    claim(outbox, held.id(), now, lease).await;
    let mut delivered = claim(outbox, sent.id(), now, lease).await;
    delivered.record_delivery(now);
    assert!(outbox.update(&delivered, lease, now).await.expect("update"));

    let take = |due_before, at, limit| outbox.take_overdue(due_before, at, limit);
    let mut first = take(hours_ago(2), now, 2).await.expect("take");
    let rest = take(hours_ago(2), now, 2).await.expect("take the rest");
    let none = take(hours_ago(2), now, 2).await.expect("take again");

    first.sort();
    let mut longest = vec![oldest.id(), older.id()];
    longest.sort();
    assert_eq!(first, longest, "the two that waited the longest");
    assert_eq!(rest, [last.id()], "due for two hours to the moment");
    assert_eq!(none, [], "each once, and none that is held or settled");
    // Each is due from now on, for the job that the sweep queues. Two hours
    // from now, the one that is two hours old is overdue again, and so is
    // the one that was not yet; two hours later, the two older ones are.
    let mut again = take(now, in_hours(2), 10).await.expect("take again");
    again.sort();
    let mut overdue = vec![last.id(), recent.id()];
    overdue.sort();
    assert_eq!(again, overdue);
    let mut again = take(in_hours(2), in_hours(4), 10)
        .await
        .expect("take the older ones again");
    again.sort();
    assert_eq!(again, longest);
    claim(outbox, oldest.id(), in_hours(4), in_hours(5)).await;
}

/// The sweep gives back what it could queue no job for, and the next finds
/// it, but for what a job claimed meanwhile or another sweep took since.
async fn finds_what_was_given_back_again_unless_it_has_changed(
    outbox: &dyn NotificationRepository,
) {
    let now = SystemClock.now();
    let (waiting, claimed) = (
        email_at("waiting@example.com", now - TimeDelta::hours(1)),
        email_at("claimed@example.com", now - TimeDelta::hours(1)),
    );
    for notification in [&waiting, &claimed] {
        outbox.insert(notification).await.expect("insert");
    }
    let take = |at| outbox.take_overdue(at - TimeDelta::minutes(10), at, 10);
    let taken = take(now).await.expect("take");
    assert_eq!(taken.len(), 2);
    let lease = now + TimeDelta::hours(2);
    claim(outbox, claimed.id(), now, lease).await;

    outbox
        .give_back_overdue(&taken, now)
        .await
        .expect("give back");

    let later = now + TimeDelta::minutes(1);
    let found = take(later).await.expect("take again");
    assert_eq!(found, [waiting.id()], "at once");
    assert_eq!(
        outbox
            .claim(claimed.id(), later, lease)
            .await
            .expect("claim"),
        Claim::NotBefore(lease),
        "the other is still claimed"
    );
    outbox
        .give_back_overdue(&taken, now)
        .await
        .expect("give back what another sweep took since");
    let even_later = later + TimeDelta::minutes(11);
    let found = take(even_later).await.expect("take once more");
    assert_eq!(found, [], "it is that sweep's");
}

async fn rejects_stale_results(outbox: &dyn NotificationRepository) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("queue email");
    let now = SystemClock.now();
    let first = now + TimeDelta::seconds(5);
    let second = first + TimeDelta::seconds(5);
    let mut stale = claim(outbox, notification.id(), now, first).await;
    stale.record_delivery(first);
    assert!(
        !outbox
            .update(&stale, first, first + TimeDelta::microseconds(1))
            .await
            .expect("reject an expired lease even without a reclaim")
    );
    let mut current = claim(outbox, notification.id(), first, second).await;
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
    let mut claimed = claim(outbox, notification.id(), now, lease).await;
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
    assert_eq!(
        claim(outbox, hers.id(), now, lease).await.account_id(),
        Some(ada),
        "the account it is about is kept"
    );
    let mut sent = claim(outbox, new_accounts.id(), now, lease).await;
    // A worker sends each, holding it until the send has ended.
    let sending_hers = outbox
        .hold_claimed(hers.id(), lease, now, NO_TIME)
        .await
        .expect("hold")
        .expect("hers may be sent");
    let sending_theirs = outbox
        .hold_claimed(new_accounts.id(), lease, now, NO_TIME)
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
            .hold_claimed(hers.id(), lease, now, NO_TIME)
            .await
            .expect("hold")
            .is_none(),
        "deleted, so no worker starts to send it"
    );
    assert!(
        outbox
            .hold_claimed(new_accounts.id(), lease, now, NO_TIME)
            .await
            .expect("hold")
            .is_some(),
        "the new account's, with her address, is still there"
    );
    assert!(
        outbox
            .hold_claimed(
                new_accounts.id(),
                lease + TimeDelta::seconds(1),
                now,
                NO_TIME
            )
            .await
            .expect("hold")
            .is_none(),
        "not under another claim"
    );
    assert!(
        outbox
            .hold_claimed(new_accounts.id(), lease, lease, NO_TIME)
            .await
            .expect("hold")
            .is_none(),
        "nor once the lease has run out"
    );

    // Saving the outcome of a send is a write too: it waits for the send.
    let sending = outbox
        .hold_claimed(new_accounts.id(), lease, now, NO_TIME)
        .await
        .expect("hold")
        .expect("still claimed");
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

/// The claim must last for as long as the send may, by the worker's clock
/// and by the store's own.
async fn holds_no_claim_that_a_send_could_outlive(outbox: &dyn NotificationRepository) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    claim(outbox, notification.id(), now, lease).await;
    let behind = now - TimeDelta::minutes(2);
    let ahead = now + TimeDelta::minutes(2);

    for (now, minutes, held) in [
        (now, 4, true),
        (now, 5, false),
        // By their own clocks, this worker's claim lasts for 7 minutes, and
        // that one's for 3. By the store's, it lasts for 5.
        (behind, 4, true),
        (behind, 6, false),
        (ahead, 2, true),
        (ahead, 4, false),
    ] {
        let hold = outbox
            .hold_claimed(notification.id(), lease, now, TimeDelta::minutes(minutes))
            .await
            .expect("hold");
        assert_eq!(hold.is_some(), held, "at {now}, for {minutes} minutes");
    }
}

/// A worker that stalled in a send past the end of its claim still holds
/// the notification: no other sends it meanwhile, or waits for it.
async fn a_send_that_outlives_its_claim_keeps_other_workers_away(
    outbox: &dyn NotificationRepository,
) {
    let notification = email_to("ada@example.com");
    outbox.insert(&notification).await.expect("insert");
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    claim(outbox, notification.id(), now, lease).await;
    let sending = outbox
        .hold_claimed(notification.id(), lease, now, NO_TIME)
        .await
        .expect("hold")
        .expect("claimed");

    // The others go by their own clocks, on which the claim has ended. One
    // that really ended here would have to be so short that a slow machine
    // could reach the hold too late.
    let after = lease + TimeDelta::milliseconds(50);
    let next = after + TimeDelta::minutes(5);
    assert_eq!(
        outbox
            .claim(notification.id(), after, next)
            .await
            .expect("claim"),
        Claim::NotBefore(lease),
        "a time that has passed: ask again soon"
    );
    let overdue = outbox
        .take_overdue(after, after + TimeDelta::minutes(10), 10)
        .await
        .expect("take");
    assert_eq!(overdue, [], "nor does a sweep find it");

    drop(sending);
    // On Postgres, a hold ends a moment after it is dropped.
    let claimed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match outbox.claim(notification.id(), after, next).await {
                Ok(Claim::NotBefore(at)) if at == lease => tokio::task::yield_now().await,
                claimed => break claimed,
            }
        }
    })
    .await
    .expect("nobody holds it any more")
    .expect("claim");
    assert!(matches!(claimed, Claim::Due(_)), "{claimed:?}");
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
    claim(outbox, pending.id(), now, lease).await;
    let mut delivered = claim(outbox, sent.id(), now, lease).await;
    delivered.record_delivery(now);
    assert!(outbox.update(&delivered, lease, now).await.expect("update"));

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
    let next = after + TimeDelta::minutes(5);
    for gone in [&pending, &sent, &late, &old_address] {
        assert_eq!(
            outbox.claim(gone.id(), after, next).await.expect("claim"),
            Claim::Settled,
            "hers is gone"
        );
    }
    for (kept, about) in [
        (&bobs, Some(bob)),
        (&new_adas, Some(new_ada)),
        (&later, None),
    ] {
        assert_eq!(
            claim(outbox, kept.id(), after, next).await.account_id(),
            about,
            "the account each is about is kept too"
        );
    }
}

/// Sent and failed notifications are deleted once settled before the time
/// given, a batch at a time; pending ones never are.
async fn deletes_what_was_settled_first_and_nothing_pending(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    // An outcome is saved only while its lease holds, by the store's clock
    // too: the leases end in the real future.
    let (first_lease, second_lease) = (now + TimeDelta::minutes(5), now + TimeDelta::minutes(6));
    let settle = async |to: &str, lease| {
        let queued = email_at(to, now);
        outbox.insert(&queued).await.expect("insert");
        let mut claimed = claim(outbox, queued.id(), now, lease).await;
        match to {
            "sent@example.com" => claimed.record_delivery(now),
            "failed@example.com" => {
                claimed.record_failure(&DeliveryError::permanent("no such mailbox"), now);
            }
            "busy@example.com" => {
                claimed.record_failure(&DeliveryError::temporary("busy"), now);
            }
            // Still held by its worker.
            _ => return queued.id(),
        }
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        queued.id()
    };

    settle("sent@example.com", first_lease).await;
    settle("failed@example.com", second_lease).await;
    let busy = settle("busy@example.com", second_lease).await;
    let held = settle("held@example.com", second_lease).await;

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

    let mut pending = outbox
        .take_overdue(much_later, much_later, 10)
        .await
        .expect("take");
    pending.sort();
    let mut left = vec![busy, held];
    left.sort();
    assert_eq!(pending, left);
}

/// Whatever a pending email waits for, it counts, and its wait began when it
/// was queued.
async fn the_backlog_is_the_emails_that_are_pending(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    let backlog = async || outbox.backlog(now).await.expect("backlog");
    let empty = Backlog {
        pending: 0,
        longest_wait: TimeDelta::zero(),
    };
    assert_eq!(backlog().await, empty);

    let lease = now + TimeDelta::minutes(5);
    let mut held = None;
    for (minutes, outcome) in [
        (50, Some(Ok(()))),
        (40, Some(Err(DeliveryError::permanent("no such mailbox")))),
        (30, None),
        (20, Some(Err(DeliveryError::temporary("busy")))),
    ] {
        let queued = email_at("ada@example.com", now - TimeDelta::minutes(minutes));
        outbox.insert(&queued).await.expect("insert");
        let mut claimed = claim(outbox, queued.id(), now, lease).await;
        match outcome {
            Some(Ok(())) => claimed.record_delivery(now),
            Some(Err(err)) => claimed.record_failure(&err, now),
            // Its worker is still sending it, and holds it for that.
            None => {
                let hold = outbox.hold_claimed(queued.id(), lease, now, NO_TIME).await;
                held = hold.expect("hold");
                assert!(held.is_some());
                continue;
            }
        }
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));
    }
    // Its turn has not come: it is due, and has been for the longest.
    let due = email_at("ada@example.com", now - TimeDelta::minutes(10));
    outbox.insert(&due).await.expect("insert");

    let counted = tokio::time::timeout(Duration::from_secs(5), backlog()).await;
    let Backlog {
        pending,
        longest_wait,
    } = counted.expect("it does not wait for the send");
    drop(held);
    assert_eq!(pending, 3, "neither the one sent nor the one given up on");
    // To the minute: Postgres keeps no nanoseconds.
    assert_eq!(longest_wait.num_minutes(), 30, "the one queued first");
}

/// Two instances' clocks are never quite the same.
async fn an_email_from_a_clock_that_is_ahead_has_waited_for_no_time(
    outbox: &dyn NotificationRepository,
) {
    let now = SystemClock.now();
    let queued = email_at("ada@example.com", now + TimeDelta::seconds(2));
    outbox.insert(&queued).await.expect("insert");

    let backlog = outbox.backlog(now).await;

    let just_queued = Backlog {
        pending: 1,
        longest_wait: TimeDelta::zero(),
    };
    assert_eq!(backlog.expect("backlog"), just_queued);
}

/// How long it waits for whoever holds a notification.
mod patience {
    use super::*;

    kernel::contract_tests! {
        checks: [
            waits_for_whoever_holds_it_for_seconds_only,
            waits_to_save_an_outcome_for_over_5_seconds,
        ];

        // Its clock jumps ahead whenever nothing but time is waited for.
        #[tokio::test(start_paused = true)]
        in_memory() => InMemoryNotificationRepository::default();

        #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_outbox(pool, EncryptionMode::On).await;
    }

    /// Else a try would wait until its job's timeout ends it, and count.
    async fn waits_for_whoever_holds_it_for_seconds_only(outbox: &dyn NotificationRepository) {
        let notification = email_to("ada@example.com");
        outbox.insert(&notification).await.expect("insert");
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let claimed = claim(outbox, notification.id(), now, lease).await;
        let _held = outbox
            .hold_claimed(notification.id(), lease, now, NO_TIME)
            .await
            .expect("hold")
            .expect("claimed");

        let waited = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(
                outbox.update(&claimed, lease, now),
                outbox.hold_claimed(notification.id(), lease, now, NO_TIME),
            )
        });
        let (saved, held) = waited.await.expect("each ends");

        assert_eq!(saved.expect_err("held").kind(), ErrorKind::Internal);
        let held = held.map(|hold| hold.is_some()).expect_err("held");
        assert_eq!(held.kind(), ErrorKind::Internal);
    }

    /// Else an email that went out while a migration waits for its lock, 5
    /// seconds at most, would go out again.
    async fn waits_to_save_an_outcome_for_over_5_seconds(outbox: &dyn NotificationRepository) {
        let notification = email_to("ada@example.com");
        outbox.insert(&notification).await.expect("insert");
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let mut sent = claim(outbox, notification.id(), now, lease).await;
        sent.record_delivery(now);
        let held = outbox
            .hold_claimed(notification.id(), lease, now, NO_TIME)
            .await
            .expect("hold")
            .expect("claimed");

        let (saved, ()) = tokio::join!(outbox.update(&sent, lease, now), async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(held);
        });

        assert!(saved.expect("it waits"), "saved");
    }
}

/// What an operator asks for: what became of the emails to someone, in any
/// letter case, of one email, and of those that no provider takes.
async fn shows_the_latest_to_an_address_and_those_that_failed(outbox: &dyn NotificationRepository) {
    let now = SystemClock.now();
    let ada = Uuid::now_v7();
    let at = |minutes| now - TimeDelta::minutes(minutes);
    let oldest = email_at("ada@example.com", at(9));
    let refused = email_at("Ada@Example.com", at(8)).for_account(Some(ada));
    let bobs = email_at("bob@example.com", at(7));
    let sent = email_at("ada@example.com", at(6));
    for email in [&oldest, &refused, &bobs, &sent] {
        outbox.insert(email).await.expect("insert");
    }
    let lease = now + TimeDelta::minutes(5);
    for (email, outcome) in [
        (&refused, Some(DeliveryError::permanent("no such mailbox"))),
        (&bobs, Some(DeliveryError::temporary("busy"))),
        (&sent, None),
    ] {
        let mut claimed = claim(outbox, email.id(), now, lease).await;
        assert!(claimed.start_try());
        match outcome {
            Some(error) => claimed.record_failure(&error, now),
            None => claimed.record_delivery(now),
        }
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));
    }
    let show = async |which: WhichEmails, limit| -> Vec<EmailRecord> {
        outbox.latest(&which, limit).await.expect("the emails")
    };
    let to = |address| WhichEmails::To(EmailAddress::parse(address).expect("an address"));
    let ids = |emails: &[EmailRecord]| emails.iter().map(|email| email.id).collect::<Vec<_>>();

    let hers = show(to("ADA@example.com"), 10).await;

    assert_eq!(ids(&hers), [sent.id(), refused.id(), oldest.id()]);
    assert_eq!(
        ids(&show(to("ada@example.com"), 2).await),
        [sent.id(), refused.id()]
    );
    let failing = show(WhichEmails::Failing, 10).await;
    assert_eq!(
        ids(&failing),
        [bobs.id(), refused.id()],
        "sent or not yet tried: no"
    );
    let one = show(WhichEmails::WithId(refused.id()), 10).await;
    assert_eq!(ids(&one), [refused.id()]);
    let expected = EmailRecord {
        id: refused.id(),
        account_id: Some(ada),
        status: NotificationStatus::Failed,
        attempts: 1,
        to: Ok("Ada@Example.com".to_owned()),
        subject: Ok("Hello".to_owned()),
        last_error: Some(Ok("no such mailbox".to_owned())),
        created_at: refused.created_at(),
        next_attempt_at: lease,
        sent_at: None,
    };
    assert!(one == [expected], "all of it, as it was");
    assert_eq!(hers[0].sent_at, Some(now));
    assert_eq!(hers[0].last_error, None);

    let nobody = show(to("carol@example.com"), 10).await;
    assert_eq!(nobody, []);
    let unknown = show(WhichEmails::WithId(NotificationId::generate()), 10).await;
    assert_eq!(unknown, []);
}
