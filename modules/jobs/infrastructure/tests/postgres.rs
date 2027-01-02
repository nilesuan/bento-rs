//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), a job and its unique key end
//! together, what becomes of a key when the database does not answer (ADR
//! 0086), that a count stays quick (ADR 0112), and what a schedule does
//! about a server's wrong clock, a lock and a lost answer (ADR 0225). Ignored
//! by default, like the contract's Postgres run.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use jobs_domain::{
    DeadJob, DeadJobRepository, JobId, JobQueue, QueuedJob, Run, Schedules, TimeClaim, Turn,
    UniqueKey, UniqueKeys,
    authorization::{RETRY_DEAD_JOB, dead_job},
};
use jobs_infrastructure::{ENCRYPTED, PgDeadJobRepository, PgJobQueue, PgSchedules, PgUniqueKeys};
use kernel::{Actor, Change, Clock, ErrorKind, PageRequest, SystemClock, TimeDelta, Timestamp};
use platform::{
    config::EncryptionMode,
    crypto::ModuleKeys,
    database::{Database, PgTimestamp},
    testing::{module_keys, that_hardly_waits_for_locks},
};
use sqlx::{
    PgPool, PgTransaction,
    postgres::{PgPoolOptions, PgSslMode},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};
use uuid::Uuid;

/// The key of the module in `pool`'s database, for an instance as the
/// settings make it by default.
async fn keys_of(pool: &PgPool) -> ModuleKeys {
    module_keys(pool, "jobs", ENCRYPTED, EncryptionMode::On).await
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "jobs.changes").await;
    }

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn each_table_says_whose_rows_it_holds(pool: PgPool) {
        let tables = jobs_infrastructure::TABLES;
        platform::testing::tables_are_listed(&pool, "jobs", tables).await;
    }

    const SWEEP: &str = "reports:Sweep";

    /// Else a key could stay with a job that is gone, when an instance stops
    /// between the two or only the answer to the first is lost.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_job_takes_its_key_with_it_when_it_leaves_the_queue(pool: PgPool) {
        let secret = keys_of(&pool).await;
        let (queue, keys) = (
            PgJobQueue::new(pool.clone(), secret.clone()),
            PgUniqueKeys::new(pool.clone(), secret),
        );
        let key = UniqueKey::of("reports/1");
        let (job, other) = (JobId::generate(), JobId::generate());
        let now = SystemClock.now();
        let until = now + TimeDelta::hours(1);
        for (kind, holder) in [(SWEEP, job), ("reports:Build", other)] {
            let taken = keys.take(kind, key, holder, now, until).await;
            assert_eq!(taken.expect("take"), holder);
        }
        let queued = QueuedJob::new(job, SWEEP, "{}", now, now, None).with_unique_key(Some(key));
        queue.push(&queued).await.expect("push");
        let claimed = queue.claim(now, until, 1).await.expect("claim");

        assert!(queue.complete(&claimed[0]).await.expect("complete"));

        let held: Vec<Uuid> = sqlx::query_scalar("SELECT job_id FROM jobs.unique_keys")
            .fetch_all(&pool)
            .await
            .expect("the keys");
        assert_eq!(held, [other.as_uuid()], "only another kind's");
    }

    /// Holds up every write to the unique keys, until it is rolled back.
    const LOCKS_THE_TABLE: &str = "LOCK TABLE jobs.unique_keys IN SHARE MODE";

    /// Holds up every write to the keys that are there.
    const LOCKS_EACH_KEY: &str = "SELECT id FROM jobs.unique_keys FOR UPDATE";

    async fn hold(pool: &PgPool, lock: &'static str) -> PgTransaction<'static> {
        let mut holding = pool.begin().await.expect("begin");
        sqlx::query(lock).execute(&mut *holding).await.expect(lock);
        holding
    }

    /// Else whatever locks the table of keys would hold up a job of any kind,
    /// a connection for each, and the worker's loop when a job dies there.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn jobs_end_while_the_keys_are_locked(pool: PgPool) {
        let queue = PgJobQueue::new(pool.clone(), keys_of(&pool).await);
        let now = SystemClock.now();
        for key in [None, Some(UniqueKey::of("reports/1"))] {
            let job = QueuedJob::new(JobId::generate(), SWEEP, "{}", now, now, None);
            let added = queue.push(&job.with_unique_key(key)).await;
            assert!(added.expect("push"));
        }
        let until = now + TimeDelta::hours(1);
        let claimed = queue.claim(now, until, 2).await.expect("claim");
        assert_eq!(claimed.len(), 2);

        let lock = hold(&pool, LOCKS_THE_TABLE).await;
        for job in &claimed {
            let ended = tokio::time::timeout(Duration::from_secs(5), queue.complete(job)).await;
            assert!(ended.expect("it ends").expect("complete"), "{job:?}");
        }
        lock.rollback().await.expect("rollback");
        assert_eq!(jobs_left(&pool).await, 0);
    }

    /// As a migration does, for a moment. A session gives up sooner, and then a
    /// job that is done would run again, and one that is queued never.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_becomes_of_a_job_outlasts_a_lock_on_its_table(pool: PgPool) {
        let (serve, secret) = (that_hardly_waits_for_locks(&pool), keys_of(&pool).await);
        let queue = PgJobQueue::new(serve.clone(), secret.clone());
        let dead_jobs = PgDeadJobRepository::new(serve, secret);
        let (now, later) = (SystemClock.now(), SystemClock.now() + TimeDelta::hours(1));
        let job = || QueuedJob::new(JobId::generate(), SWEEP, "{}", now, now, None);
        for _ in 0..4 {
            assert!(queue.push(&job()).await.expect("push"));
        }
        let claimed = queue.claim(now, later, 4).await.expect("claim");
        let [done, failed, put_off, died] = &claimed[..] else {
            panic!("{} claimed", claimed.len());
        };
        let dead = |job: &QueuedJob| DeadJob::new(job, 1, "no", now);
        let (lives, retried, next) = (dead(&job()), dead(&job()), job());
        for job in [&lives, &retried] {
            dead_jobs.insert(job).await.expect("insert");
        }
        let retry = Change::new(
            &Actor::user(Uuid::now_v7()),
            RETRY_DEAD_JOB,
            dead_job(retried.id()),
            now,
        );
        let died = dead(died.job());

        let lock = hold(&pool, "LOCK TABLE jobs.jobs, jobs.dead_jobs").await;
        let of_the_queue = async {
            tokio::try_join!(
                queue.push(&next),
                queue.complete(done),
                queue.retry(failed, later, "no"),
                queue.pass_over(put_off, later, None),
            )
        };
        let of_the_dead = async {
            tokio::try_join!(
                dead_jobs.insert(&died),
                dead_jobs.forget(&lives),
                dead_jobs.forget_retried(&retried, &retry),
            )
        };
        let (of_the_queue, of_the_dead, ()) = tokio::join!(of_the_queue, of_the_dead, async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            lock.rollback().await.expect("rollback");
        });

        assert_eq!(of_the_queue.expect("they wait"), (true, true, (), ()));
        assert_eq!(of_the_dead.expect("they wait"), ((), true, true));
        let (left, given_back): (i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE lease IS NULL AND run_at > now()) \
             FROM jobs.jobs",
        )
        .fetch_one(&pool)
        .await
        .expect("the jobs");
        assert_eq!((left, given_back), (4, 2), "one is new, and one died");
        let kept = dead_jobs.list(None, PageRequest::first(10).expect("a page"));
        assert_eq!(kept.await.expect("the dead jobs").items(), [died]);
    }

    /// Every process counts at each export of its metrics, and most of all
    /// needs the answer when much waits.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_count_stops_at_a_hundred_thousand_jobs_and_still_finds_the_longest_wait(
        pool: PgPool,
    ) {
        let keys = keys_of(&pool).await;
        let now = SystemClock.now();
        for rows in [
            // The one due the longest is the last to be stored.
            "INSERT INTO jobs.jobs (id, kind, payload, run_at, attempts, enqueued_at) \
             SELECT gen_random_uuid(), 'reports:Sweep', '{}', $1 - make_interval(secs => n), 0, $1 \
             FROM generate_series(1, 100001) AS n",
            "INSERT INTO jobs.dead_jobs (id, kind, payload, attempts, enqueued_at, died_at, error) \
             SELECT gen_random_uuid(), 'reports:Sweep', '{}', 1, $1, $1, 'not found' \
             FROM generate_series(1, 100001)",
        ] {
            let stored = sqlx::query(rows)
                .bind(PgTimestamp::from(now))
                .execute(&pool);
            stored.await.expect("the rows");
        }
        // As Postgres does by itself, soon after. It then knows that nearly
        // every job is due, and reads them in no order unless it is told to.
        let analyzed = sqlx::query("ANALYZE jobs.jobs").execute(&pool);
        analyzed.await.expect("analyze");

        let queue = PgJobQueue::new(pool.clone(), keys.clone());
        let backlog = queue.backlog(now).await;
        let dead = PgDeadJobRepository::new(pool, keys).count().await;

        let backlog = backlog.expect("backlog");
        assert_eq!(backlog.due, 100_000);
        let wait = backlog.longest_wait.map(|wait| wait.num_seconds());
        assert_eq!(wait, Some(100_001), "of them all");
        assert_eq!(dead.expect("count"), 100_000);
    }

    /// Else a migration that holds a table would hold a connection of every
    /// process that exports metrics, for as long.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_count_gives_up_on_a_locked_table(pool: PgPool) {
        const LOCKED: &str = "LOCK TABLE jobs.jobs, jobs.dead_jobs IN ACCESS EXCLUSIVE MODE";
        let keys = keys_of(&pool).await;
        let lock = hold(&pool, LOCKED).await;
        let within = Duration::from_secs(5);

        let queue = PgJobQueue::new(pool.clone(), keys.clone());
        let backlog = tokio::time::timeout(within, queue.backlog(SystemClock.now()));
        assert!(backlog.await.expect("it ends").is_err());
        let store = PgDeadJobRepository::new(pool, keys);
        let dead = tokio::time::timeout(within, store.count());
        assert!(dead.await.expect("it ends").is_err());

        lock.rollback().await.expect("rollback");
        assert_eq!(store.count().await.expect("count"), 0, "it answers again");
    }

    /// A replica may lag, and would show jobs that have run since as jobs
    /// that wait. The dead ones are for people, who list them there too.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_backlog_is_read_from_the_writer_and_the_dead_jobs_from_a_replica(pool: PgPool) {
        let gone = PgPoolOptions::new().connect_lazy_with((*pool.connect_options()).clone());
        gone.close().await;
        let keys = keys_of(&pool).await;

        let queue = PgJobQueue::new(Database::new(pool.clone(), gone.clone()), keys.clone());
        let backlog = queue.backlog(SystemClock.now()).await;
        assert_eq!(backlog.expect("from the writer").due, 0);
        let store = PgDeadJobRepository::new(Database::new(gone, pool), keys);
        assert_eq!(store.count().await.expect("from the replica"), 0);
    }

    async fn jobs_left(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM jobs.jobs")
            .fetch_one(pool)
            .await
            .expect("the jobs")
    }

    /// A worker keeps the keys of the jobs it claimed before it runs any,
    /// so a statement that never ends would stop it for good.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_key_that_could_not_be_kept_in_seconds_is_kept_once_the_database_answers(
        pool: PgPool,
    ) {
        let keys = PgUniqueKeys::new(pool.clone(), keys_of(&pool).await);
        let (key, first, second) = (
            UniqueKey::of("reports/1"),
            JobId::generate(),
            JobId::generate(),
        );
        let now = SystemClock.now();
        let until = now + TimeDelta::hours(1);
        let taken = keys.take(SWEEP, key, first, now, until).await;
        assert_eq!(taken.expect("take"), first);

        let lock = hold(&pool, LOCKS_THE_TABLE).await;
        let held = [(SWEEP, key, first)];
        let kept = tokio::time::timeout(Duration::from_secs(10), keys.refresh(&held, until)).await;
        let err = kept.expect("it ends").expect_err("no answer");
        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(
            platform::busy::is_busy(&err),
            "a request gets a 503: {err:?}"
        );
        lock.rollback().await.expect("rollback");

        // It waits until the first job's key says that this job is queued.
        let holder = keys.take(SWEEP, key, second, now, until).await;
        assert_eq!(holder.expect("take"), first);
    }

    /// Else jobs that have ended would hold back their dispatches for an
    /// hour. The later tries take one connection at most, since other modules
    /// may share the pool.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn keys_that_could_not_be_released_are_free_once_the_database_answers(pool: PgPool) {
        let keys = PgUniqueKeys::new(pool.clone(), keys_of(&pool).await);
        let (first, second) = (JobId::generate(), JobId::generate());
        let held = ["reports/1", "reports/2"].map(|key| (SWEEP, UniqueKey::of(key), first));
        let now = SystemClock.now();
        let until = now + TimeDelta::hours(1);
        for (kind, key, job) in held {
            let taken = keys.take(kind, key, job, now, until).await;
            assert_eq!(taken.expect("take"), first);
        }

        let lock = hold(&pool, LOCKS_THE_TABLE).await;
        let (one, two) = held.split_at(1);
        let (released, other) = tokio::join!(keys.release(one), keys.release(two));
        released.expect_err("no answer");
        other.expect_err("no answer");
        // Both are due to be tried again a second from then.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&pool)
        .await
        .expect("the sessions");
        assert_eq!(waiting, 1, "one at a time");
        lock.rollback().await.expect("rollback");

        for (kind, key, _) in held {
            let holder = keys.take(kind, key, second, now, until).await;
            assert_eq!(holder.expect("take"), second);
        }
    }

    /// Else it would hold its connection for as long as the lock lasts, as
    /// would each later try, until the pool had none left for any module. And
    /// it could take the key then, after the later try had found nothing to
    /// free, for a job that is never queued.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_change_that_waits_for_a_lock_is_ended_in_the_database_too(pool: PgPool) {
        let two = PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(3))
            .connect_lazy_with((*pool.connect_options()).clone());
        let keys = PgUniqueKeys::new(two.clone(), keys_of(&pool).await);
        let (key, first, second) = (
            UniqueKey::of("reports/1"),
            JobId::generate(),
            JobId::generate(),
        );
        let now = SystemClock.now();
        let (before, until) = (now - TimeDelta::hours(1), now + TimeDelta::hours(1));
        // A key that expired, for the row that the next take waits for.
        let expired = keys.take(SWEEP, key, JobId::generate(), before, now).await;
        expired.expect("take");

        let lock = hold(&pool, LOCKS_EACH_KEY).await;
        let taken = keys.take(SWEEP, key, first, now, until).await;
        taken.expect_err("no answer");
        let back = tokio::try_join!(two.acquire(), two.acquire());
        drop(back.expect("the pool has both its connections"));
        // Until after the later try, a second from then.
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        lock.rollback().await.expect("rollback");

        let holder = keys.take(SWEEP, key, second, now, until).await;
        assert_eq!(holder.expect("take"), second);
        two.close().await;
    }

    /// A pool for `pool`'s database that never hears the answer to the first
    /// COMMIT it sends: that connection stays silent for `silence`, then
    /// ends, as one may in a failover. The pool's connections go through the
    /// task, and end with it.
    async fn deaf_to_a_commit(pool: &PgPool, silence: Duration) -> (PgPool, JoinHandle<()>) {
        let options = (*pool.connect_options()).clone();
        let database = (options.get_host().to_owned(), options.get_port());
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let relays = tokio::spawn(async move {
            let heard = Arc::new(AtomicBool::new(true));
            let mut relays = JoinSet::new();
            loop {
                let (client, _) = listener.accept().await.expect("accept");
                let database = TcpStream::connect(&database).await.expect("connect");
                relays.spawn(relay(client, database, heard.clone(), silence));
            }
        });
        // In clear, so that the relay can read it.
        let options = options.ssl_mode(PgSslMode::Disable);
        let pool = PgPoolOptions::new().connect_lazy_with(options.host("127.0.0.1").port(port));
        (pool, relays)
    }

    /// Passes on what `client` and `database` send each other, until `client`
    /// sends a COMMIT while `heard` is true: then `heard` is false, and once
    /// `database` has answered, both connections stay silent for `silence`,
    /// then end.
    async fn relay(
        mut client: TcpStream,
        mut database: TcpStream,
        heard: Arc<AtomicBool>,
        silence: Duration,
    ) {
        let mut asks = Vec::with_capacity(8_192);
        let mut answers = Vec::with_capacity(8_192);
        let mut silent = false;
        loop {
            tokio::select! {
                read = client.read_buf(&mut asks) => {
                    let commits = asks.windows(6).any(|word| word == b"COMMIT");
                    silent |= commits && heard.swap(false, Ordering::SeqCst);
                    if !matches!(read, Ok(1..)) || database.write_all(&asks).await.is_err() {
                        return;
                    }
                    asks.clear();
                }
                read = database.read_buf(&mut answers) => {
                    if silent {
                        tokio::time::sleep(silence).await;
                        return;
                    }
                    if !matches!(read, Ok(1..)) || client.write_all(&answers).await.is_err() {
                        return;
                    }
                    answers.clear();
                }
            }
        }
    }

    /// Taken out a second time, it would not be there, and so be said to be
    /// another claim's: the dead job kept for one that died would then be
    /// deleted, and the job lost.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_job_whose_end_has_no_answer_is_not_said_to_be_another_claims(pool: PgPool) {
        let keys = keys_of(&pool).await;
        let queue = PgJobQueue::new(pool.clone(), keys.clone());
        let now = SystemClock.now();
        let job = QueuedJob::new(JobId::generate(), SWEEP, "{}", now, now, None)
            .with_unique_key(Some(UniqueKey::of("reports/1")));
        assert!(queue.push(&job).await.expect("push"));
        let until = now + TimeDelta::hours(1);
        let claimed = queue.claim(now, until, 1).await.expect("claim");

        let (deaf, relays) = deaf_to_a_commit(&pool, Duration::ZERO).await;
        let ended = PgJobQueue::new(deaf.clone(), keys);
        let ended = ended.complete(&claimed[0]).await;

        ended.expect_err("no answer");
        assert_eq!(jobs_left(&pool).await, 0, "it ended all the same");
        relays.abort();
        deaf.close().await;
    }

    /// Else it would be held, for a minute, by a job that is never queued.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_key_taken_by_a_change_whose_answer_was_lost_is_freed_again(pool: PgPool) {
        let (deaf, relays) = deaf_to_a_commit(&pool, Duration::from_secs(60)).await;
        let (key, first, second) = (
            UniqueKey::of("reports/1"),
            JobId::generate(),
            JobId::generate(),
        );
        let now = SystemClock.now();
        let until = now + TimeDelta::hours(1);

        let secret = keys_of(&pool).await;
        let keys = PgUniqueKeys::new(deaf.clone(), secret.clone());
        let take = keys.take(SWEEP, key, first, now, until);
        let (taken, holder) =
            tokio::join!(tokio::time::timeout(Duration::from_secs(10), take), async {
                // Well before the take fails, three seconds from its start.
                tokio::time::sleep(Duration::from_secs(1)).await;
                sqlx::query_scalar::<_, Uuid>("SELECT job_id FROM jobs.unique_keys")
                    .fetch_one(&pool)
                    .await
            });
        taken.expect("it ends").expect_err("no answer");
        assert_eq!(
            holder.expect("a key"),
            first.as_uuid(),
            "taken all the same"
        );

        let holder = PgUniqueKeys::new(pool.clone(), secret)
            .take(SWEEP, key, second, now, until)
            .await;
        assert_eq!(holder.expect("take"), second);
        relays.abort();
        deaf.close().await;
    }

    const MINUTE: TimeDelta = TimeDelta::minutes(1);

    /// A try of the job that the schedule of [`SWEEP`] queued for `time`.
    fn run_for(time: Timestamp) -> Run {
        Run {
            id: Uuid::now_v7(),
            job: JobId::generate(),
            time,
            queued_at: Some(time),
        }
    }

    /// Else one server whose clock is hours ahead would leave out, for every
    /// other, the times until then. Nor does it queue a time that has come: the
    /// job would be due only by its own clock, and hold up the next ones.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_server_whose_clock_is_far_ahead_of_the_databases_is_refused(pool: PgPool) {
        let schedules = PgSchedules::new(pool.clone());
        let (me, now) = (Uuid::now_v7(), SystemClock.now());
        let far = now + TimeDelta::minutes(6);

        let claimed = schedules.claim(SWEEP, now, me, far, MINUTE).await;
        let passed = schedules.pass(SWEEP, far).await;

        for refused in [claimed.map(|_| ()), passed] {
            let why = format!("{:?}", refused.expect_err("the clock is wrong"));
            assert!(why.contains("this server's clock is wrong"), "{why}");
            assert!(why.contains(SWEEP), "{why}");
        }
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs.schedules")
            .fetch_one(&pool)
            .await
            .expect("count");
        assert_eq!(kept, 0);

        // Clocks that differ by minutes work together. The schedule begins by
        // the earlier of the two, so the time that is near is its next.
        let near = now + TimeDelta::minutes(4);
        let claimed = schedules.claim(SWEEP, near, me, near, MINUTE).await;
        assert_eq!(claimed.expect("claim"), TimeClaim::Taken);
        schedules.pass(SWEEP, near).await.expect("pass");
        let claimed = schedules.claim(SWEEP, near, me, near, MINUTE).await;
        assert_eq!(claimed.expect("claim"), TimeClaim::Done(near));
    }

    /// Else a server whose clock is ahead, and which then stops, would hold up
    /// every other for as much longer, and one whose clock is behind would hold
    /// nothing at all.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn how_long_a_claim_or_a_run_holds_goes_by_the_databases_clock(pool: PgPool) {
        let schedules = PgSchedules::new(pool);
        let now = SystemClock.now();
        let second = TimeDelta::seconds(1);
        let (ahead, behind) = (now + TimeDelta::minutes(4), now - TimeDelta::hours(3));
        for (kind, clock) in [(SWEEP, ahead), ("reports:Build", behind)] {
            schedules.pass(kind, behind).await.expect("pass");
            let (stops, other) = (Uuid::now_v7(), Uuid::now_v7());
            let claimed = schedules.claim(kind, now, stops, clock, second).await;
            assert_eq!(claimed.expect("claim"), TimeClaim::Taken);
            let (first, next) = (run_for(now), run_for(now + second));
            let begun = schedules.begin_run(kind, first, clock, second).await;
            assert_eq!(begun.expect("begin"), Turn::Begun(now));

            let later = now + second;
            let claimed = schedules.claim(kind, later, other, now, MINUTE).await;
            assert_eq!(claimed.expect("claim"), TimeClaim::Held);
            let begun = schedules.begin_run(kind, next, now, MINUTE).await;
            assert_eq!(begun.expect("begin"), Turn::Busy);
            tokio::time::sleep(Duration::from_secs(1)).await;
            let claimed = schedules.claim(kind, later, other, now, MINUTE).await;
            assert_eq!(claimed.expect("claim"), TimeClaim::Taken);
            let begun = schedules.begin_run(kind, next, now, MINUTE).await;
            assert_eq!(begun.expect("begin"), Turn::Begun(later));
        }
    }

    /// Else whatever locks the table would hold up the scheduler for as long,
    /// and take a connection from everything else for each of its looks.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_locked_schedule_fails_within_seconds_and_keeps_no_connection(pool: PgPool) {
        let two = PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(3))
            .connect_lazy_with((*pool.connect_options()).clone());
        let schedules = PgSchedules::new(two.clone());
        let (me, now) = (Uuid::now_v7(), SystemClock.now());
        let before = now - TimeDelta::hours(1);
        schedules.pass(SWEEP, before).await.expect("pass");

        let lock = hold(&pool, LOCKS_EACH_SCHEDULE).await;
        let within = Duration::from_secs(4);
        let all = tokio::time::timeout(within, async {
            // At once, in a pool of two: some wait for a connection too.
            tokio::join!(
                async { schedules.claim(SWEEP, now, me, now, MINUTE).await.is_err() },
                async { schedules.note(SWEEP, now, me, None).await.is_err() },
                async { schedules.pass(SWEEP, now).await.is_err() },
                async {
                    schedules
                        .begin_run(SWEEP, run_for(now), now, MINUTE)
                        .await
                        .is_err()
                },
            )
        });
        assert_eq!(all.await.expect("they end"), (true, true, true, true));
        let back = tokio::try_join!(two.acquire(), two.acquire());
        drop(back.expect("the pool has both its connections"));
        // Ended in the database too: they change nothing later.
        lock.rollback().await.expect("rollback");
        tokio::time::sleep(Duration::from_millis(100)).await;

        let claimed = schedules.claim(SWEEP, now, me, now, MINUTE).await;
        assert_eq!(claimed.expect("claim"), TimeClaim::Taken);
        two.close().await;
    }

    /// Holds up every change to the schedules that are there.
    const LOCKS_EACH_SCHEDULE: &str = "SELECT id FROM jobs.schedules FOR UPDATE";

    /// The instance asks again, and is not taken for another that holds it.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_claim_whose_answer_was_lost_is_the_instances_own_when_it_asks_again(pool: PgPool) {
        let (me, now) = (Uuid::now_v7(), SystemClock.now());
        let before = now - TimeDelta::hours(1);
        let schedules = PgSchedules::new(pool.clone());
        schedules.pass(SWEEP, before).await.expect("pass");
        let (deaf, relays) = deaf_to_a_commit(&pool, Duration::ZERO).await;

        let lost = PgSchedules::new(deaf.clone());
        let lost = lost.claim(SWEEP, now, me, now, MINUTE).await;

        lost.expect_err("no answer");
        let another = schedules.claim(SWEEP, now, Uuid::now_v7(), now, MINUTE);
        assert_eq!(another.await.expect("claim"), TimeClaim::Held, "it is made");
        let again = schedules.claim(SWEEP, now, me, now, MINUTE).await;
        assert_eq!(again.expect("claim"), TimeClaim::Taken);
        relays.abort();
        deaf.close().await;
    }

    /// Begins `run` as soon as no other goes, which is to be within seconds.
    async fn begin_soon(schedules: &PgSchedules, run: Run) -> Turn {
        let soon = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let now = SystemClock.now();
                match schedules.begin_run(SWEEP, run, now, MINUTE).await {
                    Ok(Turn::Busy) => tokio::time::sleep(Duration::from_millis(100)).await,
                    turn => return turn.expect("begin"),
                }
            }
        });
        soon.await.expect("the other has ended")
    }

    /// Else each other run would wait for as long as one may take, for a job
    /// that was put off and does not run.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_run_that_began_without_an_answer_is_ended_again(pool: PgPool) {
        let schedules = PgSchedules::new(pool.clone());
        let now = SystemClock.now();
        let (first, next) = (run_for(now), run_for(now + MINUTE));
        let (deaf, relays) = deaf_to_a_commit(&pool, Duration::ZERO).await;

        let hears_nothing = PgSchedules::new(deaf.clone());
        let lost = hears_nothing.begin_run(SWEEP, first, now, MINUTE).await;

        lost.expect_err("no answer");
        let begun = schedules.begin_run(SWEEP, next, now, MINUTE).await;
        assert_eq!(begun.expect("begin"), Turn::Busy, "it began all the same");
        let begun = begin_soon(&schedules, next).await;
        assert_eq!(begun, Turn::Begun(next.time));
        relays.abort();
        deaf.close().await;
    }

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_run_whose_end_could_not_be_noted_is_ended_later(pool: PgPool) {
        let schedules = PgSchedules::new(pool.clone());
        let now = SystemClock.now();
        let (first, next) = (run_for(now), run_for(now + MINUTE));
        let begun = schedules.begin_run(SWEEP, first, now, MINUTE).await;
        assert_eq!(begun.expect("begin"), Turn::Begun(now));

        let lock = hold(&pool, LOCKS_EACH_SCHEDULE).await;
        let ended = schedules.end_run(SWEEP, first.id).await;
        ended.expect_err("the row is locked");
        lock.rollback().await.expect("rollback");

        let begun = begin_soon(&schedules, next).await;
        assert_eq!(begun, Turn::Begun(next.time));
    }
}
