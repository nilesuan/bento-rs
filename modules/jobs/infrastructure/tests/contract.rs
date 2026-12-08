//! The contracts of the jobs ports: checks that every adapter must pass, so
//! that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `queue::<adapter>::<check>` and
//! `dead_jobs::<adapter>::<check>`.
//! Postgres is ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`. So are SQS and
//! RabbitMQ, which run against the ElasticMQ and the RabbitMQ of
//! `docker-compose.yml`, in a queue of their own for each check, and wait
//! for time to pass where Postgres is told it has.

mod support;

use chrono::{DateTime, SubsecRound, TimeDelta, Utc};
use jobs_domain::{ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, QueuedJob};
use jobs_infrastructure::{
    InMemoryDeadJobRepository, InMemoryJobQueue, PgDeadJobRepository, PgJobQueue,
};
use kernel::{AppError, Clock, PageRequest, SystemClock, TimeAndId};
use platform::testing::with_read_only_reader;
use sqlx::PgPool;

/// Queues that keep one entry per id can fence the dead-record write.
mod fenced_death {
    use super::*;

    #[tokio::test]
    async fn in_memory() {
        reverse_completion(
            &InMemoryJobQueue::default(),
            &InMemoryDeadJobRepository::default(),
        )
        .await;
    }

    mod postgres {
        use super::*;

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_replaced_claim_cannot_overwrite_a_later_death(pool: PgPool) {
            let db = with_read_only_reader(pool);
            reverse_completion(&PgJobQueue::new(db.clone()), &PgDeadJobRepository::new(db)).await;
        }
    }

    async fn reverse_completion(queue: &dyn JobQueue, dead: &dyn DeadJobRepository) {
        let now = SystemClock.now().trunc_subsecs(6);
        let job = super::queue::job_at(now);
        let until = now + TimeDelta::minutes(1);
        // An admin retry pushed the job but left its previous death behind.
        dead.insert(&DeadJob::new(&job, 1, "previous death", now))
            .await
            .expect("save the previous death");
        queue.push(&job).await.expect("push the first admin retry");
        let a = queue
            .claim(now, until, 1)
            .await
            .expect("claim the first retry")
            .remove(0);

        // Another admin retry displaces A. B dies and finishes first.
        queue.push(&job).await.expect("push the second admin retry");
        let b = queue
            .claim(now, until, 1)
            .await
            .expect("claim the second retry")
            .remove(0);
        let winner = DeadJob::new(b.job(), 1, "B failed", now);
        assert!(
            queue
                .keep_dead(&b, &winner, dead)
                .await
                .expect("save the current death")
        );
        assert!(
            queue
                .complete(&b)
                .await
                .expect("complete the current claim")
        );

        let stale = DeadJob::new(a.job(), 1, "A failed", now);
        assert!(
            !queue
                .keep_dead(&a, &stale, dead)
                .await
                .expect("attempt to save the displaced death")
        );
        assert!(
            !queue
                .complete(&a)
                .await
                .expect("attempt to complete the displaced claim")
        );
        assert_eq!(
            dead.find(job.id()).await.expect("find the saved death"),
            Some(winner)
        );
    }
}

/// Where jobs wait for a worker.
mod queue {
    use std::{
        collections::HashSet,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use aws_sdk_sqs::config::{BehaviorVersion, Credentials, Region};
    use jobs_infrastructure::SqsJobQueue;
    use uuid::Uuid;

    use super::*;
    use crate::support::{self, Scratch};

    kernel::contract_tests! {
        checks: [
            claims_due_jobs_and_leases_them,
            a_claim_takes_no_more_than_its_limit,
            a_completed_job_is_gone,
            a_job_given_back_is_due_again_at_its_time_with_its_error,
            a_job_whose_lease_runs_out_is_claimed_again,
            a_job_given_back_late_is_not_lost,
            a_job_passed_over_is_due_again_at_its_time_untried,
            a_job_given_back_forgets_that_it_was_passed_over,
            a_job_passed_over_late_is_not_lost,
            pushing_a_job_again_does_not_fail,
            a_job_pushed_again_while_claimed_is_queued_again,
            claims_made_at_once_take_every_job,
        ];

        #[tokio::test]
        in_memory() => Queue::told(InMemoryJobQueue::default());

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => Queue::told(PgJobQueue::new(with_read_only_reader(pool)));

        #[tokio::test]
        #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
        sqs() => Queue::live(sqs_queue().await);

        #[tokio::test]
        #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
        rabbitmq() => rabbitmq_queue().await;
    }

    mod fenced_death {
        mod rabbitmq {
            use super::super::*;

            #[tokio::test]
            #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
            async fn an_expired_delivery_cannot_replace_the_current_death() {
                let queue = rabbitmq_queue().await;
                let dead = InMemoryDeadJobRepository::default();
                let now = queue.now();
                let job = job_at(now);
                queue.push(&job).await;
                let first = queue.claim_one().await;
                queue.wait(LEASE).await;
                let second = queue.claim_one_returned().await;
                let winner = DeadJob::new(second.job(), 2, "second delivery failed", now);
                assert!(
                    queue
                        .queue
                        .keep_dead(&second, &winner, &dead)
                        .await
                        .expect("save the current delivery death")
                );
                assert!(
                    queue
                        .queue
                        .complete(&second)
                        .await
                        .expect("complete the current delivery")
                );

                let stale = DeadJob::new(first.job(), 1, "first delivery failed", now);
                assert!(
                    !queue
                        .queue
                        .keep_dead(&first, &stale, &dead)
                        .await
                        .expect("attempt to save the expired delivery death")
                );
                assert_eq!(
                    dead.find(job.id()).await.expect("find the saved death"),
                    Some(winner)
                );
            }
        }
    }

    /// How long a claim leases its jobs. It is longer than a check that gives
    /// a job back takes to find it again: on SQS, where each claim waits up
    /// to a second, the claim that finds it not due yet, [`WAIT`], then up to
    /// four seconds of asking. So a job due at its time comes back before the
    /// lease would have run out, as `claim_one_given_back` checks, and a queue
    /// that makes it due only when the lease runs out fails.
    const LEASE: TimeDelta = TimeDelta::seconds(10);
    /// How long a job given back waits.
    const WAIT: TimeDelta = TimeDelta::seconds(2);

    /// A queue under test, and the time it is at. Postgres and memory are
    /// told the time, which moves on at once. A broker such as SQS keeps its
    /// own, so the checks wait for it, in seconds that it can count.
    struct Queue {
        queue: Box<dyn JobQueue>,
        time: Time,
        /// The queue that the check made on a broker, deleted when it ends.
        _scratch: Option<Scratch>,
    }

    enum Time {
        Told(Mutex<DateTime<Utc>>),
        Live,
    }

    impl Queue {
        fn told(queue: impl JobQueue + 'static) -> Self {
            Self {
                queue: Box::new(queue),
                time: Time::Told(Mutex::new(SystemClock.now())),
                _scratch: None,
            }
        }

        fn live(queue: impl JobQueue + 'static) -> Self {
            Self {
                queue: Box::new(queue),
                time: Time::Live,
                _scratch: None,
            }
        }

        fn now(&self) -> DateTime<Utc> {
            match &self.time {
                Time::Told(now) => *now.lock().expect("the time"),
                Time::Live => SystemClock.now(),
            }
        }

        /// Lets `time` go by.
        async fn wait(&self, time: TimeDelta) {
            match &self.time {
                Time::Told(now) => *now.lock().expect("the time") += time,
                Time::Live => tokio::time::sleep(time.to_std().expect("a wait")).await,
            }
        }

        async fn push(&self, job: &QueuedJob) {
            self.queue.push(job).await.expect("push");
        }

        /// Claims up to `limit` jobs, leased for [`LEASE`].
        async fn claim(&self, limit: u32) -> Vec<ClaimedJob> {
            let now = self.now();
            let claimed = self
                .queue
                .claim(now, now + LEASE, limit)
                .await
                .expect("claim");
            assert!(claimed.len() <= limit as usize, "no more than the limit");
            claimed
        }

        /// Claims, `limit` jobs at a time, until `wanted` jobs are claimed
        /// or a claim takes none: a queue may hand out fewer jobs at once
        /// than are due.
        async fn claim_all(&self, wanted: usize, limit: u32) -> Vec<ClaimedJob> {
            let mut claimed = Vec::new();
            while claimed.len() < wanted {
                let more = self.claim(limit).await;
                if more.is_empty() {
                    break;
                }
                claimed.extend(more);
            }
            claimed
        }

        async fn claim_one(&self) -> ClaimedJob {
            let mut claimed = self.claim(10).await;
            assert_eq!(claimed.len(), 1, "one job is due");
            claimed.remove(0)
        }

        /// The one job that is due again, once a lease has run out or at the
        /// time it was given back for. A broker hands it out a moment after
        /// that, and later when it is busy, so a live queue is asked again
        /// until two seconds have passed, then once more. A claim on SQS
        /// waits up to a second for a job, so a job that never comes fails
        /// the check after about two seconds on RabbitMQ, and three to four
        /// on SQS.
        async fn claim_one_returned(&self) -> ClaimedJob {
            if matches!(self.time, Time::Live) {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                while tokio::time::Instant::now() < deadline {
                    let mut claimed = self.claim(10).await;
                    if !claimed.is_empty() {
                        assert_eq!(claimed.len(), 1, "one job is due");
                        return claimed.remove(0);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            self.claim_one().await
        }

        /// The one job that the claim `given_back` gave back, or passed over,
        /// found as [`Self::claim_one_returned`] finds it, before the lease of
        /// that claim would have run out: a queue that makes the job due only
        /// once that lease runs out, rather than at its time, fails.
        async fn claim_one_given_back(&self, given_back: &ClaimedJob) -> ClaimedJob {
            let claimed = self.claim_one_returned().await;
            assert!(
                self.now() < given_back.job().run_at(),
                "due at its time, not when the lease runs out"
            );
            claimed
        }
    }

    /// A queue of its own on the ElasticMQ of `docker-compose.yml`.
    async fn sqs_queue() -> SqsJobQueue {
        let config = aws_sdk_sqs::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .endpoint_url("http://localhost:9324")
            .region(Region::new("elasticmq"))
            .credentials_provider(Credentials::new("x", "x", None, None, "contract"))
            .build();
        let client = aws_sdk_sqs::Client::from_conf(config);
        let created = client
            .create_queue()
            .queue_name(format!("contract-{}", Uuid::now_v7()))
            .send()
            .await
            .expect("a queue on the ElasticMQ at localhost:9324 (docker compose up -d)");
        let url = created.queue_url().expect("the queue's URL").to_owned();
        SqsJobQueue::new(client, url, Arc::new(SystemClock))
    }

    /// A queue of its own on the RabbitMQ of `docker-compose.yml`.
    async fn rabbitmq_queue() -> Queue {
        let (queue, scratch) = support::rabbitmq_queue("contract", Arc::new(SystemClock)).await;
        Queue {
            _scratch: Some(scratch),
            ..Queue::live(queue)
        }
    }

    /// A job queued at `run_at`, to run then.
    pub(super) fn job_at(run_at: DateTime<Utc>) -> QueuedJob {
        QueuedJob::new(
            JobId::generate(),
            "files:DeleteContent",
            r#"{"key":"files/1"}"#,
            run_at,
            run_at,
            Some(
                r#"{"traceparent":"00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"}"#
                    .to_owned(),
            ),
        )
    }

    fn ids(claimed: &[ClaimedJob]) -> HashSet<JobId> {
        claimed.iter().map(|claim| claim.job().id()).collect()
    }

    async fn claims_due_jobs_and_leases_them(queue: &Queue) {
        let now = queue.now();
        let newer = job_at(now - TimeDelta::seconds(10));
        let older = job_at(now - TimeDelta::seconds(20));
        let not_yet = job_at(now + TimeDelta::seconds(10));
        for job in [&newer, &not_yet, &older] {
            queue.push(job).await;
        }

        let claimed = queue.claim_all(2, 10).await;

        assert_eq!(ids(&claimed), HashSet::from([older.id(), newer.id()]));
        let first = claimed
            .iter()
            .map(ClaimedJob::job)
            .find(|job| job.id() == older.id())
            .expect("the older job");
        assert_eq!(first.attempts(), 1, "each claim is a try");
        assert!(
            first.run_at() >= now + LEASE,
            "due again once the lease runs out"
        );
        assert_eq!(
            (
                first.kind(),
                first.payload(),
                first.enqueued_at(),
                first.trace()
            ),
            (
                older.kind(),
                older.payload(),
                older.enqueued_at(),
                older.trace()
            )
        );
        assert!(queue.claim(10).await.is_empty(), "leased");
    }

    async fn a_claim_takes_no_more_than_its_limit(queue: &Queue) {
        let now = queue.now();
        let jobs: Vec<QueuedJob> = (1..=3)
            .map(|n| job_at(now - TimeDelta::seconds(n)))
            .collect();
        for job in &jobs {
            queue.push(job).await;
        }

        let first = queue.claim(2).await;
        let rest = queue.claim_all(3 - first.len(), 2).await;

        assert!(!first.is_empty(), "jobs are due");
        let mut seen = ids(&first);
        for claimed in &rest {
            assert!(seen.insert(claimed.job().id()), "claimed twice");
        }
        assert_eq!(seen, jobs.iter().map(QueuedJob::id).collect());
    }

    async fn a_completed_job_is_gone(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        let claimed = queue.claim_one().await;

        assert!(queue.queue.complete(&claimed).await.expect("complete"));

        queue.wait(LEASE).await;
        assert!(queue.claim(10).await.is_empty(), "done for good");
    }

    async fn a_job_given_back_is_due_again_at_its_time_with_its_error(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        let first = queue.claim_one().await;

        queue
            .queue
            .retry(&first, queue.now() + WAIT, "the store did not answer")
            .await
            .expect("retry");

        assert!(queue.claim(10).await.is_empty(), "not due yet");
        queue.wait(WAIT).await;
        let again = queue.claim_one_given_back(&first).await;
        assert_eq!(again.job().id(), first.job().id());
        assert_eq!(
            (again.job().attempts(), again.job().last_error()),
            (2, Some("the store did not answer"))
        );
        assert_eq!(again.job().trace(), first.job().trace());
    }

    async fn a_job_whose_lease_runs_out_is_claimed_again(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        let stopped = queue.claim_one().await;
        assert!(queue.claim(10).await.is_empty(), "still leased");

        queue.wait(LEASE).await;

        let taken_over = queue.claim_one_returned().await;
        assert_eq!(taken_over.job().id(), stopped.job().id());
        assert_eq!(
            taken_over.job().attempts(),
            2,
            "the try that never ended counts"
        );
    }

    async fn a_job_given_back_late_is_not_lost(queue: &Queue) {
        let job = job_at(queue.now());
        queue.push(&job).await;
        let late = queue.claim_one().await;
        queue.wait(LEASE).await;
        let current = queue.claim_one_returned().await;

        // The first worker gives the job back after its lease ran out, then
        // the worker that holds it now does too.
        queue
            .queue
            .retry(&late, queue.now(), "late")
            .await
            .expect("late retry");
        queue
            .queue
            .retry(&current, queue.now(), "the store did not answer")
            .await
            .expect("retry");

        let again = queue.claim_all(2, 10).await;
        assert!(!again.is_empty(), "claimed again");
        assert_eq!(ids(&again), HashSet::from([job.id()]));
    }

    /// When a worker first passed a job over: to the millisecond, which
    /// every queue keeps exactly.
    fn passed_over_at(queue: &Queue) -> DateTime<Utc> {
        queue.now().trunc_subsecs(3) - TimeDelta::minutes(1)
    }

    /// A worker that does not know the job's kind gives it back for one that
    /// does: its claim was no try.
    async fn a_job_passed_over_is_due_again_at_its_time_untried(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        let first = queue.claim_one().await;
        queue
            .queue
            .retry(&first, queue.now(), "the store did not answer")
            .await
            .expect("retry");
        let second = queue.claim_one_given_back(&first).await;
        assert_eq!(second.job().passed_over_at(), None);
        let since = passed_over_at(queue);

        queue
            .queue
            .pass_over(&second, queue.now() + WAIT, since)
            .await
            .expect("pass over");

        assert!(queue.claim(10).await.is_empty(), "not due yet");
        queue.wait(WAIT).await;
        let third = queue.claim_one_given_back(&second).await;
        assert_eq!(third.job().id(), first.job().id());
        assert_eq!(
            (third.job().attempts(), third.job().last_error()),
            (2, Some("the store did not answer")),
            "the first try, and this one: passing it over was none"
        );
        assert_eq!(third.job().passed_over_at(), Some(since));
        assert_eq!(third.job().trace(), first.job().trace());
    }

    /// A worker that knows the job's kind has tried it.
    async fn a_job_given_back_forgets_that_it_was_passed_over(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        let passed = queue.claim_one().await;
        queue
            .queue
            .pass_over(&passed, queue.now(), passed_over_at(queue))
            .await
            .expect("pass over");
        let tried = queue.claim_one_given_back(&passed).await;
        assert_eq!(tried.job().attempts(), 1);

        queue
            .queue
            .retry(&tried, queue.now(), "the store did not answer")
            .await
            .expect("retry");

        let again = queue.claim_one_given_back(&tried).await;
        assert_eq!(
            (again.job().attempts(), again.job().passed_over_at()),
            (2, None)
        );
    }

    async fn a_job_passed_over_late_is_not_lost(queue: &Queue) {
        let job = job_at(queue.now());
        queue.push(&job).await;
        let late = queue.claim_one().await;
        queue.wait(LEASE).await;
        let current = queue.claim_one_returned().await;

        // The first worker passes the job over after its lease ran out, then
        // the worker that holds it now does too.
        let since = passed_over_at(queue);
        queue
            .queue
            .pass_over(&late, queue.now(), since)
            .await
            .expect("late pass over");
        queue
            .queue
            .pass_over(&current, queue.now(), since)
            .await
            .expect("pass over");

        let again = queue.claim_all(2, 10).await;
        assert!(!again.is_empty(), "claimed again");
        assert_eq!(ids(&again), HashSet::from([job.id()]));
    }

    async fn pushing_a_job_again_does_not_fail(queue: &Queue) {
        let now = queue.now();
        let job = job_at(now);
        let again = QueuedJob::new(job.id(), job.kind(), "{}", now, now, None);

        queue.push(&job).await;
        queue.push(&again).await;

        let claimed = queue.claim_all(2, 10).await;
        assert!(!claimed.is_empty(), "claimed");
        assert_eq!(ids(&claimed), HashSet::from([job.id()]));
    }

    /// An admin retries a dead job while the worker that killed it still
    /// holds its claim: a worker keeps the dead job before it takes the job
    /// out of the queue. Taking the claim's job out must not take out the
    /// retry too.
    async fn a_job_pushed_again_while_claimed_is_queued_again(queue: &Queue) {
        let now = queue.now();
        let job = job_at(now);
        queue.push(&job).await;
        let dying = queue.claim_one().await;
        let retried = QueuedJob::new(job.id(), job.kind(), job.payload(), now, now, None);

        queue.push(&retried).await;
        queue.queue.complete(&dying).await.expect("complete");

        let again = queue.claim_one_returned().await;
        assert_eq!(
            (again.job().id(), again.job().attempts()),
            (job.id(), 1),
            "queued again, with its tries ahead of it"
        );
    }

    /// Postgres and memory never hand one job to two claims. A standard SQS
    /// queue may, now and then, which ElasticMQ never does: a queue that
    /// keeps its own time is held only to taking every job.
    async fn claims_made_at_once_take_every_job(queue: &Queue) {
        let exclusive = matches!(queue.time, Time::Told(_));
        let now = queue.now();
        let mut pushed = HashSet::new();
        for n in 0..20 {
            let job = job_at(now - TimeDelta::milliseconds(n));
            queue.push(&job).await;
            pushed.insert(job.id());
        }

        let (a, b, c, d) = tokio::join!(
            queue.claim(6),
            queue.claim(6),
            queue.claim(6),
            queue.claim(6),
        );
        let mut seen = HashSet::new();
        for claimed in [a, b, c, d].iter().flatten() {
            assert!(
                seen.insert(claimed.job().id()) || !exclusive,
                "claimed twice"
            );
        }
        for claimed in queue.claim_all(pushed.len() - seen.len(), 10).await {
            assert!(
                seen.insert(claimed.job().id()) || !exclusive,
                "claimed twice"
            );
        }
        assert_eq!(seen, pushed, "every job");
    }
}

/// Where dead jobs are kept, and the records of what admins did with them.
mod dead_jobs {
    use jobs_domain::{
        ChangeLog,
        authorization::{DELETE_DEAD_JOB, RETRY_DEAD_JOB, dead_job},
    };
    use kernel::{Action, Actor, Change, ChangeFilter};
    use uuid::Uuid;

    use super::*;

    kernel::contract_tests! {
        checks: [
            keeps_finds_and_deletes_dead_jobs,
            a_job_that_dies_again_takes_the_place_of_its_dead_job,
            forgets_a_death_only_while_it_is_the_one_kept,
            a_retry_forgets_its_death_and_is_recorded_even_if_the_job_died_again,
            records_who_retried_and_deleted_dead_jobs,
            lists_dead_jobs_newest_first_all_or_of_one_kind,
            pages_through_dead_jobs_of_a_kind_both_ways,
            a_new_dead_job_does_not_move_the_next_page,
            forgets_those_that_died_before_a_time_the_first_first,
            passes_over_the_kinds_it_keeps_however_old,
        ];

        #[tokio::test]
        in_memory() => InMemoryDeadJobRepository::default();

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgDeadJobRepository::new(with_read_only_reader(pool));
    }

    const DELETE_CONTENT: &str = "files:DeleteContent";
    const ERASE_USER_DATA: &str = "users:EraseUserData";

    /// An adapter of both ports, as each of ours is: the records are read
    /// from the store that saves them.
    trait Store: DeadJobRepository + ChangeLog {}
    impl<T: DeadJobRepository + ChangeLog> Store for T {}

    /// The record of an admin doing `action` to `job`, `at`.
    fn by_an_admin(action: Action, job: &DeadJob, at: DateTime<Utc>) -> Change {
        Change::new(&Actor::user(Uuid::now_v7()), action, dead_job(job.id()), at)
    }

    async fn recorded(dead_jobs: &dyn Store, filter: &ChangeFilter) -> Vec<Change> {
        ChangeLog::list(dead_jobs, filter, PageRequest::first(100).expect("a page"))
            .await
            .expect("the changes")
            .into_items()
    }

    fn dead_at(kind: &str, died_at: DateTime<Utc>) -> DeadJob {
        dead(
            JobId::generate(),
            kind,
            10,
            "the store did not answer",
            died_at,
        )
    }

    fn dead(id: JobId, kind: &str, attempts: u32, error: &str, died_at: DateTime<Utc>) -> DeadJob {
        DeadJob::restore(
            id,
            kind.to_owned(),
            r#"{"key":"files/1"}"#.to_owned(),
            attempts,
            died_at - TimeDelta::hours(5),
            died_at,
            error.to_owned(),
            None,
        )
    }

    async fn forgets_those_that_died_before_a_time_the_first_first(
        dead_jobs: &dyn DeadJobRepository,
    ) {
        let now = SystemClock.now();
        let days_ago = |days| now - TimeDelta::days(days);
        let oldest = dead_at(DELETE_CONTENT, days_ago(100));
        let older = dead_at("orders:SendReceipt", days_ago(95));
        let lately = dead_at(DELETE_CONTENT, days_ago(10));
        let died_again = dead(oldest.id(), DELETE_CONTENT, 10, "not found", days_ago(1));
        for job in [&lately, &older, &oldest] {
            dead_jobs.insert(job).await.expect("insert");
        }
        let before = days_ago(90);

        assert_eq!(
            dead_jobs
                .delete_died_before(before, &[], 1)
                .await
                .expect("delete"),
            1
        );
        assert_eq!(
            dead_jobs.find(oldest.id()).await.expect("find"),
            None,
            "the first to die goes first"
        );
        assert!(dead_jobs.find(older.id()).await.expect("find").is_some());
        // The first job died again since it was forgotten.
        dead_jobs.insert(&died_again).await.expect("insert");
        assert_eq!(
            dead_jobs
                .delete_died_before(before, &[], 10)
                .await
                .expect("delete"),
            1
        );
        assert_eq!(
            dead_jobs
                .delete_died_before(before, &[], 10)
                .await
                .expect("delete"),
            0
        );
        let left = dead_jobs
            .list(None, PageRequest::default())
            .await
            .expect("list");
        assert_eq!(left.items(), [died_again, lately]);
    }

    async fn passes_over_the_kinds_it_keeps_however_old(dead_jobs: &dyn DeadJobRepository) {
        let now = SystemClock.now();
        let days_ago = |days| now - TimeDelta::days(days);
        let erasure = dead_at(ERASE_USER_DATA, days_ago(3650));
        let other = dead_at(DELETE_CONTENT, days_ago(100));
        for job in [&erasure, &other] {
            dead_jobs.insert(job).await.expect("insert");
        }
        let before = days_ago(90);
        let kept = [ERASE_USER_DATA, "orders:SendReceipt"];

        assert_eq!(
            dead_jobs
                .delete_died_before(before, &kept, 1)
                .await
                .expect("delete"),
            1,
            "one kept takes no place in a batch, though it died first"
        );
        assert_eq!(dead_jobs.find(other.id()).await.expect("find"), None);
        assert_eq!(
            dead_jobs
                .delete_died_before(before, &kept, 10)
                .await
                .expect("delete"),
            0
        );
        assert_eq!(
            dead_jobs.find(erasure.id()).await.expect("find"),
            Some(erasure),
            "kept, however old"
        );
    }

    async fn keeps_finds_and_deletes_dead_jobs(dead_jobs: &dyn Store) {
        let job = dead_at(DELETE_CONTENT, SystemClock.now());

        dead_jobs.insert(&job).await.expect("insert");
        assert_eq!(
            dead_jobs.find(job.id()).await.expect("find"),
            Some(job.clone())
        );
        assert_eq!(dead_jobs.find(JobId::generate()).await.expect("find"), None);

        let deletion = by_an_admin(DELETE_DEAD_JOB, &job, SystemClock.now());
        dead_jobs.delete(job.id(), &deletion).await.expect("delete");
        assert_eq!(dead_jobs.find(job.id()).await.expect("find"), None);
        let again = by_an_admin(DELETE_DEAD_JOB, &job, SystemClock.now());
        let err = dead_jobs.delete(job.id(), &again).await.expect_err("gone");
        assert_eq!(err.code(), "jobs.not_found");
        assert_eq!(
            recorded(dead_jobs, &ChangeFilter::default()).await,
            [deletion],
            "only the deletion that deleted it is recorded"
        );
    }

    async fn a_retry_forgets_its_death_and_is_recorded_even_if_the_job_died_again(
        dead_jobs: &dyn Store,
    ) {
        let now = SystemClock.now();
        let first = dead(JobId::generate(), DELETE_CONTENT, 1, "not found", now);
        let again = dead(
            first.id(),
            DELETE_CONTENT,
            10,
            "the store did not answer",
            now + TimeDelta::seconds(1),
        );
        dead_jobs.insert(&first).await.expect("insert");
        dead_jobs.insert(&again).await.expect("insert again");

        let late = by_an_admin(RETRY_DEAD_JOB, &first, now + TimeDelta::seconds(2));
        assert!(
            !dead_jobs
                .forget_retried(&first, &late)
                .await
                .expect("forget"),
            "it died again since"
        );
        assert_eq!(
            dead_jobs.find(first.id()).await.expect("find"),
            Some(again.clone())
        );
        let retry = by_an_admin(RETRY_DEAD_JOB, &again, now + TimeDelta::seconds(3));
        assert!(
            dead_jobs
                .forget_retried(&again, &retry)
                .await
                .expect("forget")
        );
        assert_eq!(dead_jobs.find(first.id()).await.expect("find"), None);
        assert_eq!(
            recorded(dead_jobs, &ChangeFilter::default()).await,
            [retry, late],
            "both retries queued the job again, so both are recorded"
        );
    }

    async fn records_who_retried_and_deleted_dead_jobs(dead_jobs: &dyn Store) {
        let (ada, robot) = (Uuid::now_v7(), Uuid::now_v7());
        let now = SystemClock.now();
        let mut records = Vec::new();
        let mut jobs = Vec::new();
        for (seconds, action, by) in [
            (0, RETRY_DEAD_JOB, Actor::user(ada)),
            (1, DELETE_DEAD_JOB, Actor::service_account(robot)),
            (2, RETRY_DEAD_JOB, Actor::user(ada)),
            (3, DELETE_DEAD_JOB, Actor::user(ada)),
        ] {
            let job = dead_at(DELETE_CONTENT, now);
            dead_jobs.insert(&job).await.expect("insert");
            let change = Change::new(
                &by,
                action,
                dead_job(job.id()),
                now + TimeDelta::seconds(seconds),
            );
            if action == RETRY_DEAD_JOB {
                assert!(
                    dead_jobs
                        .forget_retried(&job, &change)
                        .await
                        .expect("retry")
                );
            } else {
                dead_jobs.delete(job.id(), &change).await.expect("delete");
            }
            records.push(change);
            jobs.push(job);
        }
        records.reverse();

        assert_eq!(
            recorded(dead_jobs, &ChangeFilter::default()).await,
            records,
            "each record as given, the newest first, and nothing else"
        );
        let by_ada = ChangeFilter {
            actor: Some(ada),
            ..ChangeFilter::default()
        };
        assert_eq!(
            recorded(dead_jobs, &by_ada).await,
            [records[0].clone(), records[1].clone(), records[3].clone()]
        );
        let on_the_second = ChangeFilter {
            resource: Some(dead_job(jobs[1].id())),
            ..ChangeFilter::default()
        };
        assert_eq!(recorded(dead_jobs, &on_the_second).await, &records[2..3]);
        let first = ChangeLog::list(
            dead_jobs,
            &ChangeFilter::default(),
            PageRequest::first(3).expect("a page"),
        )
        .await
        .expect("a page");
        let rest = ChangeLog::list(
            dead_jobs,
            &ChangeFilter::default(),
            PageRequest::after(first.next_cursor().expect("more").clone(), 3).expect("a page"),
        )
        .await
        .expect("a page");
        assert_eq!(first.items(), &records[..3]);
        assert_eq!(rest.items(), &records[3..]);
    }

    async fn forgets_a_death_only_while_it_is_the_one_kept(dead_jobs: &dyn DeadJobRepository) {
        let now = SystemClock.now().trunc_subsecs(6);
        let first = dead(JobId::generate(), DELETE_CONTENT, 1, "not found", now)
            .with_death_id(Some(uuid::Uuid::now_v7()));
        let again = dead(
            first.id(),
            DELETE_CONTENT,
            10,
            "the store did not answer",
            now,
        )
        .with_death_id(Some(uuid::Uuid::now_v7()));
        dead_jobs.insert(&first).await.expect("insert");
        dead_jobs.insert(&again).await.expect("insert again");

        assert!(
            !dead_jobs.forget(&first).await.expect("forget"),
            "it died again since"
        );
        assert_eq!(
            dead_jobs.find(first.id()).await.expect("find"),
            Some(again.clone())
        );
        assert!(dead_jobs.forget(&again).await.expect("forget"));
        assert_eq!(dead_jobs.find(first.id()).await.expect("find"), None);
        assert!(
            !dead_jobs.forget(&again).await.expect("forget"),
            "gone already"
        );
    }

    async fn a_job_that_dies_again_takes_the_place_of_its_dead_job(
        dead_jobs: &dyn DeadJobRepository,
    ) {
        let now = SystemClock.now();
        let first = dead(JobId::generate(), DELETE_CONTENT, 1, "not found", now);
        let again = dead(
            first.id(),
            DELETE_CONTENT,
            10,
            "the store did not answer",
            now + TimeDelta::hours(1),
        );

        dead_jobs.insert(&first).await.expect("insert");
        dead_jobs.insert(&again).await.expect("insert again");

        assert_eq!(
            dead_jobs.find(first.id()).await.expect("find"),
            Some(again.clone())
        );
        let listed = dead_jobs
            .list(None, PageRequest::default())
            .await
            .expect("list");
        assert_eq!(listed.items(), [again]);
    }

    async fn lists_dead_jobs_newest_first_all_or_of_one_kind(dead_jobs: &dyn DeadJobRepository) {
        let now = SystemClock.now();
        let older = dead_at(DELETE_CONTENT, now - TimeDelta::hours(1));
        let other = dead_at("orders:SendReceipt", now);
        let newer = dead_at(DELETE_CONTENT, now - TimeDelta::minutes(30));
        for job in [&older, &other, &newer] {
            dead_jobs.insert(job).await.expect("insert");
        }
        let list = |kind: Option<&'static str>| async move {
            dead_jobs
                .list(kind, PageRequest::default())
                .await
                .expect("list")
                .into_items()
        };

        assert_eq!(list(None).await, [other, newer.clone(), older.clone()]);
        assert_eq!(list(Some(DELETE_CONTENT)).await, [newer, older]);
        assert!(list(Some("files:deletecontent")).await.is_empty());
    }

    /// Five dead jobs of one kind, as the list orders them, the second and
    /// third dead at the same moment, so that a page of two ends between
    /// them; and another kind's dead job at that moment too.
    async fn five_dead_jobs(dead_jobs: &dyn DeadJobRepository) -> Vec<DeadJob> {
        let now = SystemClock.now();
        let mut all = Vec::new();
        for minutes_ago in [3, 2, 1, 1, 0] {
            let job = dead_at(DELETE_CONTENT, now - TimeDelta::minutes(minutes_ago));
            dead_jobs.insert(&job).await.expect("insert");
            all.push(job);
        }
        let other = dead_at("orders:SendReceipt", now - TimeDelta::minutes(1));
        dead_jobs.insert(&other).await.expect("insert other");
        all.sort_by_key(|job| TimeAndId::new(job.died_at(), job.id().as_uuid()));
        all
    }

    async fn pages_through_dead_jobs_of_a_kind_both_ways(dead_jobs: &dyn DeadJobRepository) {
        let all = five_dead_jobs(dead_jobs).await;
        let page = |request: Result<PageRequest, AppError>| async move {
            dead_jobs
                .list(Some(DELETE_CONTENT), request.expect("a valid page"))
                .await
                .expect("list")
        };

        let first = page(PageRequest::first(2)).await;
        let second = page(PageRequest::after(
            first.next_cursor().expect("more").clone(),
            2,
        ))
        .await;
        let third = page(PageRequest::after(
            second.next_cursor().expect("more").clone(),
            2,
        ))
        .await;

        assert_eq!(all[1].died_at(), all[2].died_at(), "a tie between pages");
        assert_eq!(first.items(), &all[..2]);
        assert_eq!(second.items(), &all[2..4], "past a tie, by id");
        assert_eq!(third.items(), &all[4..], "only this kind's");
        assert_eq!(third.next_cursor(), None);

        let back = page(PageRequest::before(
            third.previous_cursor().expect("before").clone(),
            2,
        ))
        .await;
        assert_eq!(back, second, "the same page, cursors included");
        let across = page(PageRequest::after(
            first.next_cursor().expect("more").clone(),
            1,
        ))
        .await;
        assert_eq!(across.items(), &all[2..3], "on past a tie, by id");
        let tie = page(PageRequest::before(
            second.previous_cursor().expect("before").clone(),
            1,
        ))
        .await;
        assert_eq!(tie.items(), &all[1..2], "back before a tie, by id");
        let last = page(PageRequest::last(2)).await;
        assert_eq!(last.items(), &all[3..]);
    }

    async fn a_new_dead_job_does_not_move_the_next_page(dead_jobs: &dyn DeadJobRepository) {
        let all = five_dead_jobs(dead_jobs).await;
        let first = dead_jobs
            .list(Some(DELETE_CONTENT), PageRequest::first(2).expect("valid"))
            .await
            .expect("list");
        let next =
            PageRequest::after(first.next_cursor().expect("more").clone(), 2).expect("valid");

        let newest = dead_at(DELETE_CONTENT, all[0].died_at() + TimeDelta::minutes(1));
        dead_jobs.insert(&newest).await.expect("insert");

        let second = dead_jobs
            .list(Some(DELETE_CONTENT), next)
            .await
            .expect("list");
        assert_eq!(
            second.items(),
            &all[2..4],
            "an offset would have shown all[1] again"
        );
    }
}
