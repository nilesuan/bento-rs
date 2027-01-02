//! What only the Postgres outbox can show: the columns it stores, that no
//! email's text is readable in them (ADR 0180), nor whom it is to and about
//! what (ADR 0184), rows that it did not write itself, what becomes of a try
//! when the database does not answer, and that a count stays quick
//! (ADR 0112). Ignored by default, like the contract's Postgres run, but for
//! what needs no database.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]

use std::time::Duration;

use kernel::{Clock, ErrorKind, SystemClock, TimeDelta, Timestamp};
use notifications_domain::{
    Claim, DeliveryError, Email, EmailAddress, EmailRecord, Message, Notification, NotificationId,
    NotificationRepository, NotificationStatus, Subject, WhichEmails,
};
use notifications_infrastructure::{ENCRYPTED, PgNotificationRepository};
use platform::{
    config::EncryptionMode,
    crypto::{Checked, Encryption, ModuleKeys, Renewed},
    database::{Database, PgTimestamp},
    testing::{
        encrypted_columns_are_there, is_readable_in, module_keys, that_finds_by_any_id,
        that_hardly_waits_for_locks, unread_module_keys,
    },
};
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};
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

    /// A session gives up on a lock sooner, which would cost an email its
    /// try, whoever has just signed up their email, and an erasure the time
    /// until its job is tried again: that waits for a send, which may take
    /// most of a minute.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_try_and_an_erasure_wait_for_as_long_as_they_say_themselves(pool: PgPool) {
        let outbox = outbox(&that_hardly_waits_for_locks(&pool), EncryptionMode::On).await;
        let lease = SystemClock.now() + TimeDelta::minutes(5);
        let mut emails = Vec::new();
        for to in ["ada@example.com", "bob@example.com", "eve@example.com"] {
            let email = email(to, "Hi");
            outbox.insert(&email).await.expect("insert");
            emails.push(email);
        }
        let [due, to_send, sent] = <[_; 3]>::try_from(emails).expect("three");
        claim(&outbox, to_send.id(), SystemClock.now(), lease).await;
        let mut sent = claim(&outbox, sent.id(), SystemClock.now(), lease).await;
        sent.record_delivery(SystemClock.now());
        let for_a_moment = || tokio::time::sleep(Duration::from_millis(500));
        let now = SystemClock.now();

        // As a migration does.
        let mut locking = pool.begin().await.expect("begin");
        sqlx::query("LOCK TABLE notifications.notifications")
            .execute(&mut *locking)
            .await
            .expect("lock");
        let new = email("dan@example.com", "Hi");
        let (queued, claimed, held, saved, ()) = tokio::join!(
            outbox.insert(&new),
            outbox.claim(due.id(), now, lease),
            outbox.hold_claimed(to_send.id(), lease, now, TimeDelta::zero()),
            outbox.update(&sent, lease, now),
            async {
                for_a_moment().await;
                locking.rollback().await.expect("rollback");
            }
        );
        queued.expect("it waits");
        assert!(matches!(claimed.expect("it waits"), Claim::Due(_)));
        assert!(saved.expect("it waits"));

        let sending = held.expect("it waits").expect("it may be sent");
        let (erased, ()) = tokio::join!(
            outbox.delete_addressed_to(
                Uuid::now_v7(),
                "bob@example.com",
                now + TimeDelta::seconds(1)
            ),
            async {
                for_a_moment().await;
                drop(sending);
            }
        );
        assert_eq!(erased.expect("it waits"), 1);
    }

    /// An erasure waits for a few seconds, goes on to its next step, and
    /// tries again later. Undone each time, this one would never end while her
    /// emails take long to send.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_deletion_that_nobody_waits_for_goes_through_once_the_send_has_ended(pool: PgPool) {
        let outbox = outbox(&that_hardly_waits_for_locks(&pool), EncryptionMode::On).await;
        let hers = email("ada@example.com", "Hi");
        outbox.insert(&hers).await.expect("insert");
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        claim(&outbox, hers.id(), now, lease).await;
        let held = outbox.hold_claimed(hers.id(), lease, now, TimeDelta::zero());
        let sending = held.await.expect("hold").expect("it may be sent");

        let until = now + TimeDelta::seconds(1);
        let erasing = outbox.delete_addressed_to(Uuid::now_v7(), "ada@example.com", until);
        let given_up = tokio::time::timeout(Duration::from_millis(500), erasing).await;
        assert!(given_up.is_err(), "it waits for the send");
        drop(sending);

        let emails = async || -> i64 {
            let emails = sqlx::query_scalar("SELECT count(*) FROM notifications.notifications");
            emails.fetch_one(&pool).await.expect("a count")
        };
        let until = tokio::time::Instant::now() + Duration::from_secs(5);
        while emails().await != 0 {
            assert!(tokio::time::Instant::now() < until, "it goes through");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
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
        // What the trigger writes is readable, which counts only so.
        let outbox = outbox(&pool, EncryptionMode::Off).await;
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
        let (body, sealed, needs_a_key, holds_one): (_, _, bool, bool) = sqlx::query_as(
            "SELECT body, encrypted_body, coalesce(key_version, 0) > 0, \
                    num_nonnulls(encrypted_body, encrypted_recipient, encrypted_subject, \
                                 encrypted_last_error) > 0 \
             FROM notifications.notifications WHERE id = $1",
        )
        .bind(notification.id().as_uuid())
        .fetch_one(pool)
        .await
        .expect("read the body");
        assert_eq!(needs_a_key, holds_one, "a value is there with its version");
        (body, sealed)
    }

    /// What an operator sees of the email.
    async fn shown(outbox: &PgNotificationRepository, id: NotificationId) -> EmailRecord {
        let found = outbox.latest(&WhichEmails::WithId(id), 20).await;
        let mut found = found.expect("the outbox");
        assert_eq!(found.len(), 1);
        found.remove(0)
    }

    /// Runs `sql`, which changes the row of `id`, or adds it.
    async fn edit(pool: &PgPool, sql: &'static str, id: NotificationId) {
        let edited = sqlx::query(sql).bind(id.as_uuid()).execute(pool).await;
        assert_eq!(edited.expect(sql).rows_affected(), 1, "{sql}");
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

    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn each_table_says_whose_rows_it_holds(pool: PgPool) {
        let tables = notifications_infrastructure::TABLES;
        platform::testing::tables_are_listed(&pool, "notifications", tables).await;
    }

    /// Whoever gets hold of the database, or of a backup, finds no link that
    /// signs somebody in, and nobody's address, nor what was written to them
    /// about. A mail server often repeats the address as it refuses it.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_is_readable_nowhere_in_its_row_from_first_to_last(pool: PgPool) {
        const TO: &str = "ada@example.com";
        const SUBJECT: &str = "Reset your password";
        const LINK: &str = "https://example.com/reset#token=secret";
        const REFUSAL: &str = "550 5.1.1 <ada@example.com>: no such mailbox";
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let holds_none = async |texts: &[&str], when: &str| {
            for text in texts {
                let is_there = is_readable_in(&pool, "notifications.notifications", text).await;
                assert!(!is_there, "{text}: {when}");
            }
        };
        let queued = email(TO, LINK);
        outbox.insert(&queued).await.expect("insert");
        holds_none(&[TO, SUBJECT, LINK], "as it waits").await;
        let (readable, sealed) = stored(&pool, &queued).await;
        assert_eq!(readable, "");
        assert_eq!(sealed.expect("encrypted").len(), 24 + LINK.len() + 16);

        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let mut claimed = claim(&outbox, queued.id(), now, lease).await;
        assert_eq!(claimed.message(), queued.message(), "as it was written");
        assert!(claimed.start_try());
        claimed.record_failure(&DeliveryError::temporary(REFUSAL), now);
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        holds_none(&[TO, SUBJECT, LINK, "no such mailbox"], "after a try").await;

        let now = claimed.next_attempt_at();
        let lease = now + TimeDelta::minutes(5);
        let mut claimed = claim(&outbox, queued.id(), now, lease).await;
        assert_eq!(claimed.message(), queued.message());
        assert_eq!(claimed.last_error(), Some(REFUSAL));
        claimed.record_failure(&DeliveryError::permanent(REFUSAL), now);
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        holds_none(&[TO, SUBJECT, LINK, "no such mailbox"], "given up on").await;

        let shown = shown(&outbox, queued.id()).await;
        assert_eq!(shown.to.as_deref(), Ok(TO));
        assert_eq!(shown.subject.as_deref(), Ok(SUBJECT));
        assert_eq!(shown.last_error, Some(Ok(REFUSAL.to_owned())));
    }

    /// Else whoever can change the database could have Bento send people a
    /// text of their own, from its own address, or have the link that signs
    /// somebody else in sent to themselves: they have an email with their own
    /// address, and with a text that they had it send.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_that_was_changed_in_the_database_is_not_sent(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let another = email("eve@example.com", "Hi Eve");
        outbox.insert(&another).await.expect("insert");
        let of_another = |column: &str| {
            format!(
                "UPDATE notifications.notifications SET {column} = \
                     (SELECT {column} FROM notifications.notifications \
                      WHERE account_id IS NULL AND status = 'pending' AND id <> $1 LIMIT 1) \
                 WHERE id = $1"
            )
        };
        let does_not_open = |column: &str, id| {
            format!(
                "notifications.notifications.{column} of the row {id} does not open with version 1"
            )
        };

        for (column, value, why) in [
            ("encrypted_body", Some("'click here'"), None),
            ("encrypted_body", None, None),
            ("encrypted_recipient", None, None),
            ("encrypted_subject", None, None),
            ("encrypted_body", Some("NULL"), Some("invalid body")),
            ("encrypted_subject", Some("NULL"), Some("invalid subject")),
            (
                "encrypted_recipient",
                Some("NULL"),
                Some("invalid recipient"),
            ),
        ] {
            let queued = email("ada@example.com", "Hi Ada").for_account(Some(Uuid::now_v7()));
            outbox.insert(&queued).await.expect("insert");
            let id = queued.id();
            let edit = value.map_or_else(
                || of_another(column),
                |value| {
                    format!(
                        "UPDATE notifications.notifications SET {column} = {value} WHERE id = $1"
                    )
                },
            );
            let edited = sqlx::query(AssertSqlSafe(edit.clone())).bind(id.as_uuid());
            edited.execute(&pool).await.expect("edit");

            let now = SystemClock.now();
            let refused = outbox.claim(id, now, now + TimeDelta::minutes(5));

            let refused = refused.await.expect_err("it does not count");
            assert_eq!(refused.code(), "notifications.given_up", "{edit}");
            let shown = shown(&outbox, id).await;
            assert_eq!(shown.status, NotificationStatus::Failed);
            let last_error = shown.last_error.expect("why").expect("it counts");
            let why = why.map_or_else(|| does_not_open(column, id), str::to_owned);
            assert!(
                last_error.starts_with(&format!("unreadable: {why}")),
                "{edit}: {last_error}"
            );
            // What opened is still there for whoever looks for the email.
            let was_the_address = column == "encrypted_recipient";
            assert_eq!(shown.to.is_err(), was_the_address, "{edit}: {:?}", shown.to);
            for text in ["click here", "Hi Ada", "eve@"] {
                assert!(!last_error.contains(text), "{last_error}");
            }
            assert_eq!(stored(&pool, &queued).await.1, None);
        }

        // What somebody puts where a readable value stood, beside what Bento
        // wrote, is not sent either. The database takes that for what a
        // release from before writes: the email waits, and a start says why.
        let put_there = "UPDATE notifications.notifications \
                         SET body = 'click here', subject = 'You won', \
                             recipient = 'ada@example.com' \
                         WHERE id = $1";
        edit(&pool, put_there, another.id()).await;
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let waits = outbox.claim(another.id(), now, lease).await;
        let waits = waits.expect_err("it does not count");
        let logged = std::error::Error::source(&waits).expect("why").to_string();
        assert!(logged.contains("is stored readable"), "{logged}");
        let on = Encryption::for_tests();
        let started = ModuleKeys::start("notifications", pool.clone().into(), ENCRYPTED, &on);
        let refused = started.await.expect_err("a start says so").to_string();
        assert!(refused.contains("notifications.notifications"), "{refused}");
        // Nor does it count where the database lets it be.
        let trusts = "ALTER TABLE notifications.notifications \
                      DISABLE TRIGGER notifications_drop_the_value_before";
        sqlx::query(trusts).execute(&pool).await.expect(trusts);
        let another = email("eve@example.com", "Hi Eve");
        outbox.insert(&another).await.expect("insert");
        edit(&pool, put_there, another.id()).await;
        let now = SystemClock.now();
        let claimed = claim(&outbox, another.id(), now, now + TimeDelta::minutes(5)).await;
        assert_eq!(claimed.message(), another.message());
    }

    /// The text of an email with the id `id`, as an error names one that does
    /// not open.
    fn the_text_of(id: NotificationId) -> String {
        format!(
            "notifications.notifications.encrypted_body of the row {id} does not open with \
             version 1"
        )
    }

    /// Whatever keys look at the rows, one does not count, which they name
    /// with `why`.
    async fn one_is_named(keys: &ModuleKeys, why: &str) {
        let mut checked = Checked::default();
        keys.check_rows(&mut checked).await.expect("a look");
        assert_eq!(checked.do_not_count(), 1);
        for broken in checked.broken {
            assert!(broken.to_string().starts_with(why), "{broken}");
            assert!(!broken.counts_until_on, "nor does it count now");
        }
    }

    /// Nobody gets the text of `queued`, and it is gone from its row, which
    /// says `why`.
    async fn is_given_up(
        pool: &PgPool,
        outbox: &PgNotificationRepository,
        queued: &Notification,
        why: &str,
    ) {
        let now = SystemClock.now();
        let refused = outbox.claim(queued.id(), now, now + TimeDelta::minutes(5));
        let refused = refused.await.expect_err("nobody gets the text");
        assert_eq!(refused.code(), "notifications.given_up", "{why}");
        let last_error = shown(outbox, queued.id()).await.last_error;
        let last_error = last_error.expect("why").expect("it counts");
        let expected = format!("unreadable: {why}");
        assert!(last_error.starts_with(&expected), "{last_error}");
        assert_eq!(stored(pool, queued).await, (String::new(), None));
        let gone = "DELETE FROM notifications.notifications WHERE id = $1";
        edit(pool, gone, queued.id()).await;
    }

    /// Else whoever changes the address of an email that waits with somebody's
    /// link gets the link once an operator sets `both` or `off`, or has every
    /// row written anew with either. A start that finds something readable
    /// with `on` tells the operator to do so.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_text_that_is_encrypted_alone_goes_to_no_address_that_somebody_put_there(
        pool: PgPool,
    ) {
        let on = outbox(&pool, EncryptionMode::On).await;
        for mode in [EncryptionMode::Both, EncryptionMode::Off] {
            let outbox = outbox(&pool, mode).await;
            let keys = module_keys(&pool, "notifications", ENCRYPTED, mode).await;
            for (sql, broken) in [
                (
                    "UPDATE notifications.notifications SET recipient = 'eve@example.com' \
                     WHERE id = $1",
                    None,
                ),
                (
                    "UPDATE notifications.notifications \
                     SET recipient = 'eve@example.com', subject = 'Hello' WHERE id = $1",
                    None,
                ),
                (
                    "UPDATE notifications.notifications SET subject = 'Hello' WHERE id = $1",
                    None,
                ),
                // Beside something that only looks encrypted.
                (
                    "UPDATE notifications.notifications \
                     SET recipient = 'eve@example.com', encrypted_recipient = '\\x00' \
                     WHERE id = $1",
                    Some("encrypted_recipient"),
                ),
                (
                    "UPDATE notifications.notifications \
                     SET subject = 'Hello', encrypted_subject = '\\x00' WHERE id = $1",
                    Some("encrypted_subject"),
                ),
            ] {
                let queued = email("ada@example.com", "Hi Ada");
                on.insert(&queued).await.expect("insert");
                let id = queued.id();
                edit(&pool, sql, id).await;
                let before = stored(&pool, &queued).await;
                let the_text = the_text_of(id);
                let the_other = broken.map(|column| the_text.replace("encrypted_body", column));
                // With `off`, nobody goes by what is encrypted there.
                let why = the_other.as_ref().filter(|_| mode == EncryptionMode::Both);
                let why = why.unwrap_or(&the_text);

                let mut renewed = Renewed::default();
                keys.renew(&mut renewed).await.expect("over every row");
                let left: Vec<String> = renewed.left.iter().map(ToString::to_string).collect();
                assert_eq!(left.len(), 1, "{sql}, {mode:?}");
                assert!(left.concat().starts_with(why), "{sql}, {mode:?}: {left:?}");
                one_is_named(&keys, the_other.as_ref().unwrap_or(&the_text)).await;
                assert_eq!(stored(&pool, &queued).await, before, "it waits as it is");
                is_given_up(&pool, &outbox, &queued, why).await;
            }
        }
    }

    /// Nor does it where the module itself has encrypted that address. Who can
    /// write to the database, and has no key, keeps the text of Ada's email,
    /// makes its row look like one of 0.4.0 to Eve, and once a worker or a
    /// command with `both` has encrypted that, puts the text back.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_text_that_is_put_back_goes_to_no_address_that_was_encrypted_since(pool: PgPool) {
        const ALL: [EncryptionMode; 3] = [
            EncryptionMode::On,
            EncryptionMode::Both,
            EncryptionMode::Off,
        ];
        let on = outbox(&pool, EncryptionMode::On).await;
        let both = outbox(&pool, EncryptionMode::Both).await;
        for (theirs, by_a_worker, sent_with) in [
            (
                "UPDATE notifications.notifications \
              SET channel = 'email', recipient = 'eve@example.com', \
                  subject = 'Reset your password', body = 'x', encrypted_body = NULL, \
                  key_version = NULL WHERE id = $1",
                true,
                EncryptionMode::On,
            ),
            (
                "UPDATE notifications.notifications \
              SET channel = 'email', recipient = 'eve@example.com', \
                  subject = 'Reset your password', body = 'x', encrypted_body = NULL, \
                  key_version = NULL WHERE id = $1",
                false,
                EncryptionMode::On,
            ),
            (
                "UPDATE notifications.notifications \
              SET channel = 'email', recipient = 'ada@example.com', \
                  subject = 'Your receipt', body = 'x', encrypted_body = NULL, \
                  key_version = NULL WHERE id = $1",
                true,
                EncryptionMode::On,
            ),
            (
                "UPDATE notifications.notifications \
              SET channel = 'email', recipient = 'eve@example.com', \
                  subject = 'Your receipt', body = 'x', encrypted_body = NULL, \
                  key_version = NULL WHERE id = $1",
                true,
                EncryptionMode::Both,
            ),
        ] {
            let queued = email("ada@example.com", "https://example.com/reset#token=hers");
            on.insert(&queued).await.expect("insert");
            let id = queued.id();
            let (_, kept) = stored(&pool, &queued).await;
            edit(&pool, theirs, id).await;
            if by_a_worker {
                let now = SystemClock.now();
                let lease = now + TimeDelta::minutes(5);
                let mut tried = claim(&both, id, now, lease).await;
                assert!(tried.start_try());
                tried.record_failure(&DeliveryError::temporary("not now"), now);
                assert!(both.update(&tried, lease, now).await.expect("update"));
            } else {
                let mut renewed = Renewed::default();
                let keys = module_keys(&pool, "notifications", ENCRYPTED, EncryptionMode::Both);
                keys.await.renew(&mut renewed).await.expect("every row");
                assert_eq!(renewed.rows, 1);
            }
            let encrypted = "UPDATE notifications.notifications \
                             SET body = '', channel = 'encrypted_email', encrypted_body = $2, \
                                 next_attempt_at = created_at \
                             WHERE id = $1 AND num_nulls(encrypted_recipient, encrypted_subject) = 0";
            let put_back = sqlx::query(encrypted).bind(id.as_uuid()).bind(kept);
            let put_back = put_back.execute(&pool).await.expect("put back");
            assert_eq!(put_back.rows_affected(), 1);

            for mode in ALL {
                let keys = module_keys(&pool, "notifications", ENCRYPTED, mode).await;
                one_is_named(&keys, &the_text_of(id)).await;
            }
            let outbox = outbox(&pool, sent_with).await;
            is_given_up(&pool, &outbox, &queued, &the_text_of(id)).await;
        }
    }

    /// As a build of 0.5.0 leaves an email that encrypted its text alone, tied
    /// to the address and the subject beside it.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_whose_text_alone_is_encrypted_is_sent_and_written_anew(pool: PgPool) {
        let on = outbox(&pool, EncryptionMode::On).await;
        for mode in [EncryptionMode::Both, EncryptionMode::Off] {
            let (outbox, keys) = (
                outbox(&pool, mode).await,
                module_keys(&pool, "notifications", ENCRYPTED, mode).await,
            );
            let (tried, renewed) = (email("ada@example.com", "1"), email("ada@example.com", "2"));
            for queued in [&tried, &renewed] {
                on.insert(queued).await.expect("insert");
                let readable = "UPDATE notifications.notifications \
                                SET recipient = 'ada@example.com', encrypted_recipient = NULL, \
                                    recipient_fingerprint = NULL, \
                                    subject = 'Reset your password', encrypted_subject = NULL \
                                WHERE id = $1";
                edit(&pool, readable, queued.id()).await;
                let (body, sealed) = stored(&pool, queued).await;
                assert!(body.is_empty() && sealed.is_some(), "it is encrypted alone");
            }

            let now = SystemClock.now();
            let lease = now + TimeDelta::minutes(5);
            let mut claimed = claim(&outbox, tried.id(), now, lease).await;
            assert_eq!(claimed.message(), tried.message(), "{mode:?}");
            assert!(claimed.start_try());
            claimed.record_failure(&DeliveryError::temporary("not now"), now);
            assert!(outbox.update(&claimed, lease, now).await.expect("update"));
            let due_at = claimed.next_attempt_at();
            let mut anew = Renewed::default();
            keys.renew(&mut anew).await.expect("every row");
            assert_eq!((anew.rows, anew.left_out()), (1, 0), "{mode:?}");
            for queued in [&tried, &renewed] {
                assert_eq!(stored(&pool, queued).await.0, text(queued), "a copy again");
                let lease = due_at + TimeDelta::minutes(5);
                let claimed = claim(&outbox, queued.id(), due_at, lease).await;
                assert_eq!(claimed.message(), queued.message(), "{mode:?}");
                let gone = "DELETE FROM notifications.notifications WHERE id = $1";
                edit(&pool, gone, queued.id()).await;
            }
        }
    }

    /// Whoever has an email next.
    #[derive(Debug, Clone, Copy)]
    enum Next {
        Release0_4_0,
        /// This one, with `APP_ENCRYPTION` set to that.
        With(EncryptionMode),
    }

    /// Whatever each release and each setting leaves of an email counts with
    /// the next, in the orders of the guide: from 0.4.0 to `on`, back, and
    /// there again. An empty text is one too.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_counts_with_whoever_has_it_next(pool: PgPool) {
        use Next::{Release0_4_0, With};
        const ON: Next = With(EncryptionMode::On);
        const BOTH: Next = With(EncryptionMode::Both);
        const OFF: Next = With(EncryptionMode::Off);
        let both = module_keys(&pool, "notifications", ENCRYPTED, EncryptionMode::Both).await;
        for (way, text) in [
            ([BOTH, Release0_4_0, BOTH, ON, BOTH, Release0_4_0], "Hi Ada"),
            ([BOTH, Release0_4_0, BOTH, ON, BOTH, Release0_4_0], ""),
            ([Release0_4_0, OFF, BOTH, ON, BOTH, OFF], "Hi Ada"),
            ([ON, BOTH, Release0_4_0, OFF, BOTH, ON], "Hi Ada"),
        ] {
            let queued = email("ada@example.com", text);
            let writer = match way[0] {
                With(mode) => mode,
                Release0_4_0 => EncryptionMode::Off,
            };
            outbox(&pool, writer)
                .await
                .insert(&queued)
                .await
                .expect("insert");
            let mut due_at = SystemClock.now();
            for next in way {
                let lease = due_at + TimeDelta::minutes(5);
                match next {
                    Release0_4_0 => {
                        let answer = Some("its answer");
                        let read = try_as_0_4_0(&pool, queued.id(), due_at, answer).await;
                        assert_eq!((&*read.0, &*read.2), ("ada@example.com", text));
                        due_at += TimeDelta::minutes(1);
                    }
                    With(mode) => {
                        let outbox = outbox(&pool, mode).await;
                        let mut tried = claim(&outbox, queued.id(), due_at, lease).await;
                        assert_eq!(tried.message(), queued.message(), "{next:?} in {way:?}");
                        assert!(tried.start_try());
                        tried.record_failure(&DeliveryError::temporary("our answer"), due_at);
                        let saved = outbox.update(&tried, lease, due_at).await;
                        assert!(saved.expect("update"), "{next:?} in {way:?}");
                        due_at = tried.next_attempt_at();
                    }
                }
                let mut checked = Checked::default();
                both.check_rows(&mut checked).await.expect("a look");
                assert_eq!(checked.broken, [], "after {next:?} in {way:?}");
            }
            let mut renewed = Renewed::default();
            both.renew(&mut renewed).await.expect("every row");
            assert_eq!(renewed.left_out(), 0, "{way:?}");
            let gone = "DELETE FROM notifications.notifications WHERE id = $1";
            edit(&pool, gone, queued.id()).await;
        }
    }

    /// Whoever can create an operator in the database chooses which row a
    /// query finds. An email in the place of another is neither sent for it,
    /// again and again, nor shown to who asked for the other.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_that_was_not_asked_for_is_neither_sent_nor_shown(pool: PgPool) {
        let honest = outbox(&pool, EncryptionMode::On).await;
        let (asked, other) = (
            email("ada@example.com", "Hi Ada"),
            email("bob@example.com", "Hi Bob"),
        );
        for queued in [&asked, &other] {
            honest.insert(queued).await.expect("insert");
        }
        let lied_to = that_finds_by_any_id(&pool, other.id().as_uuid()).await;
        let lied_to = outbox(&lied_to, EncryptionMode::On).await;
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);

        let refusals = [
            lied_to.claim(asked.id(), now, lease).await.map(|_| ()),
            lied_to
                .latest(&WhichEmails::WithId(asked.id()), 20)
                .await
                .map(|_| ()),
        ];

        for refused in refusals {
            let refused = refused.expect_err("an email that nobody asked for");
            let why = std::error::Error::source(&refused).expect("why");
            let asked = "a query for rows of notifications.notifications by their ids gave one \
                         that it did not ask for";
            assert!(why.to_string().starts_with(asked), "{why}");
        }
        // Nobody holds either.
        for queued in [&asked, &other] {
            let claimed = claim(&honest, queued.id(), now, lease).await;
            assert_eq!(claimed.message(), queued.message());
        }
    }

    /// Nor does it hold an email up: whoever wrote it could delete the email
    /// just as well.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_error_that_does_not_count_stops_no_email(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        for sql in [
            "UPDATE notifications.notifications SET last_error = 'busy' WHERE id = $1",
            "UPDATE notifications.notifications SET encrypted_last_error = 'x' WHERE id = $1",
        ] {
            let queued = email("ada@example.com", "Hi Ada");
            outbox.insert(&queued).await.expect("insert");
            edit(&pool, sql, queued.id()).await;
            let said = shown(&outbox, queued.id()).await.last_error;
            assert!(said.is_some_and(|said| said.is_err()), "{sql}");

            let now = SystemClock.now();
            let lease = now + TimeDelta::minutes(5);
            let mut claimed = claim(&outbox, queued.id(), now, lease).await;

            assert_eq!(claimed.message(), queued.message(), "{sql}");
            assert_eq!(claimed.last_error(), None, "{sql}");
            claimed.record_delivery(now);
            assert!(outbox.update(&claimed, lease, now).await.expect("update"));
            assert_eq!(shown(&outbox, queued.id()).await.last_error, None, "{sql}");
        }
    }

    /// As 0.4.0 stores one, to Ada: all of it readable, about no account.
    const AS_0_4_0: &str = "INSERT INTO notifications.notifications \
             (id, channel, recipient, subject, body, status, attempts, created_at, \
              next_attempt_at) \
         VALUES ($1, 'email', 'Ada@Example.com', 'Hello', 'Hi Ada', 'pending', 0, now(), now())";

    /// The way from 0.4.0 and back: with `both`, each release sends what the
    /// other wrote, and finds it by its address.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn emails_of_a_release_without_encryption_are_sent_and_it_sends_ours(pool: PgPool) {
        for mode in [EncryptionMode::Off, EncryptionMode::Both] {
            let theirs = NotificationId::generate();
            edit(&pool, AS_0_4_0, theirs).await;
            let on = Encryption::for_tests();
            let started = ModuleKeys::start("notifications", pool.clone().into(), ENCRYPTED, &on);
            let refused = started.await.expect_err("their emails would not count");
            assert!(refused.to_string().contains("set it to `both`"));

            let outbox = outbox(&pool, mode).await;
            let now = SystemClock.now() + TimeDelta::seconds(1);
            let lease = now + TimeDelta::minutes(5);
            let mut claimed = claim(&outbox, theirs, now, lease).await;
            let Message::Email(read) = claimed.message();
            let read = (read.to().as_str(), read.subject().as_str(), read.body());
            assert_eq!(read, ("Ada@Example.com", "Hello", "Hi Ada"), "{mode:?}");
            // From its first try on, it is stored as ours are.
            assert!(claimed.start_try());
            assert!(outbox.update(&claimed, lease, now).await.expect("update"));
            let ours = email("bob@example.com", "Hi Bob");
            outbox.insert(&ours).await.expect("insert");
            for id in [theirs, ours.id()] {
                let (is_readable, is_encrypted): (bool, bool) = sqlx::query_as(
                    "SELECT channel = 'email' AND recipient <> '' AND subject <> '' AND body <> '', \
                            encrypted_recipient IS NOT NULL AND encrypted_subject IS NOT NULL \
                                AND recipient_fingerprint IS NOT NULL \
                                AND encrypted_body IS NOT NULL \
                     FROM notifications.notifications WHERE id = $1",
                )
                .bind(id.as_uuid())
                .fetch_one(&pool)
                .await
                .expect("the row");
                assert!(is_readable, "where 0.4.0 looks for it, {mode:?}");
                assert_eq!(is_encrypted, mode == EncryptionMode::Both);
            }

            let another = NotificationId::generate();
            edit(&pool, AS_0_4_0, another).await;
            let until = SystemClock.now() + TimeDelta::seconds(1);
            let erased = outbox.delete_addressed_to(Uuid::now_v7(), "ada@example.com", until);
            assert_eq!(erased.await.expect("erase"), 2, "{mode:?}");
        }
    }

    /// One try at sending the email `id`, as a worker of 0.4.0 makes it, with
    /// its own statements: it claims the email, counts the try, and saves
    /// that it `failed`, or that it sent the email. Returns what it sent:
    /// whom to, the subject and the text.
    async fn try_as_0_4_0(
        pool: &PgPool,
        id: NotificationId,
        now: Timestamp,
        failed: Option<&str>,
    ) -> (String, String, String) {
        let lease = now + TimeDelta::minutes(5);
        let (to, subject, body, attempts, last_error): (_, _, String, i32, Option<String>) =
            sqlx::query_as(
                "WITH due AS ( \
                     SELECT id AS due_id FROM notifications.notifications \
                     WHERE id = $1 AND status = 'pending' AND next_attempt_at <= $2 \
                       AND channel = 'email' \
                     FOR UPDATE SKIP LOCKED \
                 ) \
                 UPDATE notifications.notifications SET next_attempt_at = $3 \
                 FROM due WHERE id = due.due_id \
                 RETURNING recipient, subject, body, attempts, last_error",
            )
            .bind(id.as_uuid())
            .bind(PgTimestamp::from(now))
            .bind(PgTimestamp::from(lease))
            .fetch_one(pool)
            .await
            .expect("0.4.0 claims it");
        let save = async |status: &str, last_error: Option<&str>, due: Timestamp, body: &str| {
            let saved = sqlx::query(
                "UPDATE notifications.notifications \
                 SET status = $2, attempts = $3, last_error = $4, next_attempt_at = $5, \
                     sent_at = $6, body = $9 \
                 WHERE id = $1 AND status = 'pending' AND next_attempt_at = $7 \
                   AND next_attempt_at > GREATEST($8, clock_timestamp())",
            )
            .bind(id.as_uuid())
            .bind(status)
            .bind(attempts + 1)
            .bind(last_error)
            .bind(PgTimestamp::from(due))
            .bind((status == "sent").then_some(PgTimestamp::from(now)))
            .bind(PgTimestamp::from(lease))
            .bind(PgTimestamp::from(now))
            .bind(body)
            .execute(pool)
            .await;
            assert_eq!(saved.expect("0.4.0 saves it").rows_affected(), 1);
        };
        save("pending", last_error.as_deref(), lease, &body).await;
        match failed {
            Some(error) => {
                let due = now + TimeDelta::minutes(1);
                save("pending", Some(error), due, &body).await;
            }
            None => save("sent", None, lease, "").await,
        }
        (to, subject, body)
    }

    /// Its worker writes what the mail server answered where it always did,
    /// beside what this release encrypted, and takes the text and the last
    /// answer out of an email that it sent. What was encrypted of them is
    /// gone then too. Else it would count again as soon as only encrypted
    /// values do: an operator would look for why a sent email failed.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_a_release_before_made_of_our_emails_counts_and_comes_to_on(pool: PgPool) {
        let both = outbox(&pool, EncryptionMode::Both).await;
        let (waits, sent, sent_at_once) = (
            email("ada@example.com", "Hi Ada"),
            email("bob@example.com", "Hi Bob"),
            email("cy@example.com", "Hi Cy"),
        );
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let mut due_at = now;
        for queued in [&waits, &sent, &sent_at_once] {
            both.insert(queued).await.expect("insert");
        }
        for queued in [&waits, &sent] {
            let mut tried = claim(&both, queued.id(), now, lease).await;
            assert!(tried.start_try());
            tried.record_failure(&DeliveryError::temporary("our answer"), now);
            assert!(both.update(&tried, lease, now).await.expect("update"));
            due_at = tried.next_attempt_at();
        }
        let its_own = NotificationId::generate();
        edit(&pool, AS_0_4_0, its_own).await;

        let read = try_as_0_4_0(&pool, waits.id(), due_at, Some("its answer")).await;

        let ours = ["ada@example.com", "Reset your password", "Hi Ada"].map(str::to_owned);
        assert_eq!(<[_; 3]>::from(read), ours, "it sends what we wrote");
        for id in [sent.id(), sent_at_once.id(), its_own] {
            try_as_0_4_0(&pool, id, due_at, None).await;
        }
        let as_it_left_them = async |outbox: &PgNotificationRepository, when: &str| {
            let failing = outbox.latest(&WhichEmails::Failing, 20).await;
            let failing: Vec<_> = failing
                .expect("the outbox")
                .into_iter()
                .map(|email| (email.id, email.last_error))
                .collect();
            let its_answer = Some(Ok("its answer".to_owned()));
            assert_eq!(failing, [(waits.id(), its_answer)], "{when}");
            for sent in [&sent, &sent_at_once] {
                assert_eq!(stored(&pool, sent).await.0, "", "{when}");
                let shown = shown(outbox, sent.id()).await;
                assert_eq!(shown.status, NotificationStatus::Sent, "{when}");
            }
        };
        as_it_left_them(&both, "at once").await;
        for sent in [&sent, &sent_at_once] {
            assert_eq!(stored(&pool, sent).await.1, None, "no text is left");
        }
        for mode in [EncryptionMode::Both, EncryptionMode::On] {
            let keys = module_keys(&pool, "notifications", ENCRYPTED, mode).await;
            let mut renewed = Renewed::default();
            keys.renew(&mut renewed).await.expect("every row");
            assert_eq!(renewed.left_out(), 0, "{mode:?}");
            as_it_left_them(&outbox(&pool, mode).await, &format!("{mode:?}")).await;
        }

        let on = outbox(&pool, EncryptionMode::On).await;
        for text in ["example.com", "answer", "Hi Ada", "Hi Bob", "Hi Cy"] {
            let is_there = is_readable_in(&pool, "notifications.notifications", text).await;
            assert!(!is_there, "{text}");
        }
        assert_eq!(
            shown(&on, sent.id()).await.to.as_deref(),
            Ok("bob@example.com")
        );
        let due_at = due_at + TimeDelta::minutes(1);
        let again = claim(&on, waits.id(), due_at, due_at + TimeDelta::minutes(5)).await;
        assert_eq!(again.message(), waits.message(), "it is sent all the same");
        assert_eq!(again.attempts(), 2, "each release has tried once");
        // The one that it both wrote and sent is found too.
        let shown = shown(&on, its_own).await;
        assert_eq!(shown.to.as_deref(), Ok("Ada@Example.com"));
        assert_eq!(shown.status, NotificationStatus::Sent);
        let until = SystemClock.now() + TimeDelta::seconds(1);
        let erased = on.delete_addressed_to(Uuid::now_v7(), "ada@example.com", until);
        assert_eq!(erased.await.expect("erase"), 2);
    }

    /// So it goes for each value that changes where it is readable, as when
    /// an operator puts an address right: with what finds the email by the
    /// one before, and without the values that did not change. What is
    /// encrypted of the text opens beside the address before alone, so the
    /// readable text goes to the new one.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_value_that_changes_where_it_is_readable_is_encrypted_no_more(pool: PgPool) {
        let both = outbox(&pool, EncryptionMode::Both).await;
        let queued = email("ada@example.com", "Hi Ada");
        both.insert(&queued).await.expect("insert");
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let mut tried = claim(&both, queued.id(), now, lease).await;
        tried.record_failure(&DeliveryError::temporary("busy"), now);
        assert!(both.update(&tried, lease, now).await.expect("update"));
        // The columns that hold something encrypted, and the row's version.
        let encrypted = async |email: &Notification| -> (Vec<String>, Option<i32>) {
            let found = sqlx::query_as(
                "SELECT ARRAY(SELECT name FROM jsonb_each_text(to_jsonb(stored)) AS held (name, value) \
                              WHERE value IS NOT NULL \
                                AND (name LIKE 'encrypted%' OR name LIKE '%fingerprint') \
                              ORDER BY name), \
                        key_version \
                 FROM notifications.notifications AS stored WHERE id = $1",
            );
            let found = found.bind(email.id().as_uuid());
            found.fetch_one(&pool).await.expect("the email")
        };
        let mut left = vec![
            "encrypted_body",
            "encrypted_last_error",
            "encrypted_recipient",
            "encrypted_subject",
            "recipient_fingerprint",
        ];
        assert_eq!(encrypted(&queued).await, (names(&left), Some(1)));

        for (sql, gone) in [
            (
                "UPDATE notifications.notifications SET recipient = 'bob@example.com' \
                 WHERE id = $1",
                &[
                    "encrypted_body",
                    "encrypted_recipient",
                    "recipient_fingerprint",
                ][..],
            ),
            (
                "UPDATE notifications.notifications SET subject = 'Hello' WHERE id = $1",
                &["encrypted_subject"],
            ),
            (
                "UPDATE notifications.notifications SET last_error = NULL WHERE id = $1",
                &["encrypted_last_error"],
            ),
        ] {
            edit(&pool, sql, queued.id()).await;

            left.retain(|name| !gone.contains(name));
            // Without a value that needs the key, it needs no version of it.
            let version = (!left.is_empty()).then_some(1);
            assert_eq!(encrypted(&queued).await, (names(&left), version), "{sql}");
        }

        for (address, count) in [("ada@example.com", 0), ("bob@example.com", 1)] {
            let to = EmailAddress::parse(address).expect("valid address");
            let found = both.latest(&WhichEmails::To(to), 20).await;
            assert_eq!(found.expect("the outbox").len(), count, "{address}");
        }
        let due_at = tried.next_attempt_at();
        let claimed = claim(&both, queued.id(), due_at, due_at + TimeDelta::minutes(5)).await;
        let Message::Email(sent) = claimed.message();
        let read = (sent.to().as_str(), sent.subject().as_str(), sent.body());
        assert_eq!(read, ("bob@example.com", "Hello", "Hi Ada"));

        let other = email("ada@example.com", "Hi Ada");
        both.insert(&other).await.expect("insert");
        let sql = "UPDATE notifications.notifications SET body = 'Hi, Ada' WHERE id = $1";
        edit(&pool, sql, other.id()).await;
        let left = [
            "encrypted_recipient",
            "encrypted_subject",
            "recipient_fingerprint",
        ];
        assert_eq!(encrypted(&other).await, (names(&left), Some(1)));

        // None opens with another version of the key than its own.
        let other = email("ada@example.com", "Hi Ada");
        both.insert(&other).await.expect("insert");
        let sql = "UPDATE notifications.notifications SET key_version = 2 WHERE id = $1";
        edit(&pool, sql, other.id()).await;
        assert_eq!(encrypted(&other).await, (vec![], None));
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    /// With `off`, a row says that nothing in it is encrypted, and goes on to
    /// say so, or this release would take it for one from before.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_that_was_never_encrypted_says_so_whoever_tries_it(pool: PgPool) {
        let off = outbox(&pool, EncryptionMode::Off).await;
        let queued = email("ada@example.com", "Hi Ada");
        off.insert(&queued).await.expect("insert");
        let now = SystemClock.now();

        try_as_0_4_0(&pool, queued.id(), now, Some("busy")).await;

        let version: Option<i32> =
            sqlx::query_scalar("SELECT key_version FROM notifications.notifications")
                .fetch_one(&pool)
                .await
                .expect("the email");
        assert_eq!(version, Some(0));
        let shown = shown(&off, queued.id()).await;
        assert_eq!(shown.last_error, Some(Ok("busy".to_owned())));
    }

    /// Saves what a try made of the email, as a build of `main` from between
    /// ADR 0180 and ADR 0184 does, with its own statement. Of all that is
    /// encrypted it knows the text alone, and `key_version`: it takes both out
    /// once nothing will send the email again.
    async fn save_as_before_adr_0184(
        pool: &PgPool,
        tried: &Notification,
        lease: Timestamp,
        now: Timestamp,
    ) {
        let status = match tried.status() {
            NotificationStatus::Pending => "pending",
            NotificationStatus::Sent => "sent",
            NotificationStatus::Failed => "failed",
        };
        let saved = sqlx::query(
            "UPDATE notifications.notifications \
             SET status = $2, attempts = $3, last_error = $4, next_attempt_at = $5, sent_at = $6, \
                 body = CASE WHEN $9 THEN '' ELSE body END, \
                 encrypted_body = CASE WHEN $9 THEN NULL ELSE encrypted_body END, \
                 key_version = CASE WHEN $9 THEN NULL ELSE key_version END, \
                 channel = CASE WHEN $9 THEN 'email' ELSE channel END \
             WHERE id = $1 AND status = 'pending' AND next_attempt_at = $7 \
               AND next_attempt_at > GREATEST($8, clock_timestamp())",
        )
        .bind(tried.id().as_uuid())
        .bind(status)
        .bind(i32::try_from(tried.attempts()).expect("a few"))
        .bind(tried.last_error())
        .bind(PgTimestamp::from(tried.next_attempt_at()))
        .bind(tried.sent_at().map(PgTimestamp::from))
        .bind(PgTimestamp::from(lease))
        .bind(PgTimestamp::from(now))
        .bind(tried.status() != NotificationStatus::Pending)
        .execute(pool)
        .await;
        assert_eq!(saved.expect("it saves the try").rows_affected(), 1);
    }

    /// Gives up on the email `id`, as the claim of that build does with one
    /// that it cannot read, with its own statement.
    async fn give_up_as_before_adr_0184(
        pool: &PgPool,
        id: NotificationId,
        why: &str,
        lease: Timestamp,
    ) {
        let given_up = sqlx::query(
            "UPDATE notifications.notifications \
                     SET status = 'failed', last_error = $2, body = '', \
                         encrypted_body = NULL, key_version = NULL, channel = 'email' \
                     WHERE id = $1 AND status = 'pending' AND next_attempt_at = $3 \
                       AND next_attempt_at > clock_timestamp()",
        )
        .bind(id.as_uuid())
        .bind(why)
        .bind(PgTimestamp::from(lease))
        .execute(pool)
        .await;
        assert_eq!(given_up.expect("it gives up").rows_affected(), 1);
    }

    /// A build of `main` from between ADR 0180 and ADR 0184 takes
    /// `key_version` out of a row, and leaves what it does not know of there:
    /// whom the email was to, its subject and the last error, which nothing
    /// opens without it. They are readable too while this one has `both`, so
    /// they still count, whatever the other made of the email: an operator
    /// sees it, a deleted person's goes with them, and each goes by its age.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_a_build_that_knows_of_the_text_alone_makes_of_our_emails_counts(pool: PgPool) {
        const ADA: &str = "ada@example.com";
        const BOB: &str = "bob@example.com";
        let both = outbox(&pool, EncryptionMode::Both).await;
        let busy = DeliveryError::temporary("busy");
        // What it makes of an email: whether it sends it, or why not.
        let endings = [
            Ok(()),
            // The same answer as we had before, where we had one.
            Err(busy.clone()),
            Err(DeliveryError::temporary("later")),
            Err(DeliveryError::permanent("busy")),
            Err(DeliveryError::permanent("no such mailbox")),
        ];
        // Each email with the status, and the last error, that it is left with.
        let mut left = Vec::new();
        for (to, we_tried) in [(ADA, false), (ADA, true), (BOB, false), (BOB, true)] {
            for ending in endings.iter().map(Some).chain([None]) {
                let queued = email(to, "a link");
                both.insert(&queued).await.expect("insert");
                let mut now = SystemClock.now();
                if we_tried {
                    let lease = now + TimeDelta::minutes(5);
                    let mut tried = claim(&both, queued.id(), now, lease).await;
                    assert!(tried.start_try());
                    tried.record_failure(&busy, now);
                    assert!(both.update(&tried, lease, now).await.expect("update"));
                    now = tried.next_attempt_at();
                }
                let lease = now + TimeDelta::minutes(5);
                let mut tried = claim(&both, queued.id(), now, lease).await;
                let (status, last_error) = if let Some(ending) = ending {
                    assert!(tried.start_try());
                    save_as_before_adr_0184(&pool, &tried, lease, now).await;
                    match ending {
                        Ok(()) => tried.record_delivery(now),
                        Err(error) => tried.record_failure(error, now),
                    }
                    save_as_before_adr_0184(&pool, &tried, lease, now).await;
                    (tried.status(), tried.last_error().map(str::to_owned))
                } else {
                    let why = "unreadable: invalid recipient";
                    give_up_as_before_adr_0184(&pool, queued.id(), why, lease).await;
                    (NotificationStatus::Failed, Some(why.to_owned()))
                };
                left.push((to, queued, status, last_error));
            }
        }
        let counts = async |mode: EncryptionMode, whose: &[&str]| {
            let keys = module_keys(&pool, "notifications", ENCRYPTED, mode).await;
            let mut checked = Checked::default();
            keys.check_rows(&mut checked).await.expect("a look");
            assert_eq!(checked.broken, [], "{mode:?}");
            let outbox = outbox(&pool, mode).await;
            for address in whose {
                let to = EmailAddress::parse(address).expect("valid address");
                let found = outbox.latest(&WhichEmails::To(to), 20).await;
                assert_eq!(found.expect("the outbox").len(), 12, "{address}, {mode:?}");
            }
            for (to, queued, status, last_error) in &left {
                if !whose.contains(to) {
                    continue;
                }
                stored(&pool, queued).await;
                let shown = shown(&outbox, queued.id()).await;
                assert_eq!(shown.status, *status, "{mode:?}");
                assert_eq!(shown.to.as_deref(), Ok(*to), "{mode:?}");
                assert_eq!(shown.subject.as_deref(), Ok("Reset your password"));
                let said = shown.last_error.transpose().expect("it counts");
                assert_eq!(said, *last_error, "{mode:?}");
            }
        };
        // An hour later, by when each that waits is due.
        let later = SystemClock.now() + TimeDelta::hours(1);
        let those_that_wait_are_sent = async |outbox: &PgNotificationRepository, whose: &str| {
            for (to, queued, status, last_error) in &left {
                if *to == whose && *status == NotificationStatus::Pending {
                    let lease = later + TimeDelta::minutes(5);
                    let again = claim(outbox, queued.id(), later, lease).await;
                    assert_eq!(again.message(), queued.message());
                    assert_eq!(again.last_error(), last_error.as_deref());
                }
            }
        };
        for mode in [EncryptionMode::Both, EncryptionMode::Off] {
            counts(mode, &[ADA, BOB]).await;
        }

        those_that_wait_are_sent(&both, ADA).await;
        let until = SystemClock.now() + TimeDelta::seconds(1);
        let erased = both.delete_addressed_to(Uuid::now_v7(), ADA, until).await;
        assert_eq!(erased.expect("erase"), 12, "all that were to her");
        for mode in [EncryptionMode::Both, EncryptionMode::On] {
            let keys = module_keys(&pool, "notifications", ENCRYPTED, mode).await;
            let mut renewed = Renewed::default();
            keys.renew(&mut renewed).await.expect("every row");
            assert_eq!(renewed.left_out(), 0, "{mode:?}");
            counts(mode, &[BOB]).await;
        }

        let on = outbox(&pool, EncryptionMode::On).await;
        let swept = on.delete_settled(later, 100).await;
        assert_eq!(swept.expect("the sweep"), 8, "all but those that wait");
        those_that_wait_are_sent(&on, BOB).await;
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
                 SET key_version = NULL, encrypted_body = NULL, body = 'Hi Ada', \
                     encrypted_recipient = NULL, recipient = 'ada@example.com', \
                     recipient_fingerprint = NULL, encrypted_subject = NULL, subject = 'Hello' \
                 WHERE id = $1",
                "is stored readable",
                None,
            ),
            (
                "UPDATE notifications.notifications \
                 SET key_version = 0, encrypted_body = NULL, body = 'Hi Ada', \
                     encrypted_recipient = NULL, recipient = 'ada@example.com', \
                     recipient_fingerprint = NULL, encrypted_subject = NULL, subject = 'Hello' \
                 WHERE id = $1",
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
            let place =
                format!("notifications.notifications.encrypted_recipient of the row {id} {why}");
            let logged = std::error::Error::source(&waits).expect("why").to_string();
            assert!(logged.starts_with(&place), "{logged}");
            assert!(!logged.contains("ada@"), "{logged}");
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

    /// An email may have no text, with each `APP_ENCRYPTION`.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn an_email_without_a_text_is_sent_without_one(pool: PgPool) {
        for mode in [
            EncryptionMode::Off,
            EncryptionMode::Both,
            EncryptionMode::On,
        ] {
            let outbox = outbox(&pool, mode).await;
            let queued = email("ada@example.com", "");
            outbox.insert(&queued).await.expect("insert");
            let now = SystemClock.now();
            let claimed = claim(&outbox, queued.id(), now, now + TimeDelta::minutes(5)).await;
            assert_eq!(claimed.message(), queued.message(), "{mode:?}");
            edit(
                &pool,
                "DELETE FROM notifications.notifications WHERE id = $1",
                queued.id(),
            )
            .await;
        }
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
        let outbox = outbox(&pool, EncryptionMode::Both).await;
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
        let shown = shown(&outbox, broken).await;
        assert_eq!(shown.status, NotificationStatus::Failed);
        let why = "unreadable: invalid recipient".to_owned();
        assert_eq!(shown.last_error, Some(Ok(why)));
        assert_eq!(shown.to.as_deref(), Ok("not an address"), "for who looks");
    }

    /// Whoever can write to the table can give an email a time that Bento does
    /// not hold. An operator still sees it, and the others to its address, and
    /// it is sent.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_time_out_of_range_hides_no_email_and_stops_none(pool: PgPool) {
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let [first, last, between] = [(); 3].map(|()| email("ada@example.com", "a link"));
        for email in [&first, &last, &between] {
            outbox.insert(email).await.expect("insert");
        }
        let past = "UPDATE notifications.notifications SET created_at = 'infinity', \
                    next_attempt_at = '-infinity', sent_at = '20000-01-01' WHERE id = $1";
        edit(&pool, past, first.id()).await;
        let before = "UPDATE notifications.notifications SET created_at = '-infinity', \
                      next_attempt_at = 'infinity', sent_at = 'infinity' WHERE id = $1";
        edit(&pool, before, last.id()).await;

        let to = EmailAddress::parse("ada@example.com").expect("valid address");
        let hers = outbox.latest(&WhichEmails::To(to), 20).await;

        let hers = hers.expect("the emails to her");
        let ids: Vec<_> = hers.iter().map(|email| email.id).collect();
        assert_eq!(ids, [first.id(), between.id(), last.id()]);
        let latest = Timestamp::MAX.trunc_subsecs(6);
        let [first_shown, _, last_shown] = hers.as_slice() else {
            panic!("three");
        };
        assert_eq!(first_shown.created_at, latest);
        assert_eq!(first_shown.sent_at, Some(latest));
        assert!(first_shown.next_attempt_at < between.created_at());
        assert!(last_shown.created_at < between.created_at());
        assert_eq!(last_shown.next_attempt_at, latest);

        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);
        let claimed = claim(&outbox, first.id(), now, lease).await;
        assert_eq!(text(&claimed), "a link");
        assert_eq!(
            outbox.claim(last.id(), now, lease).await.expect("claim"),
            Claim::NotBefore(latest),
            "its job waits, and does not fail"
        );
    }

    /// Nor does such an email keep others from being sent, counted or erased,
    /// whichever two times it has: between some, Postgres reckons no span,
    /// and fails the statement. It is erased like any other.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_time_out_of_range_stops_no_sweep_no_count_and_no_erasure(pool: PgPool) {
        const ODD: [&str; 4] = ["infinity", "-infinity", "294276-12-31", "4713-01-01 BC"];
        let outbox = outbox(&pool, EncryptionMode::On).await;
        let now = SystemClock.now();
        let due_before = now - TimeDelta::minutes(10);
        let set_times = async |id: NotificationId, created_at: &str, next_attempt_at: &str| {
            let set = "UPDATE notifications.notifications \
                       SET created_at = $2::timestamptz, next_attempt_at = $3::timestamptz \
                       WHERE id = $1";
            let set = sqlx::query(set).bind(id.as_uuid());
            let set = set.bind(created_at).bind(next_attempt_at);
            set.execute(&pool).await.expect("set the times");
        };
        let to_come = email("ada@example.com", "a link");
        outbox.insert(&to_come).await.expect("insert");
        set_times(to_come.id(), "infinity", "-infinity").await;
        let backlog = outbox.backlog(now).await.expect("the count");
        assert_eq!(backlog.pending, 1);
        assert_eq!(backlog.longest_wait, TimeDelta::zero(), "never less");

        let mut odd = vec![to_come.id()];
        for created_at in ODD {
            for next_attempt_at in ODD {
                let queued = email("ada@example.com", "a link");
                outbox.insert(&queued).await.expect("insert");
                set_times(queued.id(), created_at, next_attempt_at).await;
                odd.push(queued.id());
            }
        }
        let waits = email("bob@example.com", "a link");
        outbox.insert(&waits).await.expect("insert");
        set_times(waits.id(), "2026-12-01", "2026-12-01").await;

        let taken = outbox.take_overdue(due_before, now, 100).await;

        let taken = taken.expect("the sweep");
        assert!(taken.contains(&waits.id()), "{taken:?}");
        assert!(taken.contains(&to_come.id()), "{taken:?}");
        // One whose job could not be queued is found by the next sweep.
        let given_back = outbox.give_back_overdue(&taken, now).await;
        given_back.expect("give back");
        let next = now + TimeDelta::minutes(20);
        let again = outbox.take_overdue(now, next, 100).await;
        let again = again.expect("the next sweep");
        assert!(again.contains(&to_come.id()), "{again:?}");

        let backlog = outbox.backlog(now).await.expect("the count");
        assert_eq!(backlog.pending, odd.len() as u64 + 1);

        let erased = outbox.delete_addressed_to(Uuid::now_v7(), "ada@example.com", now);
        assert_eq!(erased.await.expect("the erasure"), odd.len() as u64);
        let waits = shown(&outbox, waits.id()).await;
        assert_eq!(waits.to.as_deref(), Ok("bob@example.com"));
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
            let address = is_readable_in(&pool, "notifications.notifications", "ada@example.com");
            assert_eq!(address.await, !readable.is_empty(), "{mode:?}");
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
            let channels = "SELECT channel FROM notifications.notifications";
            let channels = sqlx::query_scalar(channels).fetch_all(&pool).await;
            channels.expect("the channels")
        };
        assert_eq!(channels().await, ["encrypted_email", "encrypted_email"]);
        let now = SystemClock.now();
        let lease = now + TimeDelta::minutes(5);

        let mut claimed = claim(&outbox, sent.id(), now, lease).await;
        claimed.record_delivery(now);
        assert!(outbox.update(&claimed, lease, now).await.expect("update"));
        edit(
            &pool,
            "UPDATE notifications.notifications SET encrypted_body = 'x' WHERE id = $1",
            broken.id(),
        )
        .await;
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
