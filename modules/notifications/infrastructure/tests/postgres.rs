//! What only the Postgres outbox can show: the columns it stores, that no
//! email's text is readable in them (ADR 0180), rows that it did not write
//! itself, what becomes of a try when the database does not answer, and that
//! a count stays quick (ADR 0112). Ignored by default, like the contract's
//! Postgres run, but for what needs no database.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]

use std::time::Duration;

use kernel::{Clock, ErrorKind, SystemClock, TimeDelta, Timestamp};
use notifications_domain::{
    Claim, DeliveryError, Email, EmailAddress, Message, Notification, NotificationId,
    NotificationRepository, Subject,
};
use notifications_infrastructure::{ENCRYPTED, PgNotificationRepository};
use platform::{
    config::EncryptionMode,
    crypto::{Encryption, ModuleKeys, Renewed},
    database::{Database, PgTimestamp},
    testing::{encrypted_columns_are_there, is_readable_in, module_keys, unread_module_keys},
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

fn email(to: &str, body: &str) -> Notification {
    let email = Email::new(
        EmailAddress::parse(to).expect("valid address"),
        Subject::parse("Reset your password").expect("valid subject"),
        body,
    );
    Notification::new(Message::Email(email), SystemClock.now())
}

/// Asks all that a try at sending `email` asks of `outbox`, at once, and
/// checks that each fails, as its job is to be put off then.
async fn no_try_gets_an_answer(outbox: &PgNotificationRepository, email: &Notification) {
    let now = SystemClock.now();
    let lease = now + TimeDelta::minutes(5);
    let (claimed, saved, held) = tokio::join!(
        outbox.claim(email.id(), now, lease),
        outbox.update(email, lease, now),
        outbox.hold_claimed(email.id(), lease, now, TimeDelta::zero()),
    );
    for failed in [
        claimed.err(),
        saved.err(),
        held.map(|hold| hold.is_some()).err(),
    ] {
        let kind = failed.map(|err| err.kind());
        assert_eq!(kind, Some(ErrorKind::Internal));
    }
}

/// As after a failover that leaves the connections open. Here the clock
/// jumps ahead whenever nothing but the network is waited for.
#[tokio::test(start_paused = true)]
async fn a_try_gives_up_on_a_database_that_says_nothing() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = silent.local_addr().expect("address").port();
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(600))
        .connect_lazy(&format!("postgres://bento@127.0.0.1:{port}/bento"))
        .expect("a pool");
    let keys = unread_module_keys(&pool, "notifications", ENCRYPTED);
    let outbox = PgNotificationRepository::new(pool, keys);
    let started = tokio::time::Instant::now();

    no_try_gets_an_answer(&outbox, &email("ada@example.com", "Hi")).await;

    let waited = started.elapsed();
    assert!(waited < Duration::from_secs(10), "{waited:?}");
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    /// The outbox in `pool`'s database, with `APP_ENCRYPTION` set to `mode`.
    async fn outbox(pool: &PgPool, mode: EncryptionMode) -> PgNotificationRepository {
        let keys = module_keys(pool, "notifications", ENCRYPTED, mode).await;
        PgNotificationRepository::new(pool.clone(), keys)
    }

    /// Else it would hold its connection for as long as the lock lasts, as
    /// would each later try, until the pool had none left for any module.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_try_that_waits_for_a_lock_is_ended_in_the_database_too(pool: PgPool) {
        let three = PgPoolOptions::new()
            .max_connections(3)
            .acquire_timeout(Duration::from_secs(5))
            .connect_lazy_with((*pool.connect_options()).clone());
        let outbox = outbox(&three, EncryptionMode::On).await;
        let email = email("ada@example.com", "Hi");
        outbox.insert(&email).await.expect("insert");
        let mut locking = pool.begin().await.expect("begin");
        sqlx::query("LOCK TABLE notifications.notifications")
            .execute(&mut *locking)
            .await
            .expect("lock");

        no_try_gets_an_answer(&outbox, &email).await;

        let back = tokio::try_join!(three.acquire(), three.acquire(), three.acquire());
        drop(back.expect("the pool has all its connections"));
        locking.rollback().await.expect("rollback");
        three.close().await;
    }

    /// A migration that changes the outbox's table waits 5 seconds at most
    /// for its lock, as while another email is being sent, and whatever asks
    /// for the table meanwhile waits behind it. An email that went out just
    /// then would go out again if that were not saved.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_became_of_a_send_is_saved_though_a_migration_waits_for_its_lock(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let mut claimed = Vec::new();
        for to in ["ada@example.com", "bob@example.com"] {
            let email = email(to, "Hi");
            outbox.insert(&email).await.expect("insert");
            claimed.push(claim(&outbox, email.id(), SystemClock.now(), lease).await);
        }
        let [mut sent, being_sent] = <[_; 2]>::try_from(claimed).expect("two");
        let _held = outbox
            .hold_claimed(being_sent.id(), lease, now, TimeDelta::zero())
            .await
            .expect("hold")
            .expect("claimed");
        let mut migration = pool
            .begin_with("BEGIN; SET LOCAL lock_timeout = '5s'")
            .await
            .expect("begin");
        let migration = tokio::spawn(async move {
            sqlx::query("ALTER TABLE notifications.notifications ADD COLUMN later text")
                .execute(&mut *migration)
                .await
        });
        let waits = "SELECT EXISTS (SELECT 1 FROM pg_locks \
                     WHERE relation = 'notifications.notifications'::regclass \
                       AND mode = 'AccessExclusiveLock' AND NOT granted)";
        while !sqlx::query_scalar::<_, bool>(waits)
            .fetch_one(&pool)
            .await
            .expect("the locks")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        sent.record_delivery(now);
        let saved = outbox.update(&sent, lease, now).await;

        assert!(saved.expect("it waits"), "saved once the migration gave up");
        let migrated = migration.await.expect("it ends");
        assert!(migrated.is_err(), "it waited for the other send");
    }

    /// Else an instance that is gone in the middle of a change, its
    /// connection left open, would keep the email from being erased.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_database_ends_a_change_that_nothing_follows(pool: PgPool) {
        // Writes down the limit that is in force as an email changes.
        for statement in [
            "CREATE FUNCTION note_the_limit() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN \
               NEW.last_error := current_setting('idle_in_transaction_session_timeout'); \
               RETURN NEW; \
             END $$",
            "CREATE TRIGGER notes_the_limit BEFORE UPDATE ON notifications.notifications \
             FOR EACH ROW EXECUTE FUNCTION note_the_limit()",
        ] {
            sqlx::query(statement)
                .execute(&pool)
                .await
                .expect(statement);
        }
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let queued = email("ada@example.com", "Hi");
        outbox.insert(&queued).await.expect("insert");
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);

        let mut claimed = claim(&outbox, queued.id(), now, lease).await;
        assert_eq!(claimed.last_error(), Some("3s"), "as it is claimed");
        assert!(claimed.start_try());
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));

        let as_it_is_saved: String =
            sqlx::query_scalar("SELECT last_error FROM notifications.notifications")
                .fetch_one(&pool)
                .await
                .expect("the email");
        assert_eq!(as_it_is_saved, "8s");
    }

    /// Every process counts at each export of its metrics, and most of all
    /// needs the answer when much waits.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_count_stops_at_a_hundred_thousand_emails_and_reads_those_due_first(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let now = SystemClock.now();
        // The one due the longest is the last to be stored.
        let stored = sqlx::query(
            "INSERT INTO notifications.notifications \
                 (id, channel, recipient, subject, body, status, attempts, created_at, \
                  next_attempt_at) \
             SELECT gen_random_uuid(), 'email', 'ada@example.com', 'Hello', 'Hi', 'pending', 0, \
                    $1 - make_interval(secs => n), $1 - make_interval(secs => n) \
             FROM generate_series(1, 100001) AS n",
        )
        .bind(PgTimestamp::from(now))
        .execute(&pool);
        stored.await.expect("the rows");
        // As Postgres does by itself, soon after. It then knows that every
        // email is pending, and reads them in no order unless it is told to.
        let analyzed = sqlx::query("ANALYZE notifications.notifications").execute(&pool);
        analyzed.await.expect("analyze");

        let backlog = outbox.backlog(now).await;

        let backlog = backlog.expect("backlog");
        assert_eq!(backlog.pending, 100_000);
        let wait = backlog.longest_wait.num_seconds();
        assert_eq!(wait, 100_001, "of them all");
    }

    /// Else a migration that holds the table would hold a connection of
    /// every process that exports metrics, for as long.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_count_gives_up_on_a_locked_table(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let mut locking = pool.begin().await.expect("begin");
        sqlx::query("LOCK TABLE notifications.notifications")
            .execute(&mut *locking)
            .await
            .expect("lock");

        let backlog = outbox.backlog(SystemClock.now());
        let backlog = tokio::time::timeout(Duration::from_secs(5), backlog).await;

        assert!(backlog.expect("it ends").is_err());
        locking.rollback().await.expect("rollback");
        let backlog = outbox.backlog(SystemClock.now()).await;
        assert_eq!(backlog.expect("it answers again").pending, 0);
    }

    /// A replica may lag, and would show emails that were sent since as
    /// emails that wait.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_count_does_not_read_a_replica(pool: PgPool) {
        let replica = PgPoolOptions::new().connect_lazy_with((*pool.connect_options()).clone());
        replica.close().await;
        let keys = module_keys(&pool, "notifications", ENCRYPTED, EncryptionMode::On).await;
        let outbox = PgNotificationRepository::new(Database::new(pool, replica), keys);

        let backlog = outbox.backlog(SystemClock.now()).await;

        assert_eq!(backlog.expect("from the writer").pending, 0);
    }

    /// Claims the notification `id`, which must be due at `now`.
    async fn claim(
        outbox: &PgNotificationRepository,
        id: NotificationId,
        now: Timestamp,
        lease: Timestamp,
    ) -> Notification {
        match outbox.claim(id, now, lease).await.expect("claim") {
            Claim::Due(notification) => notification,
            other => panic!("not due: {other:?}"),
        }
    }

    /// Waits until a claim that failed has let go of the row `id`: its
    /// connection rolls back once the pool has it back, which is later than
    /// the answer.
    async fn let_go(pool: &PgPool, id: Uuid) {
        sqlx::query("SELECT id FROM notifications.notifications WHERE id = $1 FOR UPDATE")
            .bind(id)
            .execute(pool)
            .await
            .expect("the row is free");
    }

    /// What the row of `notification` holds of its text: readable, and in
    /// the encrypted column.
    async fn stored(pool: &PgPool, notification: &Notification) -> (String, Option<Vec<u8>>) {
        let (body, sealed, version): (_, Option<_>, Option<i32>) = sqlx::query_as(
            "SELECT body, encrypted_body, key_version FROM notifications.notifications \
             WHERE id = $1",
        )
        .bind(notification.id().as_uuid())
        .fetch_one(pool)
        .await
        .expect("read the body");
        let needs_a_key = version.is_some_and(|version| version > 0);
        assert_eq!(needs_a_key, sealed.is_some(), "version {version:?}");
        (body, sealed)
    }

    fn text(notification: &Notification) -> &str {
        let Message::Email(email) = notification.message();
        email.body()
    }

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_body_is_kept_only_until_the_email_is_sent_or_given_up(pool: PgPool) {
        for mode in [
            EncryptionMode::On,
            EncryptionMode::Both,
            EncryptionMode::Off,
        ] {
            let outbox = outbox(&pool, mode).await;
            let sent = email(
                "ada@example.com",
                "https://example.com/reset#token=secret-1",
            );
            let refused = email(
                "bob@example.com",
                "https://example.com/reset#token=secret-2",
            );
            let retried = email("cy@example.com", "https://example.com/reset#token=secret-3");
            let out_of_tries = email("dee@example.com", "https://example.com/reset#token=secret");
            for notification in [&sent, &refused, &retried, &out_of_tries] {
                outbox.insert(notification).await.expect("insert");
            }
            let now = SystemClock.now();
            let lease = now + TimeDelta::minutes(5);
            let mut due_again = now;

            for queued in [&sent, &refused, &retried, &out_of_tries] {
                let mut claimed = claim(&outbox, queued.id(), now, lease).await;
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
                    due_again = claimed.next_attempt_at();
                }
                assert!(outbox.update(&claimed, lease, now).await.expect("update"));
            }

            for (settled, why) in [
                (&sent, "a sent email's link is gone"),
                (&refused, "so is one given up on"),
                (&out_of_tries, "and one out of tries"),
            ] {
                let nothing = (String::new(), None);
                assert_eq!(stored(&pool, settled).await, nothing, "{why}, {mode:?}");
            }
            let again = claim(
                &outbox,
                retried.id(),
                due_again,
                due_again + TimeDelta::minutes(5),
            );
            assert_eq!(
                text(&again.await),
                "https://example.com/reset#token=secret-3",
                "an email still to be retried keeps its body"
            );
        }
    }

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_migrations_make_what_encrypted_columns_need(pool: PgPool) {
        encrypted_columns_are_there(&pool, "notifications", ENCRYPTED).await;
    }

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "notifications.changes").await;
    }

    /// Whoever gets hold of the database, or of a backup, finds no link that
    /// signs somebody in.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_waiting_emails_text_is_readable_nowhere_in_its_row(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let link = "https://example.com/reset#token=secret";
        let queued = email("ada@example.com", link);
        outbox.insert(&queued).await.expect("insert");

        let table = "notifications.notifications";
        assert!(is_readable_in(&pool, table, "ada@example.com").await);
        assert!(!is_readable_in(&pool, table, link).await);
        let (readable, sealed) = stored(&pool, &queued).await;
        assert_eq!(readable, "");
        assert_eq!(sealed.expect("encrypted").len(), 24 + link.len() + 16);

        let now = SystemClock.now();
        let claimed = claim(&outbox, queued.id(), now, now + TimeDelta::minutes(5)).await;
        assert_eq!(text(&claimed), link, "and is sent as it was written");
    }

    /// Else whoever can change the database could have Bento send people a
    /// text of their own, from its own address, or have the link that signs
    /// somebody else in sent to themselves.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_that_was_changed_in_the_database_is_not_sent(pool: PgPool) {
        const DOES_NOT_OPEN: &str = "notifications.notifications.encrypted_body of the row {id} \
                                     does not open with version 1";
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let another = email("bob@example.com", "Hi Bob");
        outbox.insert(&another).await.expect("insert");

        for (edit, why) in [
            (
                "UPDATE notifications.notifications \
                 SET encrypted_body = 'click here' WHERE id = $1",
                DOES_NOT_OPEN,
            ),
            (
                "UPDATE notifications.notifications SET encrypted_body = \
                     (SELECT encrypted_body FROM notifications.notifications \
                      WHERE recipient = 'bob@example.com') \
                 WHERE id = $1",
                DOES_NOT_OPEN,
            ),
            (
                "UPDATE notifications.notifications SET recipient = 'eve@example.com' \
                 WHERE id = $1",
                DOES_NOT_OPEN,
            ),
            (
                "UPDATE notifications.notifications SET subject = 'You won' WHERE id = $1",
                DOES_NOT_OPEN,
            ),
            (
                "UPDATE notifications.notifications SET encrypted_body = NULL WHERE id = $1",
                "invalid body",
            ),
        ] {
            let queued = email("ada@example.com", "Hi Ada");
            outbox.insert(&queued).await.expect("insert");
            sqlx::query(edit)
                .bind(queued.id().as_uuid())
                .execute(&pool)
                .await
                .expect(edit);

            let now = SystemClock.now();
            let refused = outbox.claim(queued.id(), now, now + TimeDelta::minutes(5));

            let refused = refused.await.expect_err("it does not count");
            assert_eq!(refused.code(), "notifications.given_up", "{edit}");
            let (status, last_error): (String, String) = sqlx::query_as(
                "SELECT status, last_error FROM notifications.notifications WHERE id = $1",
            )
            .bind(queued.id().as_uuid())
            .fetch_one(&pool)
            .await
            .expect("the row");
            assert_eq!(status, "failed");
            let why = why.replace("{id}", &queued.id().to_string());
            assert!(
                last_error.starts_with(&format!("unreadable: {why}")),
                "{edit}: {last_error}"
            );
            for text in ["click here", "Hi Ada", "eve@", "You won"] {
                assert!(!last_error.contains(text), "{last_error}");
            }
            assert_eq!(stored(&pool, &queued).await, (String::new(), None));
        }

        // A readable text that somebody puts beside the one that Bento wrote
        // is not sent either. The database takes it for what a release from
        // before writes: the email waits, and a start says why.
        let put_there = "UPDATE notifications.notifications SET body = 'click here' \
                         WHERE status = 'pending'";
        let edited = sqlx::query(put_there).execute(&pool).await;
        edited.expect(put_there);
        let now = SystemClock.now();
        let waits = outbox.claim(another.id(), now, now + TimeDelta::minutes(5));
        let waits = waits.await.expect_err("it does not count");
        let logged = std::error::Error::source(&waits).expect("why").to_string();
        assert!(logged.contains("is stored readable"), "{logged}");
        let on = Encryption::for_tests();
        let started = ModuleKeys::start("notifications", pool.clone().into(), ENCRYPTED, &on);
        started.await.expect_err("a start says so");
        // Nor does it count where the database lets the encrypted one be.
        sqlx::raw_sql(
            "DELETE FROM notifications.notifications; \
             ALTER TABLE notifications.notifications \
                 DISABLE TRIGGER notifications_drop_the_value_before",
        )
        .execute(&pool)
        .await
        .expect("no trigger");
        let another = email("bob@example.com", "Hi Bob");
        outbox.insert(&another).await.expect("insert");
        let edited = sqlx::query(put_there).execute(&pool).await;
        edited.expect(put_there);
        let now = SystemClock.now();
        let claimed = claim(&outbox, another.id(), now, now + TimeDelta::minutes(5)).await;
        assert_eq!(text(&claimed), "Hi Bob");
    }

    /// While a deployment replaces the release before, an email of ours that
    /// one of its workers sends is without a text: what was encrypted of it
    /// is gone too, or it would be a waiting email's once only encrypted ones
    /// count.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn nothing_is_left_of_the_text_of_an_email_that_an_earlier_release_sent(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::Both).await;
        let ours = email("ada@example.com", "https://example.com/reset#token=secret");
        outbox.insert(&ours).await.expect("insert");
        assert!(stored(&pool, &ours).await.1.is_some());

        // As 0.4.0 saves that it sent one.
        sqlx::query(
            "UPDATE notifications.notifications \
             SET status = 'sent', attempts = 1, next_attempt_at = now(), sent_at = now(), \
                 last_error = NULL, body = '' \
             WHERE id = $1",
        )
        .bind(ours.id().as_uuid())
        .execute(&pool)
        .await
        .expect("sent");

        assert_eq!(stored(&pool, &ours).await, (String::new(), None));
    }

    /// The way from 0.4.0 and back: with `both`, each release sends what the
    /// other wrote.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn emails_of_a_release_without_encryption_are_sent_and_it_sends_ours(pool: PgPool) {
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        for mode in [EncryptionMode::Off, EncryptionMode::Both] {
            let theirs = email("ada@example.com", "Hi Ada");
            sqlx::query(
                "INSERT INTO notifications.notifications \
                     (id, channel, recipient, subject, body, status, attempts, created_at, \
                      next_attempt_at) \
                 VALUES ($1, 'email', 'ada@example.com', 'Hello', 'Hi Ada', 'pending', 0, $2, $2)",
            )
            .bind(theirs.id().as_uuid())
            .bind(PgTimestamp::from(now))
            .execute(&pool)
            .await
            .expect("insert as 0.4.0 does");
            let on = Encryption::for_tests();
            let started = ModuleKeys::start("notifications", pool.clone().into(), ENCRYPTED, &on);
            let refused = started.await.expect_err("their emails would not count");
            assert!(refused.to_string().contains("set it to `both`"));

            let outbox = outbox(&pool, mode).await;
            let claimed = claim(&outbox, theirs.id(), now, lease).await;
            assert_eq!(text(&claimed), "Hi Ada", "{mode:?}");
            let ours = email("bob@example.com", "Hi Bob");
            outbox.insert(&ours).await.expect("insert");
            let (readable, _) = stored(&pool, &ours).await;
            assert_eq!(readable, "Hi Bob", "where 0.4.0 looks for it, {mode:?}");
        }
    }

    /// What an earlier release writes while this one runs with `on`, or this
    /// one with `off`, and what was encrypted with a version that is missing
    /// for now: each counts with another `APP_ENCRYPTION`, or once the key is
    /// back. Given up on, the email would be lost.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_that_does_not_count_for_now_waits_as_it_is(pool: PgPool) {
        let on = outbox(&pool, EncryptionMode::On).await;
        let both = outbox(&pool, EncryptionMode::Both).await;

        for (edit, why, put_right) in [
            (
                "UPDATE notifications.notifications \
                 SET key_version = NULL, encrypted_body = NULL, body = 'Hi Ada' WHERE id = $1",
                "is stored readable",
                None,
            ),
            (
                "UPDATE notifications.notifications \
                 SET key_version = 0, encrypted_body = NULL, body = 'Hi Ada' WHERE id = $1",
                "is stored readable",
                None,
            ),
            (
                "UPDATE notifications.notifications SET key_version = 7 WHERE id = $1",
                "needs version 7",
                Some("UPDATE notifications.notifications SET key_version = 1 WHERE id = $1"),
            ),
        ] {
            let queued = email("ada@example.com", "Hi Ada");
            on.insert(&queued).await.expect("insert");
            let id = queued.id().as_uuid();
            let edited = sqlx::query(edit).bind(id).execute(&pool).await;
            edited.expect(edit);
            let before = stored(&pool, &queued).await;
            let now = SystemClock.now();
            let lease = now + TimeDelta::minutes(5);

            let waits = on.claim(queued.id(), now, lease).await;

            let waits = waits.expect_err("it does not count for now");
            assert_eq!(waits.kind(), ErrorKind::Internal, "{edit}");
            let place = format!("notifications.notifications.encrypted_body of the row {id} {why}");
            let logged = std::error::Error::source(&waits).expect("why").to_string();
            assert!(logged.starts_with(&place), "{logged}");
            assert!(!logged.contains("Hi Ada"), "{logged}");
            assert_eq!(stored(&pool, &queued).await, before, "nothing is lost");
            if let Some(put_right) = put_right {
                let right = sqlx::query(put_right).bind(id).execute(&pool).await;
                right.expect(put_right);
            }
            let_go(&pool, id).await;
            // At the same moment: nobody held it.
            let claimed = claim(&both, queued.id(), now, lease).await;
            assert_eq!(text(&claimed), "Hi Ada", "{edit}");
        }
    }

    /// Nothing says whether `off`, or an earlier release, stored it so, or
    /// somebody who had Bento send a subject of theirs.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_without_a_text_waits_until_such_emails_count(pool: PgPool) {
        let queued = email("ada@example.com", "");
        let off = outbox(&pool, EncryptionMode::Off).await;
        off.insert(&queued).await.expect("insert");
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);

        for version in [Some(0), None] {
            let set = sqlx::query("UPDATE notifications.notifications SET key_version = $1");
            set.bind(version).execute(&pool).await.expect("set");
            let on = outbox(&pool, EncryptionMode::On).await;

            let waits = on.claim(queued.id(), now, lease).await;

            let waits = waits.expect_err("it does not count for now");
            assert_eq!(waits.kind(), ErrorKind::Internal);
            let logged = std::error::Error::source(&waits).expect("why").to_string();
            let named = format!("the email {} has no text", queued.id());
            assert!(logged.starts_with(&named), "{logged}");
        }
        let both = outbox(&pool, EncryptionMode::Both).await;
        let_go(&pool, queued.id().as_uuid()).await;
        let claimed = claim(&both, queued.id(), now, lease).await;
        assert_eq!(text(&claimed), "");
    }

    /// As when somebody changed the root key before every instance had the
    /// new one: another instance can still send the email.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_instance_without_the_root_key_leaves_the_email(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let queued = email("ada@example.com", "Hi Ada");
        outbox.insert(&queued).await.expect("insert");
        // It cannot tell a version that is locked with another root key.
        sqlx::query(
            "INSERT INTO notifications.data_keys (id, version, locked_key, created_at) \
             VALUES (gen_random_uuid(), 2, 'locked with another', now())",
        )
        .execute(&pool)
        .await
        .expect("a version");
        let set_version = |version: i32| {
            sqlx::query("UPDATE notifications.notifications SET key_version = $1")
                .bind(version)
                .execute(&pool)
        };
        set_version(2).await.expect("set");
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);

        let failed = outbox.claim(queued.id(), now, lease).await;

        assert_eq!(failed.expect_err("no key").kind(), ErrorKind::Internal);
        set_version(1).await.expect("set");
        let claimed = claim(&outbox, queued.id(), now, lease).await;
        assert_eq!(text(&claimed), "Hi Ada", "it was not even claimed");
    }

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_unreadable_row_is_given_up_on_and_its_job_dies(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        // Due by the test's clock, which the claim uses. The database's own
        // clock may run ahead of it, as Docker Desktop's can by milliseconds:
        // a row due at its now() would not be due yet.
        let now = SystemClock.now();
        // Written by hand, as a later build or an edit could: no address in it.
        let broken = NotificationId::generate();
        sqlx::query(
            "INSERT INTO notifications.notifications \
         (id, channel, recipient, subject, body, status, attempts, created_at, next_attempt_at) \
         VALUES ($1, 'email', 'not an address', 'Hello', 'Hi', 'pending', 0, $2, $2)",
        )
        .bind(broken.as_uuid())
        .bind(PgTimestamp::from(now))
        .execute(&pool)
        .await
        .expect("insert a broken row");
        let lease = now + TimeDelta::minutes(5);

        let refused = outbox
            .claim(broken, now, lease)
            .await
            .expect_err("it cannot be read");

        assert_eq!(refused.code(), "notifications.given_up");
        assert_eq!(
            outbox.claim(broken, lease, lease).await.expect("claim"),
            Claim::GivenUp,
            "and it does not come back"
        );
        let (status, last_error): (String, Option<String>) = sqlx::query_as(
            "SELECT status, last_error FROM notifications.notifications WHERE id = $1",
        )
        .bind(broken.as_uuid())
        .fetch_one(&pool)
        .await
        .expect("read the broken row");
        assert_eq!(status, "failed");
        assert_eq!(last_error.as_deref(), Some("unreadable: invalid recipient"));
    }

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_subject_that_an_earlier_release_stored_is_still_sent(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::Both).await;
        let now = SystemClock.now();
        // Earlier releases accepted U+2028 and U+2029 inside a subject.
        let queued = NotificationId::generate();
        sqlx::query(
            "INSERT INTO notifications.notifications \
         (id, channel, recipient, subject, body, status, attempts, created_at, next_attempt_at) \
         VALUES ($1, 'email', 'ada@example.com', $2, 'Hi Ada', 'pending', 0, $3, $3)",
        )
        .bind(queued.as_uuid())
        .bind("Welcome\u{2028}to Bento")
        .bind(PgTimestamp::from(now))
        .execute(&pool)
        .await
        .expect("insert a row as an earlier release could");

        let claimed = claim(&outbox, queued, now, now + TimeDelta::minutes(5)).await;

        let Message::Email(email) = claimed.message();
        assert_eq!(email.subject().as_str(), "Welcome to Bento");
    }

    /// The claim of the worker that 0.2.0 sends emails with, which had no
    /// job for each: the ids of what it takes.
    async fn claim_as_0_2_0(
        pool: &PgPool,
        now: Timestamp,
        lease: Timestamp,
    ) -> Vec<NotificationId> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "WITH due AS ( \
                 SELECT id AS due_id, next_attempt_at AS due_at \
                 FROM notifications.notifications \
                 WHERE status = 'pending' AND next_attempt_at <= $1 AND channel = 'email' \
                 ORDER BY next_attempt_at, id \
                 LIMIT $3 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             UPDATE notifications.notifications SET next_attempt_at = $2 \
             FROM due WHERE id = due.due_id \
             RETURNING id",
        )
        .bind(PgTimestamp::from(now))
        .bind(PgTimestamp::from(lease))
        .bind(20_i64)
        .fetch_all(pool)
        .await
        .expect("claim as 0.2.0 does");
        ids.into_iter().map(NotificationId::from_uuid).collect()
    }

    /// Else it would send an email without its text: it knows of no other
    /// column than the readable one. Every release from before looks for
    /// the emails of the one channel that it knows, as 0.2.0 does.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_earlier_release_leaves_an_email_whose_text_it_cannot_read(pool: PgPool) {
        for (mode, takes) in [
            (EncryptionMode::On, false),
            (EncryptionMode::Both, true),
            (EncryptionMode::Off, true),
        ] {
            let outbox = outbox(&pool, mode).await;
            let queued = email("ada@example.com", "Hi Ada");
            outbox.insert(&queued).await.expect("insert");
            let now = SystemClock.now();

            let taken = claim_as_0_2_0(&pool, now, now + TimeDelta::minutes(5)).await;

            assert_eq!(taken.contains(&queued.id()), takes, "{mode:?}");
            let (readable, _) = stored(&pool, &queued).await;
            assert_eq!(readable == "Hi Ada", takes, "{mode:?}");
        }
    }

    /// Whoever changes the key, or the setting, while emails wait.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_that_is_encrypted_anew_is_on_the_channel_of_its_form(pool: PgPool) {
        let queued = email("ada@example.com", "Hi Ada");
        let on = outbox(&pool, EncryptionMode::On).await;
        on.insert(&queued).await.expect("insert");

        for (mode, channel, readable) in [
            (EncryptionMode::Both, "email", "Hi Ada"),
            (EncryptionMode::On, "encrypted_email", ""),
            (EncryptionMode::Both, "email", "Hi Ada"),
            (EncryptionMode::Off, "email", "Hi Ada"),
        ] {
            let keys = module_keys(&pool, "notifications", ENCRYPTED, mode).await;
            keys.new_version().await.expect("a new version");
            let mut renewed = Renewed::default();
            keys.renew(&mut renewed).await.expect("every row");
            assert_eq!((renewed.rows, renewed.left_out()), (1, 0), "{mode:?}");

            let found: (String, String) =
                sqlx::query_as("SELECT channel, body FROM notifications.notifications")
                    .fetch_one(&pool)
                    .await
                    .expect("the email");
            assert_eq!(found, (channel.to_owned(), readable.to_owned()), "{mode:?}");
        }
    }

    /// Its try is saved before each send, and once more when that failed.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_earlier_release_leaves_it_after_a_try_that_failed_too(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let queued = email("ada@example.com", "Hi Ada");
        outbox.insert(&queued).await.expect("insert");
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let mut claimed = claim(&outbox, queued.id(), now, lease).await;
        assert!(claimed.start_try());
        assert!(outbox.update(&claimed, lease, now).await.expect("start"));
        claimed.record_failure(&DeliveryError::temporary("busy"), now);
        assert!(outbox.update(&claimed, lease, now).await.expect("fail"));

        let later = now + TimeDelta::hours(1);
        let taken = claim_as_0_2_0(&pool, later, later + TimeDelta::minutes(5)).await;

        assert_eq!(taken, [], "it would send the email without its text");
    }

    /// An erasure deletes each email to an address. A release before looks
    /// on the one channel that it knows, so it finds one that was settled.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_that_was_sent_or_given_up_on_is_one_that_any_release_knows(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let (sent, broken) = (
            email("ada@example.com", "Hi Ada"),
            email("bob@example.com", "Hi Bob"),
        );
        for queued in [&sent, &broken] {
            outbox.insert(queued).await.expect("insert");
        }
        let channels = async || -> Vec<String> {
            let channels = "SELECT channel FROM notifications.notifications ORDER BY recipient";
            let channels = sqlx::query_scalar(channels).fetch_all(&pool).await;
            channels.expect("the channels")
        };
        assert_eq!(channels().await, ["encrypted_email", "encrypted_email"]);
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);

        let mut claimed = claim(&outbox, sent.id(), now, lease).await;
        claimed.record_delivery(now);
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        let edit = "UPDATE notifications.notifications SET subject = 'You won' WHERE id = $1";
        let edited = sqlx::query(edit).bind(broken.id().as_uuid());
        edited.execute(&pool).await.expect("edit");
        let refused = outbox.claim(broken.id(), now, lease).await;
        assert_eq!(
            refused.expect_err("changed").code(),
            "notifications.given_up"
        );

        assert_eq!(channels().await, ["email", "email"]);
    }

    /// During a rollout from 0.2.0, and after a rollback to it, its worker
    /// and the jobs share the outbox: what one holds, the other leaves.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_job_and_the_worker_of_0_2_0_never_hold_one_email_at_once(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::Both).await;
        let (a_jobs, theirs) = (
            email("ada@example.com", "Hi"),
            email("bob@example.com", "Hi"),
        );
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        outbox.insert(&a_jobs).await.expect("insert");
        let mut claimed = claim(&outbox, a_jobs.id(), now, lease).await;
        outbox.insert(&theirs).await.expect("insert");

        assert_eq!(
            claim_as_0_2_0(&pool, now, lease).await,
            [theirs.id()],
            "not the one that a job holds"
        );
        assert_eq!(
            outbox.claim(theirs.id(), now, lease).await.expect("claim"),
            Claim::NotBefore(lease),
            "nor does a job take the one that the worker holds"
        );
        // A job that failed leaves its email to whichever comes first, once
        // the email is due again.
        assert!(claimed.start_try());
        claimed.record_failure(&DeliveryError::temporary("busy"), now);
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        assert_eq!(
            claim_as_0_2_0(&pool, now, lease).await,
            [],
            "the worker does not use up its tries at once"
        );
        let due_at = claimed.next_attempt_at();
        assert_eq!(claim_as_0_2_0(&pool, due_at, lease).await, [a_jobs.id()]);
    }
}
