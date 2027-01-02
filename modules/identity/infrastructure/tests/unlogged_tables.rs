//! What only Postgres can show of the module's two tables that it empties
//! after a crash: the list of revoked access tokens, which begins again
//! wherever entries may be missing (ADR 0231), and of which one look at a time
//! waits for a lock (ADR 0247), and the counts of attempts (ADR 0232). Ignored
//! by default, like the contract's Postgres run.

use std::{
    error::Error as _,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use identity_infrastructure::{PgAttemptLimiter, PgRevokedTokens};
use kernel::AppError;
use platform::testing::{is_a_common_read, that_waits_a_second_for_locks};
use sqlx::{AssertSqlSafe, PgPool, PgTransaction, postgres::PgPoolOptions};
use uuid::Uuid;

/// What this thread logs while [`logged`]'s guard lives.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Log {
    /// How often the log says `message`.
    fn says(&self, message: &str) -> usize {
        let log = self.0.lock().expect("no test panicked holding it");
        String::from_utf8_lossy(&log).matches(message).count()
    }
}

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut log = self.0.lock().expect("no test panicked holding it");
        log.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn logged() -> (Log, tracing::subscriber::DefaultGuard) {
    // The test binary's own subscriber first: while tracing knows of one
    // only, it asks that one alone whether to log an event that a thread
    // reaches first, and keeps the answer.
    drop(kernel::testing::TracedErrors::start());
    let log = Log::default();
    let lines = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || lines.clone())
        .finish();
    (log, tracing::subscriber::set_default(subscriber))
}

/// Runs `statements`, one after the other.
async fn run(pool: &PgPool, statements: &'static str) {
    let done = sqlx::raw_sql(statements).execute(pool).await;
    done.expect(statements);
}

/// Takes a lock that lasts until the transaction ends.
async fn hold(pool: &PgPool, lock: &'static str) -> PgTransaction<'static> {
    let mut holding = pool.begin().await.expect("begin");
    sqlx::query(lock).execute(&mut *holding).await.expect(lock);
    holding
}

/// Returns once as many as `sessions` of this database wait for a lock.
async fn wait_for_a_lock(pool: &PgPool, sessions: i64) {
    let waiting = "SELECT count(*) FROM pg_stat_activity \
                   WHERE datname = current_database() AND wait_event_type = 'Lock'";
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(waiting)
            .fetch_one(pool)
            .await
            .expect("ask");
        if waiting >= sessions {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    unreachable!("they do not wait for a lock");
}

/// The same database, over one connection.
fn over_one_connection(pool: &PgPool) -> PgPool {
    let options = (*pool.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(1))
        .connect_lazy_with(options)
}

/// The cause of `failed`, as the log has it.
fn why<T: std::fmt::Debug>(failed: Result<T, AppError>) -> String {
    let failed = failed.expect_err("it fails");
    failed.source().expect("a cause").to_string()
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    /// Postgres empties no other: the list's start goes with its entries, and
    /// neither a sign-out nor an attempt waits for the disk.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_crash_empties_both_tables_and_no_other(pool: PgPool) {
        let unlogged: Vec<String> = sqlx::query_scalar(
            "SELECT relname::text FROM pg_class JOIN pg_namespace ON pg_namespace.oid = relnamespace \
             WHERE nspname = 'identity' AND relkind = 'r' AND relpersistence = 'u' \
             ORDER BY relname",
        )
        .fetch_all(&pool)
        .await
        .expect("read them");

        assert_eq!(unlogged, ["attempt_counts", "revoked_tokens"]);
    }

    /// `serve` and `work` stop as they start, rather than fail each request,
    /// each sign-out or each sweep.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_role_that_lacks_a_right_is_found_out(pool: PgPool) {
        const TABLES: &str = "identity.revoked_tokens, identity.attempt_counts";
        // A role is every database's: one of its own, taken away in the end.
        let login = format!("instances_{}", Uuid::new_v4().simple());
        let as_admin = async |statement: String| {
            let done = sqlx::raw_sql(AssertSqlSafe(statement)).execute(&pool).await;
            done.expect("an admin may");
        };
        as_admin(format!(
            "CREATE ROLE {login}; GRANT USAGE ON SCHEMA identity TO {login}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON {TABLES} TO {login}"
        ))
        .await;
        let options = (*pool.connect_options()).clone();
        let theirs = PgPoolOptions::new()
            .max_connections(2)
            .connect_lazy_with(options.options([("role", login.as_str())]));
        let list = PgRevokedTokens::new(theirs.clone());
        let limiter = PgAttemptLimiter::new(theirs.clone(), 10);

        let with_all = [list.check().await, limiter.check().await];
        let mut without = Vec::new();
        for right in ["SELECT", "INSERT", "UPDATE", "DELETE"] {
            as_admin(format!("REVOKE {right} ON {TABLES} FROM {login}")).await;
            without.push((right, list.check().await, "revoked_tokens"));
            without.push((right, limiter.check().await, "attempt_counts"));
            as_admin(format!("GRANT {right} ON {TABLES} TO {login}")).await;
        }

        theirs.close().await;
        as_admin(format!("DROP OWNED BY {login}; DROP ROLE {login}")).await;
        assert!(with_all.iter().all(Result::is_ok), "{with_all:?}");
        for (right, checked, table) in without {
            let why = why(checked);
            let denied = format!("permission denied for table {table}");
            assert!(why.contains(&denied), "without {right}: {why}");
        }
    }

    /// An instance that is gone amid a write, without a word to Postgres,
    /// would keep others from the rows that it wrote until Postgres noticed.
    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn postgres_ends_a_write_that_says_no_more(pool: PgPool) {
        run(
            &pool,
            "CREATE TABLE identity.seen (setting TEXT); \
             CREATE FUNCTION identity.seen() RETURNS trigger LANGUAGE plpgsql \
                 AS 'BEGIN INSERT INTO identity.seen VALUES \
                     (current_setting(''idle_in_transaction_session_timeout'')); \
                     RETURN NEW; END'; \
             CREATE TRIGGER seen BEFORE INSERT ON identity.revoked_tokens \
                 FOR EACH ROW EXECUTE FUNCTION identity.seen(); \
             CREATE TRIGGER seen BEFORE INSERT ON identity.attempt_counts \
                 FOR EACH ROW EXECUTE FUNCTION identity.seen()",
        )
        .await;

        let list = PgRevokedTokens::new(pool.clone());
        list.check().await.expect("a start and an entry");
        let limiter = PgAttemptLimiter::new(pool.clone(), 10);
        limiter.check().await.expect("a count");

        let seen: Vec<String> = sqlx::query_scalar("SELECT setting FROM identity.seen")
            .fetch_all(&pool)
            .await
            .expect("read them");
        assert_eq!(seen, ["2s"; 3]);
    }

    mod revoked_tokens {
        use identity_domain::{RevokedTokens, SessionId};
        use kernel::{TimeDelta, Timestamp};

        use super::*;

        const MINUTE: TimeDelta = TimeDelta::minutes(1);
        const BEGINS: &str = "the list of revoked access tokens begins again";

        /// As one that has been used for an hour: written by the transaction
        /// that it names, as every start that counts.
        const BEGAN_AN_HOUR_AGO: &str = "UPDATE identity.revoked_tokens \
             SET began = began - 3600, written_by = pg_current_xact_id()::xid \
             WHERE began IS NOT NULL";

        /// As one that nobody was given a token by for half a day.
        const ENDS_SOON: &str = "UPDATE identity.revoked_tokens \
             SET expires_at = now() + interval '11 hours', \
                 written_by = pg_current_xact_id()::xid \
             WHERE began IS NOT NULL";

        /// Holds up every write to the list, and no read.
        const LOCKS_THE_LIST: &str = "LOCK TABLE identity.revoked_tokens \
             IN SHARE ROW EXCLUSIVE MODE";

        /// A list that began an hour ago.
        async fn an_hour_old(pool: &PgPool) -> PgRevokedTokens {
            let list = PgRevokedTokens::new(pool.clone());
            list.check().await.expect("it begins");
            run(pool, BEGAN_AN_HOUR_AGO).await;
            list
        }

        /// When a token was issued that such a list does not refuse for its
        /// age, and one that begins again does.
        fn half_an_hour_ago() -> Timestamp {
            Timestamp::now() - TimeDelta::minutes(30)
        }

        /// When a token is issued that no list of these tests refuses for its
        /// age, even one that begins again.
        fn later() -> Timestamp {
            Timestamp::now() + TimeDelta::hours(2)
        }

        async fn refuses(list: &PgRevokedTokens, session: SessionId, issued_at: Timestamp) -> bool {
            let user = Uuid::now_v7();
            let refused = list.is_revoked(user, Some(session), issued_at).await;
            refused.expect("ask")
        }

        /// The second that it is in so many hours.
        fn in_hours(hours: i64) -> i64 {
            (Timestamp::now() + TimeDelta::hours(hours)).timestamp()
        }

        /// The second that the list began, the one until when that counts, and
        /// which transaction wrote it.
        async fn start(pool: &PgPool) -> (i64, i64, String) {
            sqlx::query_as(
                "SELECT began, extract(epoch FROM expires_at)::bigint, written_by::text \
                 FROM identity.revoked_tokens WHERE began IS NOT NULL",
            )
            .fetch_one(pool)
            .await
            .expect("it has begun")
        }

        /// Each way in which entries may be missing: every token issued
        /// before is refused then, once, rather than one of theirs let in.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_list_that_may_lack_entries_begins_again(pool: PgPool) {
            let ways = [
                (
                    "Postgres crashed, or a replica took over, or a hand emptied the table",
                    "DELETE FROM identity.revoked_tokens",
                ),
                (
                    "Postgres started again, maybe on the files of a backup",
                    "UPDATE identity.revoked_tokens \
                     SET server_started_at = server_started_at - interval '1 second', \
                         written_by = pg_current_xact_id()::xid \
                     WHERE began IS NOT NULL",
                ),
                (
                    "its rows were put back, as from a dump",
                    "BEGIN; \
                     CREATE TEMPORARY TABLE dump ON COMMIT DROP AS TABLE identity.revoked_tokens; \
                     TRUNCATE identity.revoked_tokens; \
                     INSERT INTO identity.revoked_tokens TABLE dump; \
                     COMMIT",
                ),
                (
                    "nobody was given a token for a day, as while the list was elsewhere",
                    "UPDATE identity.revoked_tokens \
                     SET expires_at = now(), written_by = pg_current_xact_id()::xid \
                     WHERE began IS NOT NULL",
                ),
            ];
            for (way, happens) in ways {
                run(&pool, "DELETE FROM identity.revoked_tokens").await;
                let list = an_hour_old(&pool).await;
                let (listed, other) = (SessionId::new(), SessionId::new());
                list.revoke_sessions(&[listed], MINUTE).await.expect("list");
                assert!(!refuses(&list, other, half_an_hour_ago()).await, "{way}");
                let (began, ..) = start(&pool).await;
                let (log, _guard) = logged();

                run(&pool, happens).await;

                assert!(refuses(&list, other, half_an_hour_ago()).await, "{way}");
                assert_eq!(log.says(BEGINS), 1, "{way}");
                let again = start(&pool).await;
                assert!(again.0 >= began + 3600, "{way}");
                assert!(again.1 > in_hours(23) && again.1 < in_hours(25), "{way}");
                // Once: it goes on from there, and keeps what it has.
                assert!(!refuses(&list, other, later()).await, "{way}");
                assert_eq!(start(&pool).await, again, "{way}");
                assert_eq!(log.says(BEGINS), 1, "{way}");
                let kept = !happens.starts_with("DELETE");
                assert_eq!(refuses(&list, listed, later()).await, kept, "{way}");
            }
        }

        /// Somebody copied the database on its server before a change that they
        /// were unsure of, and puts the copy in its place: whatever was listed
        /// meanwhile is missing there, and every row is as it was.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn in_a_copy_of_its_database_the_list_begins_again(pool: PgPool) {
            an_hour_old(&pool).await;
            let options = (*pool.connect_options()).clone();
            let copied = options.get_database().expect("its name").to_owned();
            let copy = format!("copy_{}", Uuid::new_v4().simple());
            // Postgres copies no database that somebody is connected to.
            pool.close().await;
            let elsewhere = PgPool::connect_lazy_with(options.clone().database("postgres"));
            let as_admin = async |statement: String| {
                let done = sqlx::query(AssertSqlSafe(statement))
                    .execute(&elsewhere)
                    .await;
                done.expect("an admin may");
            };
            as_admin(format!("CREATE DATABASE {copy} TEMPLATE \"{copied}\"")).await;
            let there = PgPool::connect_lazy_with(options.database(&copy));
            let list = PgRevokedTokens::new(there.clone());
            let (before, ..) = start(&there).await;

            let refused = refuses(&list, SessionId::new(), half_an_hour_ago()).await;
            let (began, ..) = start(&there).await;

            there.close().await;
            as_admin(format!("DROP DATABASE {copy}")).await;
            assert!(refused);
            assert!(began >= before + 3600, "{began}");
        }

        /// The instance that began it had a clock ahead of the one that
        /// begins it again: a token from in between may be one that was
        /// revoked, and whose entry is gone.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_list_that_begins_again_never_begins_earlier(pool: PgPool) {
            let list = an_hour_old(&pool).await;
            run(
                &pool,
                "UPDATE identity.revoked_tokens \
                 SET began = began + 3660, server_started_at = 'epoch' \
                 WHERE began IS NOT NULL",
            )
            .await;
            let (ahead, ..) = start(&pool).await;

            assert!(refuses(&list, SessionId::new(), Timestamp::now()).await);

            assert_eq!(start(&pool).await.0, ahead);
        }

        /// Another instance began it, and listed a session, after this one had
        /// found that it must begin: the token was issued since, so that its
        /// age does not say so.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn what_another_instance_listed_while_this_one_began_it_is_refused(pool: PgPool) {
            let (session, list) = (SessionId::new(), PgRevokedTokens::new(pool.clone()));
            let (log, _guard) = logged();
            let mut other = hold(&pool, LOCKS_THE_LIST).await;
            let asked = tokio::spawn(async move { refuses(&list, session, later()).await });
            wait_for_a_lock(&pool, 1).await;

            for (id, began) in [(Uuid::nil(), Some(1_i64)), (session.as_uuid(), None)] {
                sqlx::query(
                    "INSERT INTO identity.revoked_tokens \
                     SELECT $1, now() + interval '1 day', $2, \
                         CASE WHEN $2 > 0 THEN pg_postmaster_start_time() END, \
                         CASE WHEN $2 > 0 THEN oid END, \
                         CASE WHEN $2 > 0 THEN pg_current_xact_id()::xid END \
                     FROM pg_database WHERE datname = current_database()",
                )
                .bind(id)
                .bind(began)
                .execute(&mut *other)
                .await
                .expect("list it");
            }
            other.commit().await.expect("commit");

            assert!(asked.await.expect("it answers"));
            assert_eq!(start(&pool).await.0, 1, "it left the other's start");
            assert_eq!(log.says(BEGINS), 0, "the other says so");
        }

        /// A token lives an hour at most, so a list that is asked to begin
        /// within the day, as before each token is issued, refuses none for
        /// having lapsed.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_list_in_use_goes_on_for_another_day(pool: PgPool) {
            let list = an_hour_old(&pool).await;
            let (began, ..) = start(&pool).await;

            run(
                &pool,
                "UPDATE identity.revoked_tokens \
                 SET expires_at = now() + interval '13 hours', \
                     written_by = pg_current_xact_id()::xid \
                 WHERE began IS NOT NULL",
            )
            .await;
            let before = start(&pool).await;
            list.begin().await.expect("begin");
            assert_eq!(start(&pool).await, before, "it is asked for each token");

            run(&pool, ENDS_SOON).await;
            list.begin().await.expect("begin");
            let (still, until, _) = start(&pool).await;
            assert_eq!(still, began);
            assert!(until > in_hours(23) && until < in_hours(25), "{until}");
            assert!(!refuses(&list, SessionId::new(), half_an_hour_ago()).await);
        }

        /// Its start counted as it was read, and no longer does as it is
        /// written for another day.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_list_that_may_lack_entries_does_not_go_on(pool: PgPool) {
            let ways = [
                (
                    "its rows were put back, as from a dump",
                    "UPDATE identity.revoked_tokens SET began = began WHERE began IS NOT NULL",
                ),
                (
                    "it lapsed",
                    "UPDATE identity.revoked_tokens \
                     SET expires_at = now(), written_by = pg_current_xact_id()::xid \
                     WHERE began IS NOT NULL",
                ),
            ];
            for (way, happens) in ways {
                run(&pool, "DELETE FROM identity.revoked_tokens").await;
                let list = an_hour_old(&pool).await;
                run(&pool, ENDS_SOON).await;
                let meanwhile = hold(&pool, happens).await;
                let begins = tokio::spawn({
                    let list = list.clone();
                    async move { list.begin().await }
                });
                wait_for_a_lock(&pool, 1).await;

                meanwhile.commit().await.expect("commit");

                begins.await.expect("it answers").expect("begin");
                let refused = refuses(&list, SessionId::new(), half_an_hour_ago()).await;
                assert!(refused, "{way}");
            }
        }

        /// The client of a sign-out hangs up before it is answered, and its
        /// request is dropped. The session has ended by then, so nothing would
        /// list it later.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_session_is_listed_though_whoever_ended_it_hangs_up(pool: PgPool) {
            let (session, list) = (SessionId::new(), an_hour_old(&pool).await);
            let lock = hold(&pool, LOCKS_THE_LIST).await;
            let sessions = [session];
            let signing_out = list.revoke_sessions(&sessions, MINUTE);
            let hung_up = tokio::time::timeout(Duration::from_millis(100), signing_out).await;
            assert!(hung_up.is_err(), "it waits for the lock");
            assert!(!refuses(&list, session, half_an_hour_ago()).await);

            lock.rollback().await.expect("rollback");

            for _ in 0..100 {
                if refuses(&list, session, half_an_hour_ago()).await {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            unreachable!("it was never listed");
        }

        /// Else each sign-out would keep a connection for as long as the lock
        /// lasts, until the pool had none left for any request.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_sign_out_gives_up_on_a_list_that_is_locked(pool: PgPool) {
            let theirs = over_one_connection(&pool);
            let list = an_hour_old(&theirs).await;
            let lock = hold(&pool, LOCKS_THE_LIST).await;

            let failed = list.revoke_principal(Uuid::now_v7(), MINUTE).await;

            assert!(why(failed).contains("statement timeout"));
            assert!(!refuses(&list, SessionId::new(), half_an_hour_ago()).await);
            lock.rollback().await.expect("rollback");
        }

        /// Each signed-in request makes it: else they would hold every
        /// connection, and no request would be answered, whatever it needs.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn whether_a_token_is_revoked_is_a_common_read(pool: PgPool) {
            let list = an_hour_old(&that_waits_a_second_for_locks(&pool)).await;

            is_a_common_read(&pool, "identity.revoked_tokens", async || {
                let (user, session) = (Uuid::now_v7(), SessionId::new());
                list.is_revoked(user, Some(session), half_an_hour_ago())
                    .await
            })
            .await;
        }

        /// Two that end the same sessions at once, such as a reset of the
        /// password and the deletion of the user, find them in any order.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn two_that_list_the_same_sessions_at_once_both_do(pool: PgPool) {
            let list = PgRevokedTokens::new(pool.clone());
            let sessions = [(); 3].map(|()| SessionId::new());
            let [first, middle, last] = sessions;
            let backwards = [last, middle, first];
            let listed = list.revoke_sessions(&sessions, MINUTE).await;
            listed.expect("each has its row");
            // Each gets as far as this one, had it begun at its own end.
            let in_the_middle = hold(
                &pool,
                "SELECT FROM identity.revoked_tokens \
                 WHERE id = (SELECT id FROM identity.revoked_tokens \
                     ORDER BY id LIMIT 1 OFFSET 1) FOR UPDATE",
            )
            .await;

            let (one, other, ()) = tokio::join!(
                list.revoke_sessions(&sessions, MINUTE),
                list.revoke_sessions(&backwards, MINUTE),
                async {
                    wait_for_a_lock(&pool, 2).await;
                    in_the_middle.rollback().await.expect("rollback");
                },
            );

            one.expect("list them");
            other.expect("list them");
        }

        /// Instances sweep at the same moment, a batch at a time.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_sweep_passes_over_what_another_deletes(pool: PgPool) {
            let list = an_hour_old(&pool).await;
            run(
                &pool,
                "INSERT INTO identity.revoked_tokens (id, expires_at) \
                 SELECT gen_random_uuid(), now() - n * interval '1 minute' \
                 FROM generate_series(1, 4) AS n",
            )
            .await;
            let other = hold(
                &pool,
                "SELECT id FROM identity.revoked_tokens \
                 WHERE expires_at < now() - interval '210 seconds' FOR UPDATE",
            )
            .await;

            assert_eq!(list.delete_expired(2).await.expect("sweep"), 2);
            assert_eq!(list.delete_expired(2).await.expect("sweep"), 1);
            assert_eq!(list.delete_expired(2).await.expect("sweep"), 0);
            other.rollback().await.expect("rollback");
            assert_eq!(list.delete_expired(2).await.expect("sweep"), 1);
            assert!(!refuses(&list, SessionId::new(), half_an_hour_ago()).await);
        }
    }

    mod attempts {
        use std::num::NonZeroU32;

        use identity_domain::{
            Attempt, AttemptFlow, AttemptKeys, AttemptLimit, AttemptLimiter, Limit,
        };
        use kernel::TimeDelta;

        use super::*;

        const EMPTIES_THE_COUNTS: &str = "DELETE FROM identity.attempt_counts";

        /// Holds up every write to the counts.
        const LOCKS_THE_COUNTS: &str = "LOCK TABLE identity.attempt_counts \
             IN SHARE ROW EXCLUSIVE MODE";

        /// `max` attempts a minute, by a key of its own.
        fn limit(max: u32) -> AttemptLimit {
            AttemptLimit {
                key: AttemptKeys::random().principal(AttemptFlow::SignIn, Uuid::now_v7()),
                limit: Limit {
                    max: NonZeroU32::new(max).expect("a limit is not zero"),
                    window: TimeDelta::minutes(1),
                },
            }
        }

        async fn attempt(limiter: &PgAttemptLimiter, limits: &[AttemptLimit]) -> Attempt {
            let attempt = limiter.attempt(AttemptFlow::SignIn, limits).await;
            attempt.expect("the counts answer")
        }

        /// How many attempts the table counts by the key of `limit`.
        async fn counted(pool: &PgPool, limit: &AttemptLimit) -> i64 {
            let count = sqlx::query_scalar(
                "SELECT COALESCE(max(attempts), 0) FROM identity.attempt_counts WHERE key = $1",
            );
            let count = count.bind(limit.key.as_bytes().to_vec());
            count.fetch_one(pool).await.expect("read it")
        }

        /// Whoever can change the database guesses passwords no faster for it
        /// than each instance allows by itself, and nor does anyone once
        /// Postgres has crashed (ADR 0232).
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn each_instance_goes_by_its_own_count_where_the_tables_are_gone(pool: PgPool) {
            let limits = [limit(3), limit(100)];
            for _instance in 0..2 {
                let limiter = PgAttemptLimiter::new(pool.clone(), 1_000);
                for _ in 0..3 {
                    assert_eq!(attempt(&limiter, &limits).await, Attempt::Allowed);
                    run(&pool, EMPTIES_THE_COUNTS).await;
                }

                let Attempt::Refused { retry_after } = attempt(&limiter, &limits).await else {
                    unreachable!("the instance has counted three");
                };

                assert!(retry_after > TimeDelta::seconds(50), "{retry_after}");
                assert!(retry_after <= TimeDelta::minutes(1), "{retry_after}");
                assert_eq!(attempt(&limiter, &limits[1..]).await, Attempt::Allowed);
                run(&pool, EMPTIES_THE_COUNTS).await;
            }
        }

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn attempts_made_together_while_somebody_empties_the_table_keep_to_the_limit(
            pool: PgPool,
        ) {
            let (limiter, limits) = (PgAttemptLimiter::new(pool.clone(), 1_000), [limit(3)]);
            let emptying = tokio::spawn({
                let pool = pool.clone();
                async move {
                    loop {
                        run(&pool, EMPTIES_THE_COUNTS).await;
                    }
                }
            });
            let attempts: Vec<_> = (0..40)
                .map(|_| {
                    let limiter = limiter.clone();
                    tokio::spawn(async move { attempt(&limiter, &limits).await })
                })
                .collect();

            let mut allowed = 0;
            for attempt in attempts {
                allowed += u32::from(attempt.await.expect("it answers") == Attempt::Allowed);
            }

            emptying.abort();
            assert_eq!(allowed, 3);
        }

        /// In the table, each attempt at a key waits for the one before, with
        /// a connection that every request shares.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn once_it_is_refused_a_key_costs_the_database_nothing(pool: PgPool) {
            let one_instance = PgAttemptLimiter::new(pool.clone(), 1_000);
            let limiter = PgAttemptLimiter::new(pool.clone(), 1_000);
            let (full, other) = (limit(1), limit(1));
            assert_eq!(attempt(&one_instance, &[full]).await, Attempt::Allowed);
            let refused = |attempt| matches!(attempt, Attempt::Refused { .. });
            assert!(refused(attempt(&limiter, &[full, other]).await));

            pool.close().await;

            assert!(refused(attempt(&limiter, &[full]).await));
            assert!(refused(attempt(&limiter, &[other, full]).await));
            let asked = limiter.attempt(AttemptFlow::SignIn, &[other]).await;
            assert!(asked.is_err(), "the other had none, and has to be asked");
        }

        /// A flood of guesses at one address comes at once, before any of them
        /// is counted.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn of_many_at_once_only_those_that_may_be_allowed_ask_the_table(pool: PgPool) {
            // What a transaction took from a sequence stays taken, though the
            // transaction is undone.
            run(
                &pool,
                "CREATE SEQUENCE identity.asked; \
                 CREATE FUNCTION identity.asked() RETURNS trigger LANGUAGE plpgsql \
                     AS 'BEGIN PERFORM nextval(''identity.asked''); RETURN NEW; END'; \
                 CREATE TRIGGER asked BEFORE INSERT ON identity.attempt_counts \
                     FOR EACH ROW EXECUTE FUNCTION identity.asked()",
            )
            .await;
            // One after the other: each waits for the one connection.
            let limiter = PgAttemptLimiter::new(over_one_connection(&pool), 1_000);
            let limits = [limit(3)];

            let mut attempts = tokio::task::JoinSet::new();
            for _ in 0..50 {
                let limiter = limiter.clone();
                attempts.spawn(async move { attempt(&limiter, &limits).await });
            }

            let answers = attempts.join_all().await;

            let allowed = answers.iter().filter(|answer| **answer == Attempt::Allowed);
            assert_eq!(allowed.count(), 3);
            let asked: i64 = sqlx::query_scalar("SELECT last_value FROM identity.asked")
                .fetch_one(&pool)
                .await
                .expect("how often it was asked");
            assert_eq!(asked, 3);
        }

        /// Whoever hangs up before each answer would else try as often as they
        /// like: a transaction that is dropped is undone.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn an_attempt_whose_caller_hangs_up_is_counted(pool: PgPool) {
            let (limiter, limits) = (PgAttemptLimiter::new(pool.clone(), 1_000), [limit(5)]);
            let lock = hold(&pool, LOCKS_THE_COUNTS).await;
            let trying = limiter.attempt(AttemptFlow::SignIn, &limits);
            let hung_up = tokio::time::timeout(Duration::from_millis(100), trying).await;
            assert!(hung_up.is_err(), "it waits for the lock");
            lock.rollback().await.expect("rollback");

            for _ in 0..100 {
                if counted(&pool, &limits[0]).await == 1 {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            unreachable!("it was never counted");
        }

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn an_attempt_gives_up_on_counts_that_are_locked_and_is_not_allowed(pool: PgPool) {
            let theirs = over_one_connection(&pool);
            let (limiter, limits) = (PgAttemptLimiter::new(theirs, 1_000), [limit(1)]);
            let lock = hold(&pool, LOCKS_THE_COUNTS).await;

            let failed = limiter.attempt(AttemptFlow::SignIn, &limits).await;

            assert!(why(failed).contains("statement timeout"));
            lock.rollback().await.expect("rollback");
            assert_eq!(attempt(&limiter, &limits).await, Attempt::Allowed);
        }

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn attempts_that_share_keys_do_not_hold_each_other_up_for_good(pool: PgPool) {
            let limiter = PgAttemptLimiter::new(pool.clone(), 1_000);
            let limits = [(); 3].map(|()| limit(3));
            let [first, middle, last] = limits;
            let backwards = [last, middle, first];
            assert_eq!(attempt(&limiter, &limits).await, Attempt::Allowed);
            // Each gets as far as this one, had it begun at its own end.
            let in_the_middle = hold(
                &pool,
                "SELECT FROM identity.attempt_counts \
                 WHERE id = (SELECT id FROM identity.attempt_counts \
                     ORDER BY id LIMIT 1 OFFSET 1) FOR UPDATE",
            )
            .await;

            let (one, other, ()) = tokio::join!(
                attempt(&limiter, &limits),
                attempt(&limiter, &backwards),
                async {
                    wait_for_a_lock(&pool, 2).await;
                    in_the_middle.rollback().await.expect("rollback");
                },
            );

            assert_eq!([one, other], [Attempt::Allowed; 2]);
        }

        /// It waited for the row while another attempt, of a later
        /// transaction, opened the window: by its own time, more than the
        /// window is left.
        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn nobody_is_told_to_wait_for_longer_than_the_window(pool: PgPool) {
            let (limiter, limits) = (PgAttemptLimiter::new(pool.clone(), 1_000), [limit(1)]);
            let mut other = hold(&pool, LOCKS_THE_COUNTS).await;
            let trying = tokio::spawn(async move { attempt(&limiter, &limits).await });
            wait_for_a_lock(&pool, 1).await;
            tokio::time::sleep(Duration::from_millis(300)).await;

            sqlx::query(
                "INSERT INTO identity.attempt_counts \
                 VALUES ($1, $2, 1, clock_timestamp() + interval '1 minute')",
            )
            .bind(Uuid::now_v7())
            .bind(limits[0].key.as_bytes().to_vec())
            .execute(&mut *other)
            .await
            .expect("count one");
            other.commit().await.expect("commit");

            let retry_after = TimeDelta::minutes(1);
            assert_eq!(
                trying.await.expect("it answers"),
                Attempt::Refused { retry_after }
            );
        }

        #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_sweep_passes_over_a_count_in_use(pool: PgPool) {
            let limiter = PgAttemptLimiter::new(pool.clone(), 1_000);
            run(
                &pool,
                "INSERT INTO identity.attempt_counts \
                 SELECT gen_random_uuid(), sha256(n::text::bytea), 1, \
                     now() - n * interval '1 minute' \
                 FROM generate_series(1, 4) AS n",
            )
            .await;
            let trying = hold(
                &pool,
                "UPDATE identity.attempt_counts SET attempts = 2 \
                 WHERE window_ends_at < now() - interval '210 seconds'",
            )
            .await;

            assert_eq!(limiter.delete_ended(2).await.expect("sweep"), 2);
            assert_eq!(limiter.delete_ended(2).await.expect("sweep"), 1);
            assert_eq!(limiter.delete_ended(2).await.expect("sweep"), 0);
            trying.rollback().await.expect("rollback");
            assert_eq!(limiter.delete_ended(2).await.expect("sweep"), 1);
        }
    }
}
