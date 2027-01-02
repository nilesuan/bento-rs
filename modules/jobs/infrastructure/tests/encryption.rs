//! What the module's key does to the jobs that Postgres keeps (ADR 0184), as
//! only its tables can show: where what a job carries is readable, what
//! becomes of a job that does not open, and how instances with another
//! setting, another version of the key or another release read each other's
//! rows. Ignored by default, like the contract's Postgres run.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    time::{Duration, Instant},
};

use jobs_domain::{
    ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, QueuedJob, UniqueKey, UniqueKeys,
};
use jobs_infrastructure::{ENCRYPTED, PgDeadJobRepository, PgJobQueue, PgUniqueKeys};
use kernel::{AppError, Clock, PageRequest, SystemClock, TenantId, TimeDelta, Timestamp};
use platform::{
    config::EncryptionMode,
    crypto::{ModuleKeys, Renewed},
    database::PgTimestamp,
    testing::{
        encrypted_columns_are_there, is_readable_in, module_keys, that_finds_by_any_id,
        without_the_root_key,
    },
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

const ON: EncryptionMode = EncryptionMode::On;
const BOTH: EncryptionMode = EncryptionMode::Both;
const OFF: EncryptionMode = EncryptionMode::Off;

const SWEEP: &str = "reports:Sweep";

/// An instance on `pool`'s database: its queue, its unique keys, its dead
/// jobs, and what encrypts them.
struct Instance {
    queue: PgJobQueue,
    unique: PgUniqueKeys,
    dead: PgDeadJobRepository,
    keys: ModuleKeys,
}

/// One that starts now, with `APP_ENCRYPTION` set to `mode`.
async fn instance(pool: &PgPool, mode: EncryptionMode) -> Instance {
    let keys = module_keys(pool, "jobs", ENCRYPTED, mode).await;
    Instance {
        queue: PgJobQueue::new(pool.clone(), keys.clone()),
        unique: PgUniqueKeys::new(pool.clone(), keys.clone()),
        dead: PgDeadJobRepository::new(pool.clone(), keys.clone()),
        keys,
    }
}

/// A new version of the key, and every row anew with it, as `bento keys
/// rotate jobs` does.
async fn rotate(keys: &ModuleKeys) {
    keys.new_version().await.expect("a new version");
    let mut renewed = Renewed::default();
    keys.renew(&mut renewed).await.expect("over every row");
    assert_eq!(renewed.left_out(), 0, "each row is written anew");
}

/// To the microsecond, as Postgres keeps a time.
fn now() -> Timestamp {
    SystemClock.now().trunc_subsecs(6)
}

/// A job that carries `payload`, due since `ago` seconds.
fn job(payload: &str, ago: i64) -> QueuedJob {
    let due = now() - TimeDelta::seconds(ago);
    QueuedJob::new(JobId::generate(), SWEEP, payload, due, due, None)
}

fn dead(payload: &str, error: &str, ago: i64) -> DeadJob {
    let died = now() - TimeDelta::seconds(ago);
    let (id, kind) = (JobId::generate(), SWEEP.to_owned());
    let (payload, error) = (payload.to_owned(), error.to_owned());
    DeadJob::restore(id, kind, payload, 3, died, died, error, None)
}

/// What each of the jobs that one claim at `now` takes carries.
async fn claim(queue: &PgJobQueue, now: Timestamp, limit: u32) -> Vec<ClaimedJob> {
    let claimed = queue.claim(now, now + TimeDelta::minutes(5), limit).await;
    claimed.expect("a claim fails for no job")
}

fn payloads(claimed: &[ClaimedJob]) -> Vec<&str> {
    claimed.iter().map(|claim| claim.job().payload()).collect()
}

async fn write(pool: &PgPool, statement: &'static str, one: Uuid, other: Uuid) {
    let written = sqlx::query(statement).bind(one).bind(other);
    let written = written.execute(pool).await.expect("a valid statement");
    assert_ne!(written.rows_affected(), 0, "it changes something");
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_migrations_make_what_encryption_needs(pool: PgPool) {
        encrypted_columns_are_there(&pool, "jobs", ENCRYPTED).await;
    }

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_a_job_carries_is_readable_in_a_table_only_where_the_setting_says_so(
        pool: PgPool,
    ) {
        for (mode, name) in [(ON, "ada"), (BOTH, "bob"), (OFF, "cy")] {
            let jobs = instance(&pool, mode).await;
            let (email, error) = (format!("{name}@mail.test"), format!("no mailbox {name}2"));
            let key = UniqueKey::of(&email);
            let queued = job(&email, 0).with_unique_key(Some(key));
            let until = now() + TimeDelta::hours(1);
            let taken = jobs.unique.take(SWEEP, key, queued.id(), now(), until);
            assert_eq!(taken.await.expect("take"), queued.id());
            assert!(jobs.queue.push(&queued).await.expect("push"));
            let held = [(SWEEP, key, queued.id())];
            jobs.unique.refresh(&held, until).await.expect("refresh");
            let claimed = claim(&jobs.queue, now(), 1).await;
            assert_eq!(payloads(&claimed), [email.as_str()]);
            let later = now() + TimeDelta::hours(9);
            let retried = jobs.queue.retry(&claimed[0], later, &error).await;
            retried.expect("retry");
            jobs.dead
                .insert(&dead(&email, &error, 0))
                .await
                .expect("insert");

            let hash = hex(key.hash().expect("its hash"));
            for (table, text) in [
                ("jobs.jobs", &email),
                ("jobs.jobs", &error),
                ("jobs.jobs", &hash),
                ("jobs.dead_jobs", &email),
                ("jobs.dead_jobs", &error),
                ("jobs.unique_keys", &hash),
            ] {
                assert_eq!(
                    is_readable_in(&pool, table, text).await,
                    mode != ON,
                    "{table}: {text} with {mode:?}"
                );
            }
            let (coded,): (bool,) = sqlx::query_as(
                "SELECT key_code IS NOT NULL FROM jobs.unique_keys WHERE job_id = $1",
            )
            .bind(queued.id().as_uuid())
            .fetch_one(&pool)
            .await
            .expect("the key");
            assert_eq!(coded, mode != OFF);
            sqlx::query("DELETE FROM jobs.jobs")
                .execute(&pool)
                .await
                .expect("done with it");
        }
    }

    /// Else whoever can write to the table once could stop every job, or run
    /// one as what it is not.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_job_that_does_not_open_is_set_aside_untried_and_holds_up_no_other(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        let whole = job("whole", 1);
        let broken = [
            // Each is due before the whole one. Nothing here puts right what
            // somebody changed; a rotation or another instance may do so for
            // what is readable alone, or of a version that is not there.
            (
                "UPDATE jobs.jobs SET kind = 'users:EraseUserData' WHERE id = $1 OR id = $2 AND false",
                60,
            ),
            (
                "UPDATE jobs.jobs AS one SET encrypted_payload = other.encrypted_payload \
                 FROM jobs.jobs AS other WHERE one.id = $1 AND other.id = $2",
                60,
            ),
            (
                "UPDATE jobs.jobs SET encrypted_payload = NULL, payload = 'readable' \
                 WHERE id = $1 OR id = $2 AND false",
                1,
            ),
            (
                "UPDATE jobs.jobs SET key_version = 99 WHERE id = $1 OR id = $2 AND false",
                1,
            ),
        ];
        jobs.queue.push(&whole).await.expect("push");
        let mut minutes = BTreeMap::new();
        for (statement, wait) in broken {
            let one = job("broken", 100);
            jobs.queue.push(&one).await.expect("push");
            let (id, other) = (one.id().as_uuid(), whole.id().as_uuid());
            write(&pool, statement, id, other).await;
            minutes.insert(id, wait);
        }

        let start = now();
        let claimed = claim(&jobs.queue, start, 1).await;

        assert_eq!(payloads(&claimed), ["whole"], "in the same claim");
        assert!(claim(&jobs.queue, start, 10).await.is_empty());
        let rows: Vec<(Uuid, PgTimestamp, i32, Option<Uuid>)> = sqlx::query_as(
            "SELECT id, run_at, attempts, lease FROM jobs.jobs WHERE id <> $1 ORDER BY id",
        )
        .bind(whole.id().as_uuid())
        .fetch_all(&pool)
        .await
        .expect("the jobs that do not open");
        assert_eq!(rows.len(), minutes.len(), "none is lost");
        for (id, run_at, attempts, lease) in &rows {
            let due = start + TimeDelta::minutes(minutes[id]);
            assert_eq!(Timestamp::from(*run_at), due, "looked at again");
            assert_eq!((*attempts, *lease), (0, None), "never tried");
        }

        // Once somebody has put them right, they run.
        let undo = "UPDATE jobs.jobs SET kind = $1 WHERE kind = 'users:EraseUserData'";
        let undone = sqlx::query(undo).bind(SWEEP).execute(&pool).await;
        assert_eq!(undone.expect("undo").rows_affected(), 1);
        let claimed = claim(&jobs.queue, start + TimeDelta::hours(2), 10).await;
        assert_eq!(payloads(&claimed), ["whole", "broken"]);
        assert_eq!(claimed[1].job().attempts(), 1);
    }

    /// Else whoever can write to the tables once could have a tenant's job read
    /// what another has, or an admin retry it there.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_job_opens_for_the_tenant_that_it_was_queued_in_alone(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        let (acme, globex) = (TenantId::generate(), TenantId::generate());
        for (queued_in, moved_to) in [
            (None, Some(acme)),
            (Some(acme), None),
            (Some(acme), Some(globex)),
        ] {
            let one = job("moved", 100).in_tenant(queued_in);
            let died = dead("moved", "why it died", 100).in_tenant(queued_in);
            jobs.queue.push(&one).await.expect("push");
            jobs.dead.insert(&died).await.expect("insert");
            for (id, statement) in [
                (
                    one.id(),
                    "UPDATE jobs.jobs SET tenant_id = $2 WHERE id = $1",
                ),
                (
                    died.id(),
                    "UPDATE jobs.dead_jobs SET tenant_id = $2 WHERE id = $1",
                ),
            ] {
                let moved = sqlx::query(statement)
                    .bind(id.as_uuid())
                    .bind(moved_to.map(TenantId::as_uuid))
                    .execute(&pool)
                    .await;
                assert_eq!(moved.expect("update").rows_affected(), 1);
            }

            assert!(claim(&jobs.queue, now(), 10).await.is_empty(), "set aside");
            let found = jobs.dead.find(died.id()).await;
            found.expect_err("nobody retries or reads it");
        }
    }

    /// Whoever can write to the tables can give a job a time that Bento does
    /// not hold. It holds up no other, neither one that waits nor one on the
    /// list of the dead, on whatever page.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_time_out_of_range_holds_up_no_other_job(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        let mut listed = Vec::new();
        for (ago, time) in (0..12).zip(["infinity", "20000-01-01", "-infinity"].iter().cycle()) {
            let (whole, edited) = (job("whole", ago), job("edited", ago));
            for job in [&whole, &edited] {
                jobs.queue.push(job).await.expect("push");
            }
            let (died, hidden) = (dead("{}", "no", ago), dead("{}", "no", ago));
            for job in [&died, &hidden] {
                jobs.dead.insert(job).await.expect("insert");
            }
            listed.push(died.id());
            for (statement, id) in [
                (
                    "UPDATE jobs.jobs SET enqueued_at = $2::text::timestamptz, \
                         passed_over_at = $2::text::timestamptz WHERE id = $1",
                    edited.id(),
                ),
                (
                    "UPDATE jobs.dead_jobs SET died_at = $2::text::timestamptz WHERE id = $1",
                    hidden.id(),
                ),
            ] {
                let edited = sqlx::query(statement).bind(id.as_uuid()).bind(time);
                let edited = edited.execute(&pool).await.expect("it takes any time");
                assert_eq!(edited.rows_affected(), 1);
            }
        }
        let start = now();

        let claimed = claim(&jobs.queue, start, 100).await;

        let mut found = payloads(&claimed);
        found.sort_unstable();
        assert_eq!(found, [["edited"; 12], ["whole"; 12]].concat());
        for claimed in claimed.iter().filter(|one| one.job().payload() == "edited") {
            let job = claimed.job();
            assert_eq!((job.enqueued_at(), job.passed_over_at()), (start, None));
        }
        let mut dead = Vec::new();
        let mut request = PageRequest::first(5);
        loop {
            let page = jobs.dead.list(None, request.expect("a page")).await;
            let page = page.expect("the list").map(|job| job.id());
            let next = page.next_cursor().cloned();
            dead.extend(page.into_items());
            let Some(next) = next else { break };
            request = PageRequest::after(next, 5);
        }
        assert_eq!(dead, listed);
        let last = jobs
            .dead
            .list(Some(SWEEP), PageRequest::last(2).expect("a page"));
        let last = last.await.expect("the list").map(|job| job.id());
        assert_eq!(last.items(), &listed[10..]);
    }

    /// Else a claim would wait as often as there are such jobs, and outlast
    /// the leases of those that it holds.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_claim_waits_once_for_a_version_that_it_cannot_read(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        for _ in 0..10 {
            jobs.queue.push(&job("closed", 100)).await.expect("push");
        }
        let unknown = sqlx::query("UPDATE jobs.jobs SET key_version = 99");
        unknown.execute(&pool).await.expect("update");
        jobs.queue.push(&job("whole", 1)).await.expect("push");
        let mut other = pool.begin().await.expect("begin");
        let lock = sqlx::query("LOCK TABLE jobs.data_keys IN ACCESS EXCLUSIVE MODE");
        lock.execute(&mut *other).await.expect("lock");

        let started = Instant::now();
        let claimed = claim(&jobs.queue, now(), 20).await;

        let took = started.elapsed();
        assert_eq!(payloads(&claimed), ["whole"]);
        assert!(took >= Duration::from_secs(1), "it waits: {took:?}");
        assert!(
            took < Duration::from_secs(6),
            "once, not ten times: {took:?}"
        );
    }

    /// Many at the front of the queue take several claims, not for ever:
    /// whether somebody changed them, or their version of the key is gone.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn jobs_that_do_not_open_are_passed_however_many_are_due(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        for statement in [
            "UPDATE jobs.jobs SET kind = 'users:EraseUserData'",
            "UPDATE jobs.jobs SET key_version = 99",
        ] {
            for _ in 0..100 {
                jobs.queue.push(&job("broken", 100)).await.expect("push");
            }
            let broken = sqlx::query(statement).execute(&pool).await;
            broken.expect("update");
            jobs.queue.push(&job("whole", 1)).await.expect("push");

            let start = now();
            let mut claims = 0;
            let claimed = loop {
                claims += 1;
                assert!(claims <= 5, "each passes twenty at least, not one a slot");
                let claimed = claim(&jobs.queue, start, 1).await;
                if !claimed.is_empty() {
                    break claimed;
                }
            };

            assert_eq!(payloads(&claimed), ["whole"], "{statement}");
            let done = sqlx::query("DELETE FROM jobs.jobs").execute(&pool).await;
            done.expect("delete");
        }
    }

    /// Else a worker that was left out when the root key was changed would take
    /// nearly every job from those that can run it.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_worker_without_the_root_key_leaves_the_jobs_to_the_others(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        let left_out = PgJobQueue::new(pool.clone(), without_the_root_key(&jobs.keys));
        for _ in 0..12 {
            jobs.queue.push(&job("whole", 100)).await.expect("push");
        }
        let start = now();
        let after = |seconds| start + TimeDelta::seconds(seconds);

        // No more than it has places for, then none for ten seconds, and one
        // after that.
        for seconds in [0, 9, 10] {
            assert!(claim(&left_out, after(seconds), 4).await.is_empty());
        }

        let later = after(70);
        for (at, expected) in [(start, 12 - 4 - 1), (after(60), 4), (later, 1)] {
            let claimed = claim(&jobs.queue, at, 20).await;
            assert_eq!(payloads(&claimed), vec!["whole"; expected]);
            assert!(claimed.iter().all(|one| one.job().attempts() == 1));
            for one in &claimed {
                jobs.queue.complete(one).await.expect("complete");
            }
        }

        // It passes those that no instance opens all the same.
        for _ in 0..30 {
            jobs.queue.push(&job("broken", 100)).await.expect("push");
        }
        let broken = sqlx::query("UPDATE jobs.jobs SET key_version = 0");
        broken.execute(&pool).await.expect("update");
        jobs.queue.push(&job("whole", 1)).await.expect("push");
        assert!(claim(&left_out, later, 4).await.is_empty());
        let set_aside = "SELECT count(*) FROM jobs.jobs WHERE run_at > $1";
        let set_aside = sqlx::query_scalar(set_aside).bind(PgTimestamp::from(later));
        let set_aside: i64 = set_aside.fetch_one(&pool).await.expect("how many");
        assert_eq!(set_aside, 31, "the one behind them took a place");
    }

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_dead_job_opens_only_in_its_own_row_as_what_it_was(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        let older = dead("older", "why it died", 200);
        jobs.dead.insert(&older).await.expect("insert");
        for statement in [
            "UPDATE jobs.dead_jobs SET kind = 'users:EraseUserData' WHERE id = $1 OR id = $2 AND false",
            "UPDATE jobs.dead_jobs AS one SET encrypted_payload = other.encrypted_payload \
             FROM jobs.dead_jobs AS other WHERE one.id = $1 AND other.id = $2",
            "UPDATE jobs.dead_jobs AS one SET encrypted_error = other.encrypted_error \
             FROM jobs.dead_jobs AS other WHERE one.id = $1 AND other.id = $2",
            "UPDATE jobs.dead_jobs SET encrypted_payload = encrypted_error \
             WHERE id = $1 OR id = $2 AND false",
            "UPDATE jobs.dead_jobs SET encrypted_payload = NULL, payload = 'readable' \
             WHERE id = $1 OR id = $2 AND false",
            "UPDATE jobs.dead_jobs SET key_version = 99 WHERE id = $1 OR id = $2 AND false",
        ] {
            let newer = dead("newer", "it died too", 100);
            jobs.dead.insert(&newer).await.expect("insert");
            let found = jobs.dead.find(newer.id()).await.expect("find");
            assert_eq!(found.as_ref(), Some(&newer));

            write(&pool, statement, newer.id().as_uuid(), older.id().as_uuid()).await;

            let found = jobs.dead.find(newer.id()).await;
            found.expect_err("nobody retries or reads it");
            // A page is filled with the next, and has no gap.
            let page = jobs.dead.list(None, PageRequest::first(1).expect("a page"));
            let page = page.await.expect("a list").into_items();
            assert_eq!(page, std::slice::from_ref(&older));
            assert_eq!(jobs.dead.count().await.expect("count"), 2, "it is counted");
            let gone = sqlx::query("DELETE FROM jobs.dead_jobs WHERE id = $1");
            let gone = gone.bind(newer.id().as_uuid()).execute(&pool).await;
            assert_eq!(gone.expect("delete").rows_affected(), 1);
        }
    }

    /// Whoever can create an operator in the database chooses which row a
    /// query finds. An admin retries or deletes what this shows them.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_dead_job_that_was_not_asked_for_is_not_shown(pool: PgPool) {
        let (asked, other) = (dead("asked", "why", 100), dead("other", "why", 100));
        let honest = instance(&pool, ON).await;
        for job in [&asked, &other] {
            honest.dead.insert(job).await.expect("insert");
        }
        let lied_to = that_finds_by_any_id(&pool, other.id().as_uuid()).await;
        let lied_to = instance(&lied_to, ON).await;

        let shown = lied_to.dead.find(asked.id()).await;

        let refused = shown.expect_err("a job that nobody asked for");
        let why = std::error::Error::source(&refused).expect("why");
        let asked = "a query for rows of jobs.dead_jobs by their ids gave one that it did not ask \
                     for";
        assert!(why.to_string().starts_with(asked), "{why}");
        let shown = lied_to.dead.find(other.id()).await;
        assert_eq!(shown.expect("the one that was asked for"), Some(other));
    }

    /// Between the tables a job is encrypted anew: what one holds opens in no
    /// other.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_job_that_dies_and_is_queued_again_is_encrypted_for_the_table_it_is_in(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        jobs.queue.push(&job("carried", 1)).await.expect("push");
        let start = now();
        let claimed = claim(&jobs.queue, start, 1).await;
        let died = claimed[0].job();
        let (id, kind) = (died.id(), died.kind().to_owned());
        let payload = died.payload().to_owned();
        let its = DeadJob::restore(id, kind, payload, 1, start, start, "why".into(), None);
        jobs.dead.insert(&its).await.expect("insert");
        assert!(jobs.queue.complete(&claimed[0]).await.expect("complete"));

        let found = jobs.dead.find(id).await.expect("find").expect("found");
        assert_eq!((found.payload(), found.error()), ("carried", "why"));
        let again = QueuedJob::new(id, found.kind(), found.payload(), start, start, None);
        jobs.queue.push(&again).await.expect("push");
        let moved = "UPDATE jobs.jobs AS one SET encrypted_payload = other.encrypted_payload \
                     FROM jobs.dead_jobs AS other WHERE one.id = $1 AND other.id = $2";
        write(&pool, moved, id.as_uuid(), id.as_uuid()).await;

        assert!(claim(&jobs.queue, start, 1).await.is_empty(), "moved as is");
        let gone = sqlx::query("DELETE FROM jobs.jobs").execute(&pool).await;
        gone.expect("delete");
        jobs.queue.push(&again).await.expect("push");
        let claimed = claim(&jobs.queue, start, 1).await;
        assert_eq!(payloads(&claimed), ["carried"]);
    }

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn jobs_that_wait_or_run_while_the_key_changes_end_with_what_they_had(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        let key = UniqueKey::of("reports/1");
        let until = now() + TimeDelta::hours(1);
        let running = job("runs", 9).with_unique_key(Some(key));
        let taken = jobs.unique.take(SWEEP, key, running.id(), now(), until);
        assert_eq!(taken.await.expect("take"), running.id());
        jobs.queue.push(&running).await.expect("push");
        let held = [(SWEEP, key, running.id())];
        jobs.unique.refresh(&held, until).await.expect("refresh");
        let first = claim(&jobs.queue, now(), 1).await;
        for (payload, ago) in [("one", 8), ("two", 7)] {
            jobs.queue.push(&job(payload, ago)).await.expect("push");
        }
        let its = dead("dead", "why", 1);
        jobs.dead.insert(&its).await.expect("insert");

        rotate(&jobs.keys).await;

        for table in ["jobs.jobs", "jobs.dead_jobs"] {
            let versions: Vec<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT DISTINCT key_version FROM {table}"
            )))
            .fetch_all(&pool)
            .await
            .expect("the versions");
            assert_eq!(versions, [2], "{table}");
        }
        // One that starts now, and one that ran before.
        for jobs in [&instance(&pool, ON).await, &jobs] {
            jobs.queue.push(&job("three", 6)).await.expect("push");
            let holder = jobs
                .unique
                .take(SWEEP, key, JobId::generate(), now(), until);
            assert_eq!(holder.await.expect("take"), running.id(), "held still");
            let found = jobs.dead.find(its.id()).await.expect("find");
            assert_eq!(found.as_ref(), Some(&its));
        }
        let claimed = claim(&jobs.queue, now(), 10).await;
        assert_eq!(payloads(&claimed), ["one", "two", "three", "three"]);
        assert!(jobs.queue.complete(&first[0]).await.expect("complete"));
        let next = JobId::generate();
        let free = jobs.unique.take(SWEEP, key, next, now(), until).await;
        assert_eq!(free.expect("take"), next, "freed with its job");
    }

    /// A job, the unique key it holds and a dead job, as an instance of the
    /// release before writes them.
    async fn write_as_before(pool: &PgPool, id: Uuid, key: &UniqueKey) -> Result<(), sqlx::Error> {
        let hash = key.hash().expect("its hash").as_slice();
        sqlx::query(
            "INSERT INTO jobs.jobs (id, kind, payload, run_at, attempts, enqueued_at, last_error, \
             trace, passed_over_at, unique_key) \
             VALUES ($1, $2, 'before', now() - interval '1 minute', 1, now(), 'failed before', \
             NULL, NULL, $3)",
        )
        .bind(id)
        .bind(SWEEP)
        .bind(hash)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO jobs.unique_keys (id, kind, key_hash, job_id, queued, expires_at) \
             VALUES (gen_random_uuid(), $2, $3, $1, true, now() + interval '1 hour')",
        )
        .bind(id)
        .bind(SWEEP)
        .bind(hash)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO jobs.dead_jobs \
             (id, kind, payload, attempts, enqueued_at, died_at, error, trace) \
             VALUES ($1, $2, 'before', 3, now(), now(), 'died before', NULL)",
        )
        .bind(id)
        .bind(SWEEP)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// While `APP_ENCRYPTION` is `both`, on a rollout and on the way back,
    /// each release reads what the other wrote.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_release_before_runs_beside_this_one_with_both(pool: PgPool) {
        let jobs = instance(&pool, BOTH).await;
        let until = now() + TimeDelta::hours(1);
        let (its, key) = (Uuid::now_v7(), UniqueKey::of("reports/before"));
        write_as_before(&pool, its, &key).await.expect("insert");

        // This one runs the job of the other, whose key is held, and shows
        // its dead one.
        let holder = jobs
            .unique
            .take(SWEEP, key, JobId::generate(), now(), until);
        assert_eq!(holder.await.expect("take").as_uuid(), its);
        let claimed = claim(&jobs.queue, now(), 1).await;
        let job_before = claimed[0].job();
        assert_eq!(job_before.payload(), "before");
        assert_eq!(job_before.last_error(), Some("failed before"));
        let died = jobs.dead.find(JobId::from_uuid(its)).await.expect("find");
        assert_eq!(died.expect("found").error(), "died before");
        assert!(jobs.queue.complete(&claimed[0]).await.expect("complete"));
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs.unique_keys")
            .fetch_one(&pool)
            .await
            .expect("the keys");
        assert_eq!(left, 0, "the key goes with its job");

        // And the other runs the job of this one: its statements.
        let key = UniqueKey::of("reports/after");
        let after = job("after", 5).with_unique_key(Some(key));
        let taken = jobs.unique.take(SWEEP, key, after.id(), now(), until);
        assert_eq!(taken.await.expect("take"), after.id());
        jobs.queue.push(&after).await.expect("push");
        let held = [(SWEEP, key, after.id())];
        jobs.unique.refresh(&held, until).await.expect("refresh");
        let lease = Uuid::now_v7();
        let (payload, hash): (String, Vec<u8>) = sqlx::query_as(
            "UPDATE jobs.jobs SET lease = $2, attempts = attempts + 1 WHERE id = $1 \
             RETURNING payload, unique_key",
        )
        .bind(after.id().as_uuid())
        .bind(lease)
        .fetch_one(&pool)
        .await
        .expect("a job as it was always kept");
        assert_eq!(
            (payload.as_str(), hash.as_slice()),
            ("after", key.hash().expect("its hash").as_slice())
        );
        let holder: Uuid = sqlx::query_scalar(
            "SELECT job_id FROM jobs.unique_keys WHERE kind = $1 AND key_hash = $2",
        )
        .bind(SWEEP)
        .bind(&hash)
        .fetch_one(&pool)
        .await
        .expect("the key as it was always kept");
        assert_eq!(holder, after.id().as_uuid());
        let failed = "UPDATE jobs.jobs SET last_error = 'failed there', lease = NULL \
                      WHERE id = $1 AND lease = $2";
        write(&pool, failed, after.id().as_uuid(), lease).await;

        // What the other wrote last counts here too.
        let claimed = claim(&jobs.queue, now(), 1).await;
        assert_eq!(claimed[0].job().last_error(), Some("failed there"));
        let put_back = jobs.queue.pass_over(&claimed[0], now(), None).await;
        put_back.expect("pass over");

        // Once everything is encrypted, an instance with `on` reads each too,
        // and after a rotation of its own nothing is readable any more.
        rotate(&jobs.keys).await;
        let on = instance(&pool, ON).await;
        rotate(&on.keys).await;
        for (table, text) in [
            ("jobs.jobs", "after"),
            ("jobs.jobs", "failed there"),
            ("jobs.dead_jobs", "died before"),
        ] {
            assert!(!is_readable_in(&pool, table, text).await, "{table}: {text}");
        }
        let claimed = claim(&on.queue, now(), 1).await;
        assert_eq!(claimed[0].job().payload(), "after");
        assert_eq!(claimed[0].job().last_error(), Some("failed there"));
        let died = on.dead.find(JobId::from_uuid(its)).await.expect("find");
        assert_eq!(died.expect("found").payload(), "before");
        let holder = on.unique.take(SWEEP, key, JobId::generate(), now(), until);
        assert_eq!(holder.await.expect("take"), after.id(), "by its code");

        // And back: `both` writes the readable ones again.
        let back = instance(&pool, BOTH).await;
        rotate(&back.keys).await;
        assert!(is_readable_in(&pool, "jobs.jobs", "failed there").await);
        assert!(is_readable_in(&pool, "jobs.dead_jobs", "died before").await);
    }

    /// What a worker of 0.4.0 does with the one job that is due: its
    /// statements, as it runs them. It claims the job, for a payload, a last
    /// error and a count of tries.
    async fn claim_as_before(pool: &PgPool, lease: Uuid) -> (String, Option<String>, i32) {
        sqlx::query_as(
            "WITH due AS ( \
                 SELECT id AS due_id, run_at AS due_at FROM jobs.jobs \
                 WHERE run_at <= $1 \
                 ORDER BY run_at, id \
                 LIMIT $3 \
                 FOR UPDATE SKIP LOCKED \
             ), claimed AS ( \
                 UPDATE jobs.jobs SET run_at = $2, attempts = attempts + 1, lease = $4 \
                 FROM due WHERE id = due.due_id \
                 RETURNING id, kind, payload, run_at, attempts, enqueued_at, last_error, trace, \
                     passed_over_at, unique_key, due.due_at \
             ) \
             SELECT payload, last_error, attempts FROM claimed ORDER BY due_at, id",
        )
        .bind(PgTimestamp::from(now()))
        .bind(PgTimestamp::from(now() + TimeDelta::minutes(5)))
        .bind(1_i64)
        .bind(lease)
        .fetch_one(pool)
        .await
        .expect("a job that it can read")
    }

    /// It gives the job back after a try that failed.
    async fn retry_as_before(pool: &PgPool, id: JobId, lease: Uuid, error: &str) {
        let retried = sqlx::query(
            "UPDATE jobs.jobs \
             SET run_at = $3, last_error = $4, passed_over_at = NULL, lease = NULL \
             WHERE id = $1 AND lease = $2",
        )
        .bind(id.as_uuid())
        .bind(lease)
        .bind(PgTimestamp::from(now()))
        .bind(error)
        .execute(pool)
        .await
        .expect("retry");
        assert_eq!(retried.rows_affected(), 1);
    }

    /// It keeps the job as a dead one, over one that died before, and takes it
    /// out of the queue.
    async fn bury_as_before(pool: &PgPool, id: JobId, lease: Uuid, payload: &str, error: &str) {
        sqlx::query(
            "INSERT INTO jobs.dead_jobs (id, kind, payload, attempts, enqueued_at, died_at, \
             error, trace) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (id) DO UPDATE SET kind = EXCLUDED.kind, payload = EXCLUDED.payload, \
             attempts = EXCLUDED.attempts, enqueued_at = EXCLUDED.enqueued_at, \
             died_at = EXCLUDED.died_at, error = EXCLUDED.error, trace = EXCLUDED.trace",
        )
        .bind(id.as_uuid())
        .bind(SWEEP)
        .bind(payload)
        .bind(3)
        .bind(PgTimestamp::from(now()))
        .bind(PgTimestamp::from(now()))
        .bind(error)
        .bind(None::<String>)
        .execute(pool)
        .await
        .expect("bury");
        let ended = sqlx::query("DELETE FROM jobs.jobs WHERE id = $1 AND lease = $2")
            .bind(id.as_uuid())
            .bind(lease)
            .execute(pool)
            .await
            .expect("complete");
        assert_eq!(ended.rows_affected(), 1);
    }

    /// Whether the row of `id` in `table` holds a payload and an error that are
    /// encrypted, and the version of the key that encrypted them.
    async fn encrypted_in(pool: &PgPool, table: &str, id: JobId) -> (bool, bool, Option<i32>) {
        let error = if table == "jobs.jobs" {
            "encrypted_last_error"
        } else {
            "encrypted_error"
        };
        let statement = format!(
            "SELECT encrypted_payload IS NOT NULL, {error} IS NOT NULL, key_version \
             FROM {table} WHERE id = $1"
        );
        let row = sqlx::query_as(sqlx::AssertSqlSafe(statement)).bind(id.as_uuid());
        row.fetch_one(pool).await.expect("the row")
    }

    /// A worker of the release before writes what is readable alone. Else what
    /// was encrypted before that would count again, once only that does.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn what_the_release_before_writes_takes_the_place_of_the_encrypted_value(pool: PgPool) {
        for (mode, version) in [(BOTH, 1), (OFF, 0)] {
            let jobs = instance(&pool, mode).await;
            let its = job("carried", 5);
            let id = its.id();
            jobs.queue.push(&its).await.expect("push");
            let claimed = claim(&jobs.queue, now(), 1).await;
            let retried = jobs.queue.retry(&claimed[0], now(), "failed here").await;
            retried.expect("retry");
            let both = mode == BOTH;
            assert_eq!(
                encrypted_in(&pool, "jobs.jobs", id).await,
                (both, both, Some(version))
            );

            // It fails, and what is encrypted of the payload stays.
            let lease = Uuid::now_v7();
            assert_eq!(
                claim_as_before(&pool, lease).await,
                ("carried".into(), Some("failed here".into()), 2)
            );
            retry_as_before(&pool, id, lease, "failed there").await;
            assert_eq!(
                encrypted_in(&pool, "jobs.jobs", id).await,
                (both, false, Some(version))
            );
            let claimed = claim(&jobs.queue, now(), 1).await;
            assert_eq!(payloads(&claimed), ["carried"]);
            assert_eq!(claimed[0].job().last_error(), Some("failed there"));
            let given_back = jobs.queue.pass_over(&claimed[0], now(), None).await;
            given_back.expect("pass over");

            // It dies there, as it has died here before with something else.
            for (payload, error, left) in [
                ("carried", "died here", (both, false, Some(version))),
                ("other", "died there", (false, both, Some(version))),
                (
                    "other",
                    "died here",
                    (false, false, (!both).then_some(version)),
                ),
            ] {
                let before = dead(payload, error, 1);
                let (died, kind) = (before.died_at(), SWEEP.to_owned());
                let (payload, error) = (payload.to_owned(), error.to_owned());
                let before = DeadJob::restore(id, kind, payload, 3, died, died, error, None);
                jobs.dead.insert(&before).await.expect("insert");
                let lease = Uuid::now_v7();
                claim_as_before(&pool, lease).await;
                bury_as_before(&pool, id, lease, "carried", "died there").await;
                assert_eq!(encrypted_in(&pool, "jobs.dead_jobs", id).await, left);
                let found = jobs.dead.find(id).await.expect("find").expect("found");
                assert_eq!((found.payload(), found.error()), ("carried", "died there"));
                jobs.queue.push(&its).await.expect("queued again");
            }

            // All of it is encrypted before a start with `on`.
            let claimed = claim(&jobs.queue, now(), 1).await;
            assert!(jobs.queue.complete(&claimed[0]).await.expect("complete"));
            rotate(&instance(&pool, BOTH).await.keys).await;
            let on = instance(&pool, ON).await;
            rotate(&on.keys).await;
            let found = on.dead.find(id).await.expect("find").expect("found");
            assert_eq!((found.payload(), found.error()), ("carried", "died there"));
            assert!(!is_readable_in(&pool, "jobs.dead_jobs", "died there").await);
            for table in ["jobs.dead_jobs", "jobs.data_keys"] {
                let gone = sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")));
                gone.execute(&pool).await.expect("begin anew");
            }
        }
    }

    /// Else each of them would wait for it, and there are far more of them than
    /// of failures.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_claim_and_what_ends_it_do_not_call_the_trigger(pool: PgPool) {
        let fails = "CREATE OR REPLACE FUNCTION jobs.drop_the_value_before() RETURNS trigger \
                     LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'it is called'; END; $$";
        sqlx::query(fails).execute(&pool).await.expect("replaced");
        for mode in [ON, BOTH, OFF] {
            let jobs = instance(&pool, mode).await;
            jobs.queue.push(&job("carried", 1)).await.expect("push");
            let broken = job("broken", 5);
            jobs.queue.push(&broken).await.expect("push");
            let edit = "UPDATE jobs.jobs SET kind = kind, payload = payload, \
                        key_version = 99 WHERE id = $1 OR id = $2";
            write(&pool, edit, broken.id().as_uuid(), broken.id().as_uuid()).await;

            let claimed = claim(&jobs.queue, now(), 10).await;
            let claimed = claimed
                .iter()
                .find(|claim| claim.job().payload() == "carried");
            let claimed = claimed.expect("the job that opens");
            let given_back = jobs.queue.pass_over(claimed, now(), Some(now())).await;
            given_back.expect("pass over");
            let claimed = claim(&jobs.queue, now(), 1).await;
            let ended = jobs.queue.complete(&claimed[0]).await;
            assert!(ended.expect("complete"), "{mode:?}");

            // Only what changes a readable value calls it: not with `on`.
            jobs.queue.push(&job("carried", 1)).await.expect("push");
            let claimed = claim(&jobs.queue, now(), 1).await;
            let retried = jobs.queue.retry(&claimed[0], now(), "failed").await;
            assert_eq!(retried.is_ok(), mode == ON, "{mode:?}: {retried:?}");
            let gone = sqlx::query("DELETE FROM jobs.jobs").execute(&pool).await;
            gone.expect("delete");
        }
    }

    /// Else whoever writes one such row stops every job.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_count_of_tries_that_has_no_next_one_holds_up_no_job(pool: PgPool) {
        let jobs = instance(&pool, ON).await;
        let edited = job("edited", 2);
        for job in [&edited, &job("whole", 1)] {
            jobs.queue.push(job).await.expect("push");
        }
        let edit = "UPDATE jobs.jobs SET attempts = 2147483647 WHERE id = $1 OR id = $2";
        write(&pool, edit, edited.id().as_uuid(), edited.id().as_uuid()).await;

        let claimed = claim(&jobs.queue, now(), 10).await;

        assert_eq!(payloads(&claimed), ["edited", "whole"]);
        let its = claimed[0].job();
        assert_eq!(
            its.attempts(),
            2_147_483_647,
            "out of tries, whatever its kind"
        );
        let (id, kind) = (its.id(), its.kind().to_owned());
        let (at, tries) = (now(), its.attempts());
        let died = DeadJob::restore(id, kind, "edited".into(), tries, at, at, "why".into(), None);
        jobs.dead
            .insert(&died)
            .await
            .expect("it is kept as it died");
        assert!(jobs.queue.complete(&claimed[0]).await.expect("complete"));
    }

    /// How often this one connection has read the whole of the table of unique
    /// keys.
    async fn reads_of_every_key(pool: &PgPool) -> i64 {
        let flush = sqlx::query("SELECT pg_stat_force_next_flush()");
        flush.execute(pool).await.expect("counted");
        let scans = "SELECT seq_scan FROM pg_stat_user_tables \
                     WHERE relid = 'jobs.unique_keys'::regclass";
        let scans = sqlx::query_scalar(scans).fetch_one(pool).await;
        scans.expect("the count of scans")
    }

    /// Else each claim and each end of a job would take as long as there are
    /// keys that are held.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_unique_key_is_kept_and_freed_without_a_look_at_every_other(pool: PgPool) {
        let one = PgPoolOptions::new().max_connections(1);
        let options = (*pool.connect_options()).clone();
        let pool = one.connect_with(options).await.expect("one connection");
        sqlx::raw_sql(
            "INSERT INTO jobs.unique_keys \
                 (id, kind, key_hash, key_code, job_id, queued, expires_at) \
             SELECT gen_random_uuid(), 'reports:Sweep', sha256(n::text::bytea), \
                 sha256(('code' || n)::bytea), gen_random_uuid(), true, now() + interval '1 hour' \
             FROM generate_series(1, 20000) AS n; \
             ANALYZE jobs.unique_keys;",
        )
        .execute(&pool)
        .await
        .expect("the keys of others");
        let jobs = instance(&pool, BOTH).await;
        let until = now() + TimeDelta::hours(1);
        let before = reads_of_every_key(&pool).await;

        for (n, by_end) in [true, false].into_iter().enumerate() {
            let key = UniqueKey::of(&format!("reports/{n}"));
            let its = job("carried", 1).with_unique_key(Some(key));
            let taken = jobs.unique.take(SWEEP, key, its.id(), now(), until).await;
            assert_eq!(taken.expect("take"), its.id());
            jobs.queue.push(&its).await.expect("push");
            let held = [(SWEEP, key, its.id())];
            jobs.unique.refresh(&held, until).await.expect("refresh");
            let claimed = claim(&jobs.queue, now(), 1).await;
            if by_end {
                assert!(jobs.queue.complete(&claimed[0]).await.expect("complete"));
            } else {
                jobs.unique.release(&held).await.expect("release");
            }
            let left = "SELECT count(*) FROM jobs.unique_keys WHERE job_id = $1";
            let left = sqlx::query_scalar::<_, i64>(left).bind(its.id().as_uuid());
            assert_eq!(left.fetch_one(&pool).await.expect("the key"), 0, "freed");
        }

        assert_eq!(reads_of_every_key(&pool).await, before);
    }

    /// A key that was taken before is held with each setting, and once its job
    /// is claimed with `on`, what is kept of it can no longer be guessed.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_unique_key_is_held_across_a_change_of_the_setting(pool: PgPool) {
        let until = now() + TimeDelta::hours(1);
        let modes = [OFF, BOTH, ON, BOTH];
        for (n, taken_with) in modes.into_iter().enumerate() {
            let key = UniqueKey::of(&format!("reports/{n}"));
            let first = JobId::generate();
            let jobs = instance(&pool, taken_with).await;
            let taken = jobs.unique.take(SWEEP, key, first, now(), until).await;
            assert_eq!(taken.expect("take"), first);
            let held = [(SWEEP, key, first)];
            jobs.unique.refresh(&held, until).await.expect("refresh");
            // From each setting to the one beside it, as a rollout goes.
            let beside: &[EncryptionMode] = match taken_with {
                OFF => &[BOTH, ON],
                BOTH => &[OFF, ON],
                ON => &[BOTH],
            };
            for mode in beside {
                let other = instance(&pool, *mode).await.unique;
                let second = JobId::generate();
                let holder = other.take(SWEEP, key, second, now(), until).await;
                assert_eq!(
                    holder.expect("take"),
                    first,
                    "taken with {taken_with:?}, then with {mode:?}"
                );
            }
            let on = instance(&pool, ON).await.unique;
            on.refresh(&held, until).await.expect("refresh");
            let hash = hex(key.hash().expect("its hash"));
            assert!(!is_readable_in(&pool, "jobs.unique_keys", &hash).await);
            on.release(&held).await.expect("release");
            let (left,): (i64,) = sqlx::query_as("SELECT count(*) FROM jobs.unique_keys")
                .fetch_one(&pool)
                .await
                .expect("the keys");
            assert_eq!(left, 0, "freed by its code, taken with {taken_with:?}");
        }
    }

    /// Whoever queues a job without the key would leave it readable, or lose
    /// it: it fails, and says so.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_job_is_not_queued_without_the_key(pool: PgPool) {
        let unread = platform::testing::unread_module_keys(&pool, "jobs", ENCRYPTED);
        let away = "ALTER TABLE jobs.data_keys RENAME TO data_keys_away";
        sqlx::query(away).execute(&pool).await.expect("rename");
        let queue = PgJobQueue::new(pool.clone(), unread);

        let queued: Result<bool, AppError> = queue.push(&job("carried", 0)).await;

        queued.expect_err("there is no key");
        let (left,): (i64,) = sqlx::query_as("SELECT count(*) FROM jobs.jobs")
            .fetch_one(&pool)
            .await
            .expect("the jobs");
        assert_eq!(left, 0);
    }
}
