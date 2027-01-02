//! The contracts of the jobs ports: checks that every adapter must pass, so
//! that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `queue::<adapter>::<check>`,
//! `dead_jobs::<adapter>::<check>`, `keys::<adapter>::<check>` and
//! `schedules::<adapter>::<check>`; and `unique::<queue>::<check>` runs the
//! use cases that queue, claim and end jobs unique by a key over each queue.
//! Postgres is ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`. So are SQS and
//! RabbitMQ, which run against the ElasticMQ and the RabbitMQ of
//! `docker-compose.yml`, in a queue of their own for each check, and wait
//! for time to pass where Postgres is told it has.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

mod support;

use jobs_domain::{
    Backlog, ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, QueuedJob, Run, Schedules,
    TimeClaim, Turn, UniqueKey, UniqueKeys, clip_error,
};
use jobs_infrastructure::{
    ENCRYPTED, InMemoryDeadJobRepository, InMemoryJobQueue, InMemorySchedules, InMemoryUniqueKeys,
    PgDeadJobRepository, PgJobQueue, PgSchedules, PgUniqueKeys,
};
use kernel::{
    AppError, Clock, Page, PageRequest, SystemClock, TenantId, TimeAndId, TimeDelta, Timestamp,
};
use platform::{
    config::EncryptionMode,
    crypto::ModuleKeys,
    testing::{module_keys, with_read_only_reader},
};
use sqlx::PgPool;

/// The key of the module in `pool`'s database, with `APP_ENCRYPTION` set to
/// `mode`.
async fn keys_of(pool: &PgPool, mode: EncryptionMode) -> ModuleKeys {
    module_keys(pool, "jobs", ENCRYPTED, mode).await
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
            a_job_given_back_carries_what_its_try_left_it,
            a_job_whose_lease_runs_out_is_claimed_again,
            a_job_given_back_late_is_not_lost,
            a_job_passed_over_is_due_again_at_its_time_untried,
            a_job_given_back_forgets_that_it_was_passed_over,
            a_job_put_off_forgets_that_it_was_passed_over,
            a_job_passed_over_late_is_not_lost,
            a_job_works_for_its_tenant_on_every_try,
            pushing_a_job_again_does_not_fail,
            push_says_whether_a_job_pushed_while_claimed_runs_again,
            claims_made_at_once_take_every_job,
            the_backlog_is_the_jobs_that_are_due,
            a_claimed_job_is_in_the_backlog_again_once_its_lease_runs_out,
        ];

        #[tokio::test]
        in_memory() => Queue::told(InMemoryJobQueue::default());

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_queue(pool, EncryptionMode::On).await;

        #[tokio::test]
        #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
        sqs() => Queue::live(sqs_queue(EncryptionMode::On).await);

        #[tokio::test]
        #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
        rabbitmq() => rabbitmq_queue(EncryptionMode::On).await;
    }

    /// What comes back of a job that was queued, given back and passed over,
    /// with `APP_ENCRYPTION` set to `both`: it is kept, and sent, encrypted
    /// and readable.
    mod both {
        use super::*;

        kernel::contract_tests! {
            checks: [
                claims_due_jobs_and_leases_them,
                a_job_given_back_is_due_again_at_its_time_with_its_error,
                a_job_whose_lease_runs_out_is_claimed_again,
                a_job_passed_over_is_due_again_at_its_time_untried,
                a_job_passed_over_late_is_not_lost,
                a_job_works_for_its_tenant_on_every_try,
                pushing_a_job_again_does_not_fail,
                claims_made_at_once_take_every_job,
            ];

            #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_queue(pool, EncryptionMode::Both).await;

            #[tokio::test]
            #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
            sqs() => Queue::live(sqs_queue(EncryptionMode::Both).await);

            #[tokio::test]
            #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
            rabbitmq() => rabbitmq_queue(EncryptionMode::Both).await;
        }
    }

    /// As [`both`], with `APP_ENCRYPTION` set to `off`: it is kept, and sent,
    /// readable.
    mod off {
        use super::*;

        kernel::contract_tests! {
            checks: [
                claims_due_jobs_and_leases_them,
                a_job_given_back_is_due_again_at_its_time_with_its_error,
                a_job_whose_lease_runs_out_is_claimed_again,
                a_job_passed_over_is_due_again_at_its_time_untried,
                a_job_passed_over_late_is_not_lost,
                a_job_works_for_its_tenant_on_every_try,
                pushing_a_job_again_does_not_fail,
                claims_made_at_once_take_every_job,
            ];

            #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_queue(pool, EncryptionMode::Off).await;

            #[tokio::test]
            #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
            sqs() => Queue::live(sqs_queue(EncryptionMode::Off).await);

            #[tokio::test]
            #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
            rabbitmq() => rabbitmq_queue(EncryptionMode::Off).await;
        }
    }

    async fn postgres_queue(pool: PgPool, mode: EncryptionMode) -> Queue {
        let keys = keys_of(&pool, mode).await;
        Queue::told(PgJobQueue::new(with_read_only_reader(pool), keys))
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
        Told(Mutex<Timestamp>),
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

        fn now(&self) -> Timestamp {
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

        /// What waits now, which is to be `due` jobs. A broker may count a
        /// moment late, so a live queue is asked again for up to five
        /// seconds.
        async fn backlog_of(&self, due: u64) -> Backlog {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                let backlog = self.queue.backlog(self.now()).await.expect("backlog");
                let is_live = matches!(self.time, Time::Live);
                if backlog.due == due || !is_live || tokio::time::Instant::now() > deadline {
                    assert_eq!(backlog.due, due, "{backlog:?}");
                    return backlog;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }

        /// Claims up to `limit` jobs, leased for [`LEASE`].
        async fn claim(&self, limit: u32) -> Vec<ClaimedJob> {
            self.claim_leased(limit, LEASE).await
        }

        /// Claims up to `limit` jobs, leased for `lease`.
        async fn claim_leased(&self, limit: u32, lease: TimeDelta) -> Vec<ClaimedJob> {
            let now = self.now();
            let claimed = self
                .queue
                .claim(now, now + lease, limit)
                .await
                .expect("claim");
            assert!(claimed.len() <= limit as usize, "no more than the limit");
            claimed
        }

        /// Claims, `limit` jobs at a time, until `wanted` jobs are claimed
        /// or a claim takes none: a queue may hand out fewer jobs at once
        /// than are due. Each claim leases its jobs for [`LEASE`].
        async fn claim_all(&self, wanted: usize, limit: u32) -> Vec<ClaimedJob> {
            self.claim_all_leased(wanted, limit, LEASE).await
        }

        /// [`Self::claim_all`], with jobs leased for `lease`.
        async fn claim_all_leased(
            &self,
            wanted: usize,
            limit: u32,
            lease: TimeDelta,
        ) -> Vec<ClaimedJob> {
            let mut claimed = Vec::new();
            while claimed.len() < wanted {
                let more = self.claim_leased(limit, lease).await;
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

    /// A queue of its own on the ElasticMQ of `docker-compose.yml`, with
    /// `APP_ENCRYPTION` set to `mode`.
    pub(crate) async fn sqs_queue(mode: EncryptionMode) -> SqsJobQueue {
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
        SqsJobQueue::new(client, url, Arc::new(SystemClock), support::keys(mode))
    }

    /// A queue of its own on the RabbitMQ of `docker-compose.yml`, with
    /// `APP_ENCRYPTION` set to `mode`.
    async fn rabbitmq_queue(mode: EncryptionMode) -> Queue {
        let (clock, keys) = (Arc::new(SystemClock), support::keys(mode));
        let (queue, scratch) = support::rabbitmq_queue("contract", clock, keys).await;
        Queue {
            _scratch: Some(scratch),
            ..Queue::live(queue)
        }
    }

    /// A job queued at `run_at`, to run then.
    fn job_at(run_at: Timestamp) -> QueuedJob {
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

    /// `job`, unique by a key: every claim must give the key back, after a
    /// retry and a pass-over too, or its job would never release it. In which
    /// form it does is the adapter's to say: the [`unique`](super::unique)
    /// jobs show that it frees the key.
    fn keyed(job: QueuedJob) -> QueuedJob {
        job.with_unique_key(Some(UniqueKey::of("files/1")))
    }

    /// The unique key that `claim` gives back of a job that is
    /// [`keyed`].
    fn key_of(claim: &ClaimedJob) -> UniqueKey {
        claim.job().unique_key().expect("the job's unique key")
    }

    fn ids(claimed: &[ClaimedJob]) -> HashSet<JobId> {
        claimed.iter().map(|claim| claim.job().id()).collect()
    }

    async fn claims_due_jobs_and_leases_them(queue: &Queue) {
        let now = queue.now();
        let newer = job_at(now - TimeDelta::seconds(10));
        let older = keyed(job_at(now - TimeDelta::seconds(20)));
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
                first.trace(),
                first.unique_key().is_some()
            ),
            (
                older.kind(),
                older.payload(),
                older.enqueued_at(),
                older.trace(),
                true
            )
        );
        let second = claimed
            .iter()
            .map(ClaimedJob::job)
            .find(|job| job.id() == newer.id())
            .expect("the newer job");
        assert_eq!(second.unique_key(), None, "unique by nothing");
        assert_eq!((first.tenant(), second.tenant()), (None, None));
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
        queue.push(&keyed(job_at(queue.now()))).await;
        let first = queue.claim_one().await;

        // As a job's error is kept, whatever it repeats of what a store said.
        let error = clip_error("the store answered 502: \u{1f}\0");
        queue
            .queue
            .retry(&first, queue.now() + WAIT, &error)
            .await
            .expect("retry");

        assert!(queue.claim(10).await.is_empty(), "not due yet");
        queue.wait(WAIT).await;
        let again = queue.claim_one_given_back(&first).await;
        assert_eq!(again.job().id(), first.job().id());
        assert_eq!(
            (again.job().attempts(), again.job().last_error()),
            (2, Some(error.as_str()))
        );
        assert_eq!(again.job().trace(), first.job().trace());
        assert_eq!(again.job().enqueued_at(), first.job().enqueued_at());
        assert_eq!(
            key_of(&again),
            key_of(&first),
            "its key, which only the job's end releases"
        );
    }

    async fn a_job_given_back_carries_what_its_try_left_it(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        let mut first = queue.claim_one().await;
        let left = r#"{"time":"2027-01-01T06:30:00Z"}"#;

        first.carry(left);
        let given_back = queue.queue.retry(&first, queue.now(), "it is down");
        given_back.await.expect("retry");

        let second = queue.claim_one_given_back(&first).await;
        assert_eq!(second.job().payload(), left);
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
        assert_eq!(taken_over.job().enqueued_at(), stopped.job().enqueued_at());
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
    fn passed_over_at(queue: &Queue) -> Timestamp {
        queue.now().trunc_subsecs(3) - TimeDelta::minutes(1)
    }

    /// A worker that does not know the job's kind gives it back for one that
    /// does: its claim was no try.
    async fn a_job_passed_over_is_due_again_at_its_time_untried(queue: &Queue) {
        queue.push(&keyed(job_at(queue.now()))).await;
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
            .pass_over(&second, queue.now() + WAIT, Some(since))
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
        assert_eq!(third.job().enqueued_at(), first.job().enqueued_at());
        assert_eq!(
            key_of(&third),
            key_of(&first),
            "its key, after a retry and a pass-over"
        );
    }

    /// A worker that knows the job's kind has tried it.
    async fn a_job_given_back_forgets_that_it_was_passed_over(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        let passed = queue.claim_one().await;
        queue
            .queue
            .pass_over(&passed, queue.now(), Some(passed_over_at(queue)))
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

    /// A worker that knows the job's kind has seen it, though its handler
    /// could not run it yet.
    async fn a_job_put_off_forgets_that_it_was_passed_over(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        let passed = queue.claim_one().await;
        let since = passed_over_at(queue);
        queue
            .queue
            .pass_over(&passed, queue.now(), Some(since))
            .await
            .expect("pass over");
        let seen = queue.claim_one_given_back(&passed).await;
        assert_eq!(seen.job().passed_over_at(), Some(since));

        queue
            .queue
            .pass_over(&seen, queue.now(), None)
            .await
            .expect("put off");

        let again = queue.claim_one_given_back(&seen).await;
        assert_eq!(
            (again.job().attempts(), again.job().passed_over_at()),
            (1, None),
            "neither claim was a try"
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
            .pass_over(&late, queue.now(), Some(since))
            .await
            .expect("late pass over");
        queue
            .queue
            .pass_over(&current, queue.now(), Some(since))
            .await
            .expect("pass over");

        let again = queue.claim_all(2, 10).await;
        assert!(!again.is_empty(), "claimed again");
        assert_eq!(ids(&again), HashSet::from([job.id()]));
    }

    /// Else one that was tried once would go over the deployment's own rows.
    async fn a_job_works_for_its_tenant_on_every_try(queue: &Queue) {
        let acme = Some(TenantId::generate());
        queue.push(&job_at(queue.now()).in_tenant(acme)).await;

        let first = queue.claim_one().await;
        let down = "the store did not answer";
        let retried = queue.queue.retry(&first, queue.now(), down).await;
        retried.expect("retry");
        let second = queue.claim_one_given_back(&first).await;
        let since = Some(passed_over_at(queue));
        let passed = queue.queue.pass_over(&second, queue.now(), since).await;
        passed.expect("pass over");
        let third = queue.claim_one_given_back(&second).await;

        for claim in [&first, &second, &third] {
            assert_eq!(claim.job().tenant(), acme);
            assert_eq!(claim.job().payload(), first.job().payload());
        }
        assert_eq!(third.job().last_error(), Some(down));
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
    /// holds its claim, as a worker keeps the dead job before it takes the
    /// job out. `push` says whether the job runs again once that claim
    /// completes it: the retry fails when it does not.
    async fn push_says_whether_a_job_pushed_while_claimed_runs_again(queue: &Queue) {
        let now = queue.now();
        let job = job_at(now);
        assert!(queue.queue.push(&job).await.expect("push"), "a new id");
        let dying = queue.claim_one().await;
        let retried = QueuedJob::new(job.id(), job.kind(), job.payload(), now, now, None);

        let added = queue.queue.push(&retried).await.expect("push");
        queue.queue.complete(&dying).await.expect("complete");

        if added {
            let again = queue.claim_one_returned().await;
            assert_eq!(
                (again.job().id(), again.job().attempts()),
                (job.id(), 1),
                "queued again, with its tries ahead of it"
            );
        } else {
            queue.wait(LEASE).await;
            assert!(
                queue.claim(10).await.is_empty(),
                "nothing added, as it said"
            );
        }
    }

    async fn the_backlog_is_the_jobs_that_are_due(queue: &Queue) {
        let empty = queue.backlog_of(0).await;
        let now = queue.now();
        for seconds in [10, 30, 20] {
            queue.push(&job_at(now - TimeDelta::seconds(seconds))).await;
        }
        queue.push(&job_at(now + TimeDelta::days(1))).await;

        let waiting = queue.backlog_of(3).await;

        // A broker that keeps its own time cannot say for how long.
        if matches!(queue.time, Time::Told(_)) {
            assert_eq!(empty.longest_wait, Some(TimeDelta::zero()), "none waits");
            // To the millisecond: Postgres keeps no nanoseconds.
            let wait = waiting.longest_wait.map(|wait| wait.num_milliseconds());
            assert_eq!(wait, Some(30_000), "the one due the longest");
        } else {
            assert_eq!((empty.longest_wait, waiting.longest_wait), (None, None));
        }
    }

    async fn a_claimed_job_is_in_the_backlog_again_once_its_lease_runs_out(queue: &Queue) {
        queue.push(&job_at(queue.now())).await;
        queue.backlog_of(1).await;
        let claimed = queue.claim_all_leased(1, 10, WAIT).await;
        assert_eq!(claimed.len(), 1);

        queue.backlog_of(0).await;
        queue.wait(WAIT).await;
        queue.backlog_of(1).await;
    }

    /// Postgres and memory never hand one job to two claims. A standard SQS
    /// queue may, now and then, which ElasticMQ never does: a queue that
    /// keeps its own time is held only to taking every job.
    ///
    /// Its claims lease their jobs for longer than they can all take, one
    /// after another, not for [`LEASE`]. On a busy machine, claims can
    /// outlast a shorter lease, and a queue that keeps its own time then puts
    /// the job back. A later claim may take it again ahead of the jobs that
    /// none has taken yet, as RabbitMQ 4.4 does, and `claim_all`, which
    /// counts every job it takes, then stops short of them.
    async fn claims_made_at_once_take_every_job(queue: &Queue) {
        let exclusive = matches!(queue.time, Time::Told(_));
        let jobs: i32 = 20;
        // How long a claim on SQS or RabbitMQ may go on taking jobs: the
        // adapters' `CLAIM_BUDGET`, in `src/lib.rs`.
        let claim_time = TimeDelta::seconds(45);
        // The four claims made at once take a claim's time together; then
        // `claim_all` makes one claim for each job at most, since each takes
        // one at least or it stops; and one claim's time is to spare, as a
        // claim on RabbitMQ asks for its last message before its time runs
        // out, and can end a little after. With 20 jobs, 16.5 minutes, which
        // every queue keeps: RabbitMQ's `consumer_timeout` is 30 minutes by
        // default, and SQS hides a message for up to 12 hours.
        let lease = claim_time * (jobs + 2);
        let now = queue.now();
        let mut pushed = HashSet::new();
        for n in 0..jobs {
            let job = job_at(now - TimeDelta::milliseconds(n.into()));
            queue.push(&job).await;
            pushed.insert(job.id());
        }

        let (a, b, c, d) = tokio::join!(
            queue.claim_leased(6, lease),
            queue.claim_leased(6, lease),
            queue.claim_leased(6, lease),
            queue.claim_leased(6, lease),
        );
        let mut seen = HashSet::new();
        for claimed in [a, b, c, d].iter().flatten() {
            assert!(
                seen.insert(claimed.job().id()) || !exclusive,
                "claimed twice"
            );
        }
        for claimed in queue
            .claim_all_leased(pushed.len() - seen.len(), 10, lease)
            .await
        {
            assert!(
                seen.insert(claimed.job().id()) || !exclusive,
                "claimed twice"
            );
        }
        assert_eq!(seen, pushed, "every job");
    }
}

/// Which job holds each unique key, whatever queue the jobs wait in.
mod keys {
    use std::{
        collections::HashSet,
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    use kernel::ErrorKind;

    use super::*;

    kernel::contract_tests! {
        checks: [
            a_key_is_held_by_one_job_of_its_kind,
            an_expired_key_is_free_and_refreshing_it_keeps_it,
            keys_kept_together_are_each_kept_for_the_job_that_holds_it,
            only_the_job_that_holds_a_key_releases_it,
            keys_released_together_are_each_freed_for_the_job_that_holds_it,
            a_key_that_expired_long_ago_is_forgotten_and_those_first_first,
            a_key_given_up_is_freed_unless_its_job_is_known_to_be_queued,
            takes_made_at_once_give_the_key_to_one_job,
            a_take_waits_to_see_the_job_that_holds_the_key_queued,
            a_take_that_waits_takes_the_key_once_it_is_released,
            a_take_that_waits_takes_the_key_once_it_expires,
            a_take_fails_if_the_job_that_holds_the_key_is_not_queued_in_time,
        ];

        #[tokio::test(start_paused = true)]
        in_memory() => InMemoryUniqueKeys::default();

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_keys(pool, EncryptionMode::On).await;
    }

    /// Who holds which key, with `APP_ENCRYPTION` set to `both`: each is kept
    /// by its hash and by a code of it.
    mod both {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_key_is_held_by_one_job_of_its_kind,
                an_expired_key_is_free_and_refreshing_it_keeps_it,
                keys_kept_together_are_each_kept_for_the_job_that_holds_it,
                only_the_job_that_holds_a_key_releases_it,
                keys_released_together_are_each_freed_for_the_job_that_holds_it,
                a_key_given_up_is_freed_unless_its_job_is_known_to_be_queued,
                takes_made_at_once_give_the_key_to_one_job,
                a_take_that_waits_takes_the_key_once_it_is_released,
            ];

            #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_keys(pool, EncryptionMode::Both).await;
        }
    }

    /// As [`both`], with `APP_ENCRYPTION` set to `off`: by its hash alone.
    mod off {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_key_is_held_by_one_job_of_its_kind,
                an_expired_key_is_free_and_refreshing_it_keeps_it,
                keys_kept_together_are_each_kept_for_the_job_that_holds_it,
                only_the_job_that_holds_a_key_releases_it,
                keys_released_together_are_each_freed_for_the_job_that_holds_it,
                a_key_given_up_is_freed_unless_its_job_is_known_to_be_queued,
                takes_made_at_once_give_the_key_to_one_job,
                a_take_that_waits_takes_the_key_once_it_is_released,
            ];

            #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_keys(pool, EncryptionMode::Off).await;
        }
    }

    async fn postgres_keys(pool: PgPool, mode: EncryptionMode) -> PgUniqueKeys {
        let keys = keys_of(&pool, mode).await;
        PgUniqueKeys::new(with_read_only_reader(pool), keys)
    }

    const SWEEP: &str = "reports:Sweep";
    const BUILD: &str = "reports:Build";

    /// How long a job is still being queued while a take waits for it.
    const A_MOMENT: Duration = Duration::from_millis(50);

    /// To the microsecond, as Postgres keeps a time.
    fn now() -> Timestamp {
        SystemClock.now().trunc_subsecs(6)
    }

    /// Takes `key` for `job` of [`SWEEP`], and keeps it as a dispatch does
    /// once it has queued the job it took the key for. Returns the job that
    /// holds the key.
    async fn dispatch(
        keys: &dyn UniqueKeys,
        key: UniqueKey,
        job: JobId,
        now: Timestamp,
        until: Timestamp,
    ) -> JobId {
        let holder = keys.take(SWEEP, key, job, now, until).await.expect("take");
        if holder == job {
            keys.refresh(&[(SWEEP, key, job)], until)
                .await
                .expect("refresh");
        }
        holder
    }

    async fn a_key_is_held_by_one_job_of_its_kind(keys: &dyn UniqueKeys) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let until = now + TimeDelta::hours(1);
        let (first, second) = (JobId::generate(), JobId::generate());

        assert_eq!(dispatch(keys, key, first, now, until).await, first);
        assert_eq!(
            keys.take(SWEEP, key, second, now, until)
                .await
                .expect("take"),
            first,
            "held"
        );
        assert_eq!(
            keys.take(SWEEP, key, first, now, until)
                .await
                .expect("take"),
            first,
            "taking it again changes nothing"
        );
        assert_eq!(
            keys.take(BUILD, key, second, now, until)
                .await
                .expect("take"),
            second,
            "another kind's"
        );
        let other = UniqueKey::of("reports/2");
        assert_eq!(
            keys.take(SWEEP, other, second, now, until)
                .await
                .expect("take"),
            second
        );
    }

    async fn an_expired_key_is_free_and_refreshing_it_keeps_it(keys: &dyn UniqueKeys) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let at = |seconds| now + TimeDelta::seconds(seconds);
        let (first, second, third) = (JobId::generate(), JobId::generate(), JobId::generate());
        keys.take(SWEEP, key, first, now, at(10))
            .await
            .expect("take");

        keys.refresh(&[(SWEEP, key, first)], at(60))
            .await
            .expect("refresh");
        keys.refresh(&[(SWEEP, key, first)], at(30))
            .await
            .expect("refresh");
        keys.refresh(&[(SWEEP, key, second)], at(600))
            .await
            .expect("refresh");

        assert_eq!(
            keys.take(SWEEP, key, second, at(59), at(100))
                .await
                .expect("take"),
            first,
            "kept until 60, never earlier, and only by its job"
        );
        assert_eq!(
            keys.take(SWEEP, key, second, at(60), at(100))
                .await
                .expect("take"),
            second,
            "free once it expires"
        );
        keys.refresh(&[(SWEEP, key, first)], at(1_000))
            .await
            .expect("refresh");
        assert_eq!(
            keys.take(SWEEP, key, third, at(100), at(200))
                .await
                .expect("take"),
            third,
            "the job that lost it keeps nothing"
        );
        keys.refresh(&[(SWEEP, key, third)], at(300))
            .await
            .expect("refresh");
        assert_eq!(
            keys.take(SWEEP, key, first, at(250), at(400))
                .await
                .expect("take"),
            third,
            "an expired key that no other job took is its job's to keep"
        );
    }

    async fn a_key_that_expired_long_ago_is_forgotten_and_those_first_first(keys: &dyn UniqueKeys) {
        let now = now();
        let at = |seconds| now + TimeDelta::seconds(seconds);
        let [last, first, second, at_the_time] =
            ["reports/1", "reports/2", "reports/3", "reports/4"].map(UniqueKey::of);
        let job = JobId::generate();
        for (key, until) in [(last, 30), (first, 10), (second, 20), (at_the_time, 25)] {
            dispatch(keys, key, job, now, at(until)).await;
        }
        let forget = |limit| keys.delete_expired_before(at(25), limit);
        // Those that another job can take, at a time when each is still held.
        let free = async || {
            let mut free = Vec::new();
            for key in [first, second, at_the_time, last] {
                let another = JobId::generate();
                let holder = keys.take(SWEEP, key, another, now, at(1)).await;
                if holder.expect("take") == another {
                    let taken = [(SWEEP, key, another)];
                    keys.release(&taken).await.expect("release");
                    free.push(key);
                }
            }
            free
        };

        assert!(free().await.is_empty());
        assert_eq!(forget(1).await.expect("forget"), 1);
        assert!(free().await == [first], "one, which expired first");
        assert_eq!(forget(10).await.expect("forget"), 1);
        assert!(free().await == [first, second]);
        assert_eq!(
            forget(10).await.expect("forget"),
            0,
            "expired at 25 or later"
        );
    }

    async fn keys_kept_together_are_each_kept_for_the_job_that_holds_it(keys: &dyn UniqueKeys) {
        let now = now();
        let at = |seconds| now + TimeDelta::seconds(seconds);
        let [one, two, three] = ["reports/1", "reports/2", "reports/3"].map(UniqueKey::of);
        let (first, second, late) = (JobId::generate(), JobId::generate(), JobId::generate());
        for (kind, key, job) in [
            (SWEEP, one, first),
            (BUILD, one, second),
            (SWEEP, two, second),
            (SWEEP, three, first),
        ] {
            keys.take(kind, key, job, now, at(10)).await.expect("take");
        }

        let held = [
            (SWEEP, one, first),
            (BUILD, one, second),
            (SWEEP, two, first),
        ];
        keys.refresh(&held, at(60)).await.expect("refresh");
        keys.refresh(&[], at(60)).await.expect("nothing to keep");

        for (kind, key, holder, why) in [
            (SWEEP, one, first, "kept"),
            (BUILD, one, second, "kept, with a job and a kind of its own"),
            (SWEEP, two, late, "free: another job than its holder asked"),
            (SWEEP, three, late, "free: no job asked"),
        ] {
            let taken = keys.take(kind, key, late, at(30), at(90)).await;
            assert_eq!(taken.expect("take"), holder, "{why}");
        }
    }

    async fn only_the_job_that_holds_a_key_releases_it(keys: &dyn UniqueKeys) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let until = now + TimeDelta::hours(1);
        let (first, second) = (JobId::generate(), JobId::generate());
        dispatch(keys, key, first, now, until).await;

        for held in [(SWEEP, key, second), (BUILD, key, first)] {
            keys.release(&[held]).await.expect("release");
        }
        assert_eq!(
            keys.take(SWEEP, key, second, now, until)
                .await
                .expect("take"),
            first
        );
        keys.release(&[(SWEEP, key, first)]).await.expect("release");
        assert_eq!(
            keys.take(SWEEP, key, second, now, until)
                .await
                .expect("take"),
            second,
            "free"
        );
        keys.release(&[(SWEEP, key, first)])
            .await
            .expect("released already");
    }

    async fn keys_released_together_are_each_freed_for_the_job_that_holds_it(
        keys: &dyn UniqueKeys,
    ) {
        let now = now();
        let until = now + TimeDelta::hours(1);
        let [one, two, three] = ["reports/1", "reports/2", "reports/3"].map(UniqueKey::of);
        let (first, second, late) = (JobId::generate(), JobId::generate(), JobId::generate());
        let held = [
            (SWEEP, one, first),
            (BUILD, one, second),
            (SWEEP, two, second),
            (SWEEP, three, first),
        ];
        for (kind, key, job) in held {
            let taken = keys.take(kind, key, job, now, until).await;
            assert_eq!(taken.expect("take"), job);
        }
        keys.refresh(&held, until).await.expect("refresh");

        let ended = [
            (SWEEP, one, first),
            (BUILD, one, second),
            (SWEEP, two, first),
        ];
        keys.release(&ended).await.expect("release");
        keys.release(&[]).await.expect("nothing to free");

        for (kind, key, holder, why) in [
            (SWEEP, one, late, "freed"),
            (BUILD, one, late, "freed, with a job and a kind of its own"),
            (
                SWEEP,
                two,
                second,
                "held: another job than its holder asked",
            ),
            (SWEEP, three, first, "held: no job asked"),
        ] {
            let taken = keys.take(kind, key, late, now, until).await;
            assert_eq!(taken.expect("take"), holder, "{why}");
        }
    }

    async fn a_key_given_up_is_freed_unless_its_job_is_known_to_be_queued(keys: &dyn UniqueKeys) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let until = now + TimeDelta::hours(1);
        let (first, second) = (JobId::generate(), JobId::generate());
        let take = async |job| {
            let taken = keys.take(SWEEP, key, job, now, until).await;
            taken.expect("take")
        };
        assert_eq!(take(first).await, first, "about to be queued");

        for (kind, job) in [(SWEEP, second), (BUILD, first)] {
            keys.give_up(kind, key, job).await.expect("not its own");
        }
        assert_eq!(take(first).await, first, "still its own");
        keys.give_up(SWEEP, key, first).await.expect("give up");
        assert_eq!(take(second).await, second, "free");

        keys.refresh(&[(SWEEP, key, second)], until)
            .await
            .expect("queued");
        keys.give_up(SWEEP, key, second).await.expect("give up");
        assert_eq!(take(first).await, second, "a worker has it");
    }

    async fn takes_made_at_once_give_the_key_to_one_job(keys: &dyn UniqueKeys) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let until = now + TimeDelta::hours(1);
        let jobs: Vec<JobId> = (0..4).map(|_| JobId::generate()).collect();
        // Each finds the key expired, as a key that nothing released.
        let stale = JobId::generate();
        keys.take(
            SWEEP,
            key,
            stale,
            now - TimeDelta::hours(2),
            now - TimeDelta::hours(1),
        )
        .await
        .expect("take");

        let (a, b, c, d) = tokio::join!(
            dispatch(keys, key, jobs[0], now, until),
            dispatch(keys, key, jobs[1], now, until),
            dispatch(keys, key, jobs[2], now, until),
            dispatch(keys, key, jobs[3], now, until),
        );

        let holders = HashSet::from([a, b, c, d]);
        assert_eq!(holders.len(), 1, "one holder: {holders:?}");
        assert!(holders.is_subset(&jobs.iter().copied().collect()));
    }

    /// The first two jobs of a test that takes one key for each: the first
    /// holds it, and is still being queued.
    async fn first_being_queued(keys: &dyn UniqueKeys, key: UniqueKey, now: Timestamp) -> JobId {
        let first = JobId::generate();
        let until = now + TimeDelta::minutes(1);
        let taken = keys.take(SWEEP, key, first, now, until).await;
        assert_eq!(taken.expect("take"), first);
        first
    }

    async fn a_take_waits_to_see_the_job_that_holds_the_key_queued(keys: &dyn UniqueKeys) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let until = now + TimeDelta::hours(1);
        let first = first_being_queued(keys, key, now).await;
        let queued = AtomicBool::new(false);

        let (holder, ()) = tokio::join!(
            async {
                let holder = keys.take(SWEEP, key, JobId::generate(), now, until).await;
                assert!(queued.load(Ordering::SeqCst), "it did not wait");
                holder
            },
            async {
                tokio::time::sleep(A_MOMENT).await;
                queued.store(true, Ordering::SeqCst);
                keys.refresh(&[(SWEEP, key, first)], until)
                    .await
                    .expect("refresh");
            },
        );

        assert_eq!(holder.expect("take"), first);
    }

    async fn a_take_that_waits_takes_the_key_once_it_is_released(keys: &dyn UniqueKeys) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let until = now + TimeDelta::hours(1);
        let first = first_being_queued(keys, key, now).await;
        let second = JobId::generate();

        let (holder, released) = tokio::join!(keys.take(SWEEP, key, second, now, until), async {
            tokio::time::sleep(A_MOMENT).await;
            keys.release(&[(SWEEP, key, first)]).await
        },);

        released.expect("release");
        assert_eq!(holder.expect("take"), second);
    }

    async fn a_take_that_waits_takes_the_key_once_it_expires(keys: &dyn UniqueKeys) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let (soon, until) = (now + TimeDelta::seconds(1), now + TimeDelta::hours(1));
        let (first, second) = (JobId::generate(), JobId::generate());
        let taken = keys.take(SWEEP, key, first, now, soon).await;
        assert_eq!(taken.expect("take"), first);

        let holder = keys.take(SWEEP, key, second, now, until).await;

        assert_eq!(holder.expect("take"), second);
    }

    async fn a_take_fails_if_the_job_that_holds_the_key_is_not_queued_in_time(
        keys: &dyn UniqueKeys,
    ) {
        let (now, key) = (now(), UniqueKey::of("reports/1"));
        let until = now + TimeDelta::hours(1);
        let first = first_being_queued(keys, key, now).await;

        let taken = keys.take(SWEEP, key, JobId::generate(), now, until).await;

        let err = taken.expect_err("no job is queued");
        assert_eq!(err.kind(), ErrorKind::Internal);
        assert!(
            platform::busy::is_busy(&err),
            "a request gets a 503: {err:?}"
        );
        assert_eq!(
            keys.take(SWEEP, key, first, now, until)
                .await
                .expect("take"),
            first,
            "its key still"
        );
    }
}

/// How far each schedule has come, who queues its next job, and which run of
/// it goes.
mod schedules {
    use std::{collections::BTreeMap, time::Duration};

    use tokio::task::JoinSet;
    use uuid::Uuid;

    use super::*;

    kernel::contract_tests! {
        checks: [
            a_new_schedule_begins_now,
            one_instance_gets_the_times_that_it_claims_until_it_notes_them,
            claims_made_at_once_go_to_one_instance,
            an_instance_that_lost_the_answer_claims_again,
            another_instance_claims_once_a_claim_has_held_for_long_enough,
            an_instance_that_queued_nothing_lets_another_claim,
            a_schedule_never_goes_back,
            a_schedule_that_is_off_lets_its_times_pass,
            says_when_the_last_job_of_each_was_queued,
            one_run_of_a_schedule_goes_at_a_time,
            of_runs_that_are_to_begin_at_once_one_does,
            another_run_begins_once_one_has_gone_for_long_enough,
            the_first_to_begin_stands_for_all_that_have_come,
            a_job_that_somebody_asked_for_runs_for_its_own_time,
            a_run_that_begins_notes_the_time_of_its_job,
            a_run_that_begins_says_when_its_job_was_queued,
            a_job_that_begins_late_says_nothing_of_when_the_last_was_queued,
        ];

        #[tokio::test]
        in_memory() => InMemorySchedules::default();

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgSchedules::new(with_read_only_reader(pool));
    }

    const SUMMARY: &str = "orders:SendDailySummary";
    const CLEANUP: &str = "orders:CloseUnpaid";

    /// `minutes` after a moment two hours ago, so that a check may go some
    /// way ahead and stay behind the clock of a database.
    fn at(minutes: i64) -> Timestamp {
        static START: std::sync::OnceLock<Timestamp> = std::sync::OnceLock::new();
        *START.get_or_init(|| SystemClock.now() - TimeDelta::hours(2)) + TimeDelta::minutes(minutes)
    }

    const MINUTE: TimeDelta = TimeDelta::minutes(1);

    /// `by` claims the times until `time`, at that moment, for a minute.
    async fn claim(schedules: &dyn Schedules, kind: &str, time: i64, by: Uuid) -> TimeClaim {
        schedules
            .claim(kind, at(time), by, at(time), MINUTE)
            .await
            .expect("claim")
    }

    /// A schedule that began at the start.
    async fn begin(schedules: &dyn Schedules, kind: &str) {
        let begun = claim(schedules, kind, 0, Uuid::now_v7()).await;
        assert_eq!(begun, TimeClaim::Done(at(0)));
    }

    async fn note(schedules: &dyn Schedules, time: i64, by: Uuid, queued_at: Option<i64>) {
        schedules
            .note(SUMMARY, at(time), by, queued_at.map(at))
            .await
            .expect("note");
    }

    async fn last_queued(schedules: &dyn Schedules, kinds: &[&str]) -> BTreeMap<String, Timestamp> {
        let queued = schedules.last_queued(kinds).await.expect("last queued");
        queued.into_iter().collect()
    }

    async fn a_new_schedule_begins_now(schedules: &dyn Schedules) {
        let by = Uuid::now_v7();
        let first_look = schedules.claim(SUMMARY, at(0), by, at(5), MINUTE).await;

        assert_eq!(first_look.expect("claim"), TimeClaim::Done(at(5)));
        assert_eq!(
            claim(schedules, SUMMARY, 4, by).await,
            TimeClaim::Done(at(5))
        );
        assert_eq!(claim(schedules, SUMMARY, 6, by).await, TimeClaim::Taken);
    }

    async fn one_instance_gets_the_times_that_it_claims_until_it_notes_them(
        schedules: &dyn Schedules,
    ) {
        let (one, other) = (Uuid::now_v7(), Uuid::now_v7());
        for kind in [SUMMARY, CLEANUP] {
            begin(schedules, kind).await;
        }

        assert_eq!(claim(schedules, SUMMARY, 10, one).await, TimeClaim::Taken);
        assert_eq!(claim(schedules, SUMMARY, 10, other).await, TimeClaim::Held);
        assert_eq!(
            claim(schedules, CLEANUP, 10, other).await,
            TimeClaim::Taken,
            "another schedule's are its own"
        );
        note(schedules, 10, one, Some(10)).await;

        for by in [one, other] {
            assert_eq!(
                claim(schedules, SUMMARY, 10, by).await,
                TimeClaim::Done(at(10))
            );
        }
        assert_eq!(claim(schedules, CLEANUP, 10, one).await, TimeClaim::Held);
        assert_eq!(
            claim(schedules, SUMMARY, 11, other).await,
            TimeClaim::Taken,
            "the next time is anyone's, and the claim is over"
        );
    }

    async fn claims_made_at_once_go_to_one_instance(
        schedules: &(impl Schedules + Clone + 'static),
    ) {
        // The first look of a new schedule too, which ten make at once.
        for (time, taken) in [(0, 0), (10, 1)] {
            let mut claims = JoinSet::new();
            for _ in 0..10 {
                let schedules = schedules.clone();
                claims.spawn(async move { claim(&schedules, SUMMARY, time, Uuid::now_v7()).await });
            }
            let claims = claims.join_all().await;

            let took = claims.iter().filter(|claim| **claim == TimeClaim::Taken);
            assert_eq!(took.count(), taken, "{claims:?}");
            let held = claims.iter().filter(|claim| **claim == TimeClaim::Held);
            assert_eq!(held.count(), 9 * taken, "{claims:?}");
        }
    }

    async fn an_instance_that_lost_the_answer_claims_again(schedules: &dyn Schedules) {
        let (one, other) = (Uuid::now_v7(), Uuid::now_v7());
        begin(schedules, SUMMARY).await;
        assert_eq!(claim(schedules, SUMMARY, 10, one).await, TimeClaim::Taken);

        assert_eq!(claim(schedules, SUMMARY, 10, one).await, TimeClaim::Taken);

        assert_eq!(claim(schedules, SUMMARY, 10, other).await, TimeClaim::Held);
    }

    /// It may have stopped with a job queued, or without. Here it is real time
    /// that passes, by the clock that the store goes by.
    async fn another_instance_claims_once_a_claim_has_held_for_long_enough(
        schedules: &dyn Schedules,
    ) {
        let (one, other, third) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        begin(schedules, SUMMARY).await;
        let look = async |by, hold| {
            let claimed = schedules.claim(SUMMARY, at(10), by, SystemClock.now(), hold);
            claimed.await.expect("claim")
        };
        let two_seconds = TimeDelta::seconds(2);
        assert_eq!(look(one, two_seconds).await, TimeClaim::Taken);

        assert_eq!(look(other, MINUTE).await, TimeClaim::Held);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(look(other, MINUTE).await, TimeClaim::Taken);

        // The first was only slow. What it ends is its own claim, not that
        // of the other.
        schedules.release(SUMMARY, one).await.expect("release");
        assert_eq!(look(third, MINUTE).await, TimeClaim::Held);
        note(schedules, 5, one, Some(5)).await;
        assert_eq!(look(third, MINUTE).await, TimeClaim::Held);
        assert_eq!(look(other, MINUTE).await, TimeClaim::Taken);
    }

    async fn an_instance_that_queued_nothing_lets_another_claim(schedules: &dyn Schedules) {
        let (one, other) = (Uuid::now_v7(), Uuid::now_v7());
        begin(schedules, SUMMARY).await;
        assert_eq!(claim(schedules, SUMMARY, 10, one).await, TimeClaim::Taken);

        schedules.release(SUMMARY, one).await.expect("release");

        assert_eq!(claim(schedules, SUMMARY, 10, other).await, TimeClaim::Taken);
        schedules
            .release("orders:Unknown", one)
            .await
            .expect("nothing to release");
    }

    async fn a_schedule_never_goes_back(schedules: &dyn Schedules) {
        let by = Uuid::now_v7();
        begin(schedules, SUMMARY).await;
        note(schedules, 10, by, Some(10)).await;

        note(schedules, 5, by, Some(5)).await;
        // By one that finds the schedule off, which was on as the job of the
        // same time was queued.
        for time in [5, 10] {
            schedules.pass(SUMMARY, at(time)).await.expect("pass");
        }

        assert_eq!(
            claim(schedules, SUMMARY, 9, by).await,
            TimeClaim::Done(at(10))
        );
        let queued = last_queued(schedules, &[SUMMARY]).await;
        assert_eq!(queued.get(SUMMARY), Some(&at(10)));
    }

    async fn a_schedule_that_is_off_lets_its_times_pass(schedules: &dyn Schedules) {
        let (one, other) = (Uuid::now_v7(), Uuid::now_v7());
        // One that was never on, and one that is turned off.
        schedules.pass(CLEANUP, at(10)).await.expect("pass");
        begin(schedules, SUMMARY).await;
        note(schedules, 5, one, Some(5)).await;
        assert_eq!(claim(schedules, SUMMARY, 9, one).await, TimeClaim::Taken);
        schedules.pass(SUMMARY, at(10)).await.expect("pass");

        for kind in [CLEANUP, SUMMARY] {
            assert_eq!(
                claim(schedules, kind, 10, other).await,
                TimeClaim::Done(at(10)),
                "nothing makes up for it"
            );
        }
        assert_eq!(
            last_queued(schedules, &[CLEANUP, SUMMARY]).await,
            BTreeMap::new()
        );
        assert_eq!(claim(schedules, CLEANUP, 11, other).await, TimeClaim::Taken);
        // By the clock of the one that queues: a minute has not passed.
        let while_it_queues = schedules.claim(SUMMARY, at(11), other, at(9), MINUTE);
        assert_eq!(while_it_queues.await.expect("claim"), TimeClaim::Held);
    }

    async fn says_when_the_last_job_of_each_was_queued(schedules: &dyn Schedules) {
        let by = Uuid::now_v7();
        for kind in [SUMMARY, CLEANUP] {
            begin(schedules, kind).await;
        }
        let both = [SUMMARY, CLEANUP, "orders:Unknown"];
        assert_eq!(last_queued(schedules, &both).await, BTreeMap::new());

        note(schedules, 10, by, Some(12)).await;
        // The next time is left out.
        note(schedules, 20, by, None).await;

        let summary = BTreeMap::from([(SUMMARY.to_owned(), at(12))]);
        assert_eq!(last_queued(schedules, &both).await, summary);
        assert_eq!(last_queued(schedules, &[CLEANUP]).await, BTreeMap::new());
        assert_eq!(last_queued(schedules, &[]).await, BTreeMap::new());
    }

    /// A try of `job`, which the schedule queued for `time` at that time.
    fn own(job: JobId, time: i64) -> Run {
        Run {
            id: Uuid::now_v7(),
            job,
            time: at(time),
            queued_at: Some(at(time)),
        }
    }

    /// A try of a job that somebody asked for, for `time`.
    fn asked_for(time: i64) -> Run {
        Run {
            queued_at: None,
            ..own(JobId::generate(), time)
        }
    }

    /// Whether `run` begins, to go for a minute at most.
    async fn begin_run(schedules: &dyn Schedules, run: Run) -> Turn {
        let begun = schedules.begin_run(SUMMARY, run, SystemClock.now(), MINUTE);
        begun.await.expect("begin")
    }

    async fn end_run(schedules: &dyn Schedules, run: Run) {
        schedules.end_run(SUMMARY, run.id).await.expect("end");
    }

    async fn one_run_of_a_schedule_goes_at_a_time(schedules: &dyn Schedules) {
        let first = own(JobId::generate(), 10);
        let (next, asked) = (own(JobId::generate(), 20), asked_for(15));
        assert_eq!(begin_run(schedules, first).await, Turn::Begun(at(10)));

        // Nor does the same job, which a queue may hand out twice.
        let twice = own(first.job, 10);
        for other in [next, asked, twice] {
            assert_eq!(begin_run(schedules, other).await, Turn::Busy);
            // One that does not go ends nothing.
            end_run(schedules, other).await;
        }
        let of_another = schedules.begin_run(CLEANUP, next, SystemClock.now(), MINUTE);
        assert_eq!(of_another.await.expect("begin"), Turn::Begun(at(20)));

        end_run(schedules, first).await;
        assert_eq!(begin_run(schedules, next).await, Turn::Begun(at(20)));
        end_run(schedules, first).await;
        assert_eq!(begin_run(schedules, asked).await, Turn::Busy);
        end_run(schedules, next).await;
        assert_eq!(begin_run(schedules, asked).await, Turn::Begun(at(15)));
        assert_eq!(begin_run(schedules, asked_for(15)).await, Turn::Busy);

        schedules
            .end_run("orders:Unknown", first.id)
            .await
            .expect("nothing to end");
    }

    async fn of_runs_that_are_to_begin_at_once_one_does(
        schedules: &(impl Schedules + Clone + 'static),
    ) {
        // Of a schedule that nobody knows yet too.
        for _ in 0..2 {
            let mut runs = JoinSet::new();
            for _ in 0..10 {
                let (schedules, run) = (schedules.clone(), asked_for(10));
                runs.spawn(async move { (begin_run(&schedules, run).await, run) });
            }
            let runs = runs.join_all().await;

            let begun = runs.iter().filter(|(turn, _)| *turn == Turn::Begun(at(10)));
            let begun: Vec<Run> = begun.map(|(_, run)| *run).collect();
            assert_eq!(begun.len(), 1, "{runs:?}");
            let busy = runs.iter().filter(|(turn, _)| *turn == Turn::Busy);
            assert_eq!(busy.count(), 9, "{runs:?}");
            end_run(schedules, begun[0]).await;
        }
    }

    /// Its worker has stopped. Here it is real time that passes, by the clock
    /// that the store goes by.
    async fn another_run_begins_once_one_has_gone_for_long_enough(schedules: &dyn Schedules) {
        let (first, next) = (own(JobId::generate(), 10), own(JobId::generate(), 20));
        let two_seconds = TimeDelta::seconds(2);
        let begun = schedules.begin_run(SUMMARY, first, SystemClock.now(), two_seconds);
        assert_eq!(begun.await.expect("begin"), Turn::Begun(at(10)));

        assert_eq!(begin_run(schedules, next).await, Turn::Busy);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(begin_run(schedules, next).await, Turn::Begun(at(20)));
    }

    async fn the_first_to_begin_stands_for_all_that_have_come(schedules: &dyn Schedules) {
        let by = Uuid::now_v7();
        let jobs: [JobId; 4] = std::array::from_fn(|_| JobId::generate());
        begin(schedules, SUMMARY).await;
        for time in [10, 20, 30] {
            note(schedules, time, by, Some(time)).await;
        }

        // It waited until long after its time: two more have come.
        let first = own(jobs[0], 10);
        assert_eq!(begin_run(schedules, first).await, Turn::Begun(at(30)));
        for (job, time) in [(jobs[1], 10), (jobs[1], 20), (jobs[2], 30)] {
            let other = begin_run(schedules, own(job, time)).await;
            assert_eq!(other, Turn::StoodFor(jobs[0]), "while the first goes");
        }
        end_run(schedules, first).await;
        let over = begin_run(schedules, own(jobs[2], 30)).await;
        assert_eq!(over, Turn::StoodFor(jobs[0]), "once it is over");

        // Tried again, it is for the same time, whatever came since.
        note(schedules, 40, by, None).await;
        let again = own(jobs[0], 10);
        assert_eq!(begin_run(schedules, again).await, Turn::Begun(at(30)));
        end_run(schedules, again).await;

        let next = own(jobs[3], 40);
        assert_eq!(begin_run(schedules, next).await, Turn::Begun(at(40)));
        end_run(schedules, next).await;
        let first = begin_run(schedules, own(jobs[0], 10)).await;
        assert_eq!(first, Turn::StoodFor(jobs[3]), "the next has begun since");
    }

    async fn a_job_that_somebody_asked_for_runs_for_its_own_time(schedules: &dyn Schedules) {
        let by = Uuid::now_v7();
        // It begins a schedule that nobody knows yet, as a look would.
        let (unknown, now) = (asked_for(-10), at(0));
        let begun = schedules.begin_run(CLEANUP, unknown, now, MINUTE).await;
        assert_eq!(begun.expect("begin"), Turn::Begun(at(-10)));
        let looked = claim(schedules, CLEANUP, 0, by).await;
        assert_eq!(looked, TimeClaim::Done(at(0)));
        assert_eq!(last_queued(schedules, &[CLEANUP]).await, BTreeMap::new());

        begin(schedules, SUMMARY).await;
        let job = JobId::generate();
        let first = own(job, 30);
        assert_eq!(begin_run(schedules, first).await, Turn::Begun(at(30)));
        end_run(schedules, first).await;
        // For a day to do again, and for a time that has not come, as by a
        // server whose clock is wrong.
        for time in [10, 30, 1_000_000] {
            let asked = asked_for(time);
            assert_eq!(begin_run(schedules, asked).await, Turn::Begun(at(time)));
            end_run(schedules, asked).await;
        }

        // It stood for none, and no time is done by it.
        let again = own(job, 30);
        assert_eq!(begin_run(schedules, again).await, Turn::Begun(at(30)));
        let next = claim(schedules, SUMMARY, 40, by).await;
        assert_eq!(next, TimeClaim::Taken);
        let queued = last_queued(schedules, &[SUMMARY]).await;
        assert_eq!(queued.get(SUMMARY), Some(&at(30)));
    }

    /// The instance that queued it may have stopped before it did.
    async fn a_run_that_begins_notes_the_time_of_its_job(schedules: &dyn Schedules) {
        let (stopped, other) = (Uuid::now_v7(), Uuid::now_v7());
        begin(schedules, SUMMARY).await;
        let claimed = claim(schedules, SUMMARY, 10, stopped).await;
        assert_eq!(claimed, TimeClaim::Taken);

        // Also of a schedule whose row is gone, as from a restored database.
        for kind in [SUMMARY, CLEANUP] {
            let run = Run {
                queued_at: Some(at(11)),
                ..own(JobId::generate(), 10)
            };
            let begun = schedules.begin_run(kind, run, at(60), MINUTE).await;
            assert_eq!(begun.expect("begin"), Turn::Begun(at(10)));

            let looked = claim(schedules, kind, 10, other).await;
            assert_eq!(looked, TimeClaim::Done(at(10)));
            let queued = last_queued(schedules, &[kind]).await;
            assert_eq!(queued.get(kind), Some(&at(11)));
        }
        let next = claim(schedules, CLEANUP, 20, other).await;
        assert_eq!(next, TimeClaim::Taken, "it makes up for what came since");
    }

    /// The queue may have taken it without an answer. The next look then finds
    /// that one in the way, and notes its time as left out.
    async fn a_run_that_begins_says_when_its_job_was_queued(schedules: &dyn Schedules) {
        let by = Uuid::now_v7();
        // When the jobs for 10, 20 and 30 were queued, as far as anybody noted
        // it, and which one begins. The last was queued at 20.
        for (kind, noted, begins) in [
            (SUMMARY, [Some(10), None, None], 20),
            (CLEANUP, [None, Some(20), None], 10),
        ] {
            begin(schedules, kind).await;
            for (time, queued_at) in [10, 20, 30].into_iter().zip(noted) {
                let noted = schedules.note(kind, at(time), by, queued_at.map(at));
                noted.await.expect("note");
            }

            let run = own(JobId::generate(), begins);
            let begun = schedules.begin_run(kind, run, SystemClock.now(), MINUTE);

            assert_eq!(begun.await.expect("begin"), Turn::Begun(at(30)));
            assert_eq!(last_queued(schedules, &[kind]).await[kind], at(20));
        }
    }

    async fn a_job_that_begins_late_says_nothing_of_when_the_last_was_queued(
        schedules: &dyn Schedules,
    ) {
        // Turned off, its times pass: also one that an instance which still
        // found it on had just queued a job for.
        for (kind, time) in [(SUMMARY, 10), (CLEANUP, 20)] {
            begin(schedules, kind).await;
            schedules.pass(kind, at(20)).await.expect("pass");

            let late = own(JobId::generate(), time);
            let late = schedules.begin_run(kind, late, SystemClock.now(), MINUTE);

            assert_eq!(late.await.expect("begin"), Turn::Begun(at(20)));
            assert_eq!(last_queued(schedules, &[kind]).await, BTreeMap::new());
        }
    }
}

/// Jobs unique by a key, over each queue: the use cases that queue, claim
/// and end them, with the queue under test and a store of keys. The broker
/// checks keep the keys in memory: Postgres keeps them whatever the queue,
/// and its own checks, `keys::postgres`, cover it. In memory they are known
/// by their hash alone, so the messages carry that there, as with
/// `APP_ENCRYPTION=off`; that they carry the code which Postgres knows
/// otherwise is `message`'s to show.
mod unique {
    use std::sync::{Arc, Mutex};

    use jobs_application::{
        Claim, JobsUseCases, Looked, Outcome, Progress, QueueScheduledJob, Tried,
    };
    use jobs_domain::{JobCatalog, KEY_HOLD};
    use kernel::{
        JobKind, NewJob, Schedule, ScheduledRun, When,
        testing::{FakeAuthorizer, FakeFeatures},
    };
    use uuid::Uuid;

    use super::*;
    use crate::support::{self, Scratch};

    kernel::contract_tests! {
        checks: [
            a_second_dispatch_while_the_first_waits_queues_nothing,
            a_second_dispatch_while_the_first_runs_queues_nothing,
            a_key_is_free_again_once_its_job_succeeds,
            a_key_is_free_again_once_its_job_fails_for_good,
            a_key_is_free_again_once_its_job_dies_out_of_tries,
            a_job_given_back_keeps_its_key,
            a_job_put_off_keeps_its_key,
            an_expired_key_is_free,
            dispatches_made_at_once_queue_one_job,
            a_time_of_a_schedule_gets_one_job_that_says_which_time_it_is_for,
            a_time_that_comes_before_the_job_of_the_last_is_over_gets_none,
            servers_that_look_at_once_queue_one_job_for_a_time,
            a_server_that_stops_halfway_leaves_no_time_without_its_job,
            of_the_copies_of_a_job_that_a_queue_holds_one_runs,
        ];

        #[tokio::test]
        in_memory() => Unique::told(
            InMemoryJobQueue::default(),
            InMemoryUniqueKeys::default(),
            InMemorySchedules::default(),
        );

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_unique(pool, EncryptionMode::On).await;

        #[tokio::test]
        #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
        sqs() => Unique::live(crate::queue::sqs_queue(EncryptionMode::Off).await, None);

        #[tokio::test]
        #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
        rabbitmq() => rabbitmq_unique().await;
    }

    /// When a key is free again, with `APP_ENCRYPTION` set to `both`: the
    /// queue and the table know it by its hash and by its code.
    mod both {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_second_dispatch_while_the_first_runs_queues_nothing,
                a_key_is_free_again_once_its_job_succeeds,
                a_key_is_free_again_once_its_job_fails_for_good,
                a_key_is_free_again_once_its_job_dies_out_of_tries,
                a_job_given_back_keeps_its_key,
                dispatches_made_at_once_queue_one_job,
            ];

            #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_unique(pool, EncryptionMode::Both).await;
        }
    }

    /// As [`both`], with `APP_ENCRYPTION` set to `off`: by its hash alone.
    mod off {
        use super::*;

        kernel::contract_tests! {
            checks: [
                a_second_dispatch_while_the_first_runs_queues_nothing,
                a_key_is_free_again_once_its_job_succeeds,
                a_key_is_free_again_once_its_job_fails_for_good,
                a_key_is_free_again_once_its_job_dies_out_of_tries,
                a_job_given_back_keeps_its_key,
                dispatches_made_at_once_queue_one_job,
            ];

            #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_unique(pool, EncryptionMode::Off).await;
        }
    }

    async fn postgres_unique(pool: PgPool, mode: EncryptionMode) -> Unique {
        let keys = keys_of(&pool, mode).await;
        Unique::told(
            PgJobQueue::new(with_read_only_reader(pool.clone()), keys.clone()),
            PgUniqueKeys::new(with_read_only_reader(pool.clone()), keys),
            PgSchedules::new(with_read_only_reader(pool)),
        )
    }

    /// Tried ten times.
    const SWEEP: JobKind = JobKind::new("reports:Sweep");
    /// Tried once.
    const BUILD: JobKind = JobKind::new("reports:Build").with_max_attempts(1);

    /// The time the use cases read, `ahead` of the queue's: the time told,
    /// for Postgres and memory, or the system's, for a broker.
    struct Now {
        told: Option<Arc<Mutex<Timestamp>>>,
        ahead: TimeDelta,
    }

    impl Clock for Now {
        fn now(&self) -> Timestamp {
            let now = match &self.told {
                Some(told) => *told.lock().expect("the time"),
                None => SystemClock.now(),
            };
            now + self.ahead
        }
    }

    /// A queue under test, a store of keys, and the use cases over them.
    struct Unique {
        queue: Arc<dyn JobQueue>,
        keys: Arc<dyn UniqueKeys>,
        schedules: Arc<dyn Schedules>,
        dead: Arc<InMemoryDeadJobRepository>,
        told: Option<Arc<Mutex<Timestamp>>>,
        /// The queue that the check made on a broker, deleted when it ends.
        _scratch: Option<Scratch>,
    }

    impl Unique {
        fn told(
            queue: impl JobQueue + 'static,
            keys: impl UniqueKeys + 'static,
            schedules: impl Schedules + 'static,
        ) -> Self {
            Self {
                queue: Arc::new(queue),
                keys: Arc::new(keys),
                schedules: Arc::new(schedules),
                dead: Arc::default(),
                told: Some(Arc::new(Mutex::new(SystemClock.now()))),
                _scratch: None,
            }
        }

        fn live(queue: impl JobQueue + 'static, scratch: Option<Scratch>) -> Self {
            Self {
                queue: Arc::new(queue),
                keys: Arc::new(InMemoryUniqueKeys::default()),
                schedules: Arc::new(InMemorySchedules::default()),
                dead: Arc::default(),
                told: None,
                _scratch: scratch,
            }
        }

        /// The jobs module's use cases, with the clock `ahead` of the
        /// queue's.
        fn at(&self, ahead: TimeDelta) -> JobsUseCases {
            JobsUseCases::new(
                Arc::new(FakeAuthorizer::allow_all()),
                self.queue.clone(),
                self.dead.clone(),
                self.dead.clone(),
                self.keys.clone(),
                self.schedules.clone(),
                JobCatalog::new([SWEEP, BUILD])
                    .expect("a catalog")
                    .with_schedules([Schedule::always(SWEEP, When::every_minutes(1))]),
                Arc::new(Now {
                    told: self.told.clone(),
                    ahead,
                }),
                TimeDelta::days(90),
            )
        }

        fn now(&self) -> JobsUseCases {
            self.at(TimeDelta::zero())
        }

        /// The time that the queue has.
        fn queues_now(&self) -> Timestamp {
            match &self.told {
                Some(told) => *told.lock().expect("the time"),
                None => SystemClock.now(),
            }
        }

        /// Queues a job of `kind` unique by `key`, and returns the id that
        /// queuing it gives.
        async fn dispatch(&self, kind: JobKind, key: &str) -> Uuid {
            dispatch(&self.now(), kind, key).await
        }

        /// The jobs that one claim takes. A broker hands out a job a moment
        /// after it is sent, so a live queue is asked again until a claim
        /// takes some, or two seconds have passed.
        async fn claim(&self) -> Vec<Claim> {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                let claims = self.now().claim_jobs.execute(10).await.expect("claim");
                if !claims.is_empty()
                    || self.told.is_some()
                    || tokio::time::Instant::now() >= deadline
                {
                    return claims;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }

        /// The one job due, claimed.
        async fn claim_one(&self) -> Claim {
            let mut claims = self.claim().await;
            assert_eq!(claims.len(), 1, "one job is due");
            claims.remove(0)
        }

        async fn finish(&self, claim: &Claim, outcome: Result<(), AppError>) -> Outcome {
            self.now()
                .finish_job
                .execute(claim, outcome)
                .await
                .expect("finish")
        }

        /// That no other job is due: one claim more takes nothing.
        async fn nothing_else_due(&self) {
            let claims = self.now().claim_jobs.execute(10).await.expect("claim");
            let ids: Vec<Uuid> = claims.iter().map(|claim| claim.job().id()).collect();
            assert!(ids.is_empty(), "queued as well: {ids:?}");
        }
    }

    async fn dispatch(jobs: &JobsUseCases, kind: JobKind, key: &str) -> Uuid {
        let job = NewJob::new(kind, &key).expect("a job").unique_by(key);
        jobs.enqueue_job.execute(job, None).await.expect("enqueue")
    }

    /// A queue of its own on the RabbitMQ of `docker-compose.yml`.
    async fn rabbitmq_unique() -> Unique {
        let (clock, keys) = (Arc::new(SystemClock), support::keys(EncryptionMode::Off));
        let (queue, scratch) = support::rabbitmq_queue("unique", clock, keys).await;
        Unique::live(queue, Some(scratch))
    }

    async fn a_second_dispatch_while_the_first_waits_queues_nothing(jobs: &Unique) {
        let first = jobs.dispatch(SWEEP, "reports/1").await;

        let second = jobs.dispatch(SWEEP, "reports/1").await;

        assert_eq!(second, first, "the id of the job that waits");
        assert_eq!(jobs.claim_one().await.job().id(), first);
        jobs.nothing_else_due().await;
    }

    async fn a_second_dispatch_while_the_first_runs_queues_nothing(jobs: &Unique) {
        let first = jobs.dispatch(SWEEP, "reports/1").await;
        let running = jobs.claim_one().await;

        let second = jobs.dispatch(SWEEP, "reports/1").await;

        assert_eq!(second, first, "the id of the job that runs");
        jobs.nothing_else_due().await;
        assert_eq!(jobs.finish(&running, Ok(())).await, Outcome::Done);
    }

    async fn a_key_is_free_again_once_its_job_succeeds(jobs: &Unique) {
        let first = jobs.dispatch(SWEEP, "reports/1").await;
        let running = jobs.claim_one().await;
        assert_eq!(jobs.dispatch(SWEEP, "reports/1").await, first, "held");
        assert_eq!(jobs.finish(&running, Ok(())).await, Outcome::Done);

        let next = jobs.dispatch(SWEEP, "reports/1").await;

        assert_ne!(next, first);
        assert_eq!(jobs.claim_one().await.job().id(), next, "queued");
    }

    async fn a_key_is_free_again_once_its_job_fails_for_good(jobs: &Unique) {
        let first = jobs.dispatch(SWEEP, "reports/1").await;
        let running = jobs.claim_one().await;
        assert_eq!(jobs.dispatch(SWEEP, "reports/1").await, first, "held");
        let gone = AppError::not_found("reports.not_found", "no report has that id");
        assert_eq!(jobs.finish(&running, Err(gone)).await, Outcome::Dead);

        let next = jobs.dispatch(SWEEP, "reports/1").await;

        assert_ne!(next, first);
        assert_eq!(jobs.claim_one().await.job().id(), next, "queued");
    }

    async fn a_key_is_free_again_once_its_job_dies_out_of_tries(jobs: &Unique) {
        let first = jobs.dispatch(BUILD, "reports/1").await;
        let running = jobs.claim_one().await;
        assert_eq!(jobs.dispatch(BUILD, "reports/1").await, first, "held");
        let down = AppError::internal("the store did not answer".to_owned());
        assert_eq!(jobs.finish(&running, Err(down)).await, Outcome::Dead);

        let next = jobs.dispatch(BUILD, "reports/1").await;

        assert_ne!(next, first);
        assert_eq!(jobs.claim_one().await.job().id(), next, "queued");
    }

    async fn a_job_given_back_keeps_its_key(jobs: &Unique) {
        let first = jobs.dispatch(SWEEP, "reports/1").await;
        let running = jobs.claim_one().await;
        let down = AppError::internal("the store did not answer".to_owned());
        let Outcome::Retried { .. } = jobs.finish(&running, Err(down)).await else {
            panic!("tried again")
        };

        let second = jobs.dispatch(SWEEP, "reports/1").await;

        assert_eq!(
            second, first,
            "the id of the job that waits to be tried again"
        );
        jobs.nothing_else_due().await;
    }

    async fn a_job_put_off_keeps_its_key(jobs: &Unique) {
        let first = jobs.dispatch(SWEEP, "reports/1").await;
        let running = jobs.claim_one().await;
        let wait = std::time::Duration::from_secs(60);
        let busy = AppError::too_many_requests("reports.busy", "the store asks to wait", wait);
        let Outcome::PutOff { .. } = jobs.finish(&running, Err(busy)).await else {
            panic!("put off")
        };

        let second = jobs.dispatch(SWEEP, "reports/1").await;

        assert_eq!(second, first, "the id of the job that was put off");
        jobs.nothing_else_due().await;
    }

    async fn an_expired_key_is_free(jobs: &Unique) {
        let first = jobs.dispatch(SWEEP, "reports/1").await;
        let before = jobs.at(KEY_HOLD - TimeDelta::minutes(1));
        let later = jobs.at(KEY_HOLD);

        assert_eq!(dispatch(&before, SWEEP, "reports/1").await, first, "held");
        let next = dispatch(&later, SWEEP, "reports/1").await;

        assert_ne!(next, first, "due an hour before, and never claimed");
        assert_eq!(dispatch(&later, SWEEP, "reports/1").await, next, "taken");
        assert_eq!(jobs.claim_one().await.job().id(), first, "still queued");
    }

    async fn dispatches_made_at_once_queue_one_job(jobs: &Unique) {
        let use_cases = jobs.now();

        let (a, b, c, d) = tokio::join!(
            dispatch(&use_cases, SWEEP, "reports/1"),
            dispatch(&use_cases, SWEEP, "reports/1"),
            dispatch(&use_cases, SWEEP, "reports/1"),
            dispatch(&use_cases, SWEEP, "reports/1"),
        );

        assert!([b, c, d].iter().all(|id| *id == a), "{:?}", [a, b, c, d]);
        assert_eq!(jobs.claim_one().await.job().id(), a);
        jobs.nothing_else_due().await;
    }

    /// A server that looks at a schedule whose times come each minute, by a
    /// clock that the check moves, whatever time the queue has.
    struct Server {
        schedule: Schedule,
        clock: Arc<Mutex<Timestamp>>,
        look: QueueScheduledJob,
        progress: Progress,
        jobs: JobsUseCases,
    }

    /// What the clock of a [`Server`] shows `minutes` and half a one after it
    /// started.
    fn minute(minutes: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + TimeDelta::minutes(minutes) + TimeDelta::seconds(30)
    }

    /// The time that has come by then.
    fn time(minutes: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + TimeDelta::minutes(minutes)
    }

    impl Server {
        /// One that has looked once, so that the times of `kind` begin. Its
        /// clock is `fast`.
        async fn started(jobs: &Unique, kind: JobKind, fast: TimeDelta) -> Self {
            let clock = Arc::new(Mutex::new(minute(0)));
            let mut server = Self {
                schedule: Schedule::always(kind, When::every_minutes(1)),
                look: QueueScheduledJob::new(
                    jobs.schedules.clone(),
                    Arc::new(FakeFeatures::off()),
                    Arc::new(Now {
                        told: Some(clock.clone()),
                        ahead: fast,
                    }),
                ),
                clock,
                progress: Progress::default(),
                jobs: jobs.now(),
            };
            assert_eq!(server.looks_at(minute(0)).await, Looked::NothingDue);
            server
        }

        async fn looks_at(&mut self, now: Timestamp) -> Looked {
            *self.clock.lock().expect("the time") = now;
            let enqueue = |job| self.jobs.enqueue_job.execute_and_tell(job, None);
            let looked = self
                .look
                .execute(self.schedule, &mut self.progress, enqueue);
            looked.await.expect("everything answers")
        }

        /// The job that it would queue `now`. It queues nothing, and leaves the
        /// time as it was.
        async fn would_queue(&mut self, now: Timestamp) -> NewJob {
            *self.clock.lock().expect("the time") = now;
            let mut job = None;
            let keep = |queued| {
                job = Some(queued);
                std::future::ready(Err(AppError::internal("the check keeps it".to_owned())))
            };
            let looked = self.look.execute(self.schedule, &mut self.progress, keep);
            looked.await.expect_err("nothing is queued");
            job.expect("a time has come")
        }
    }

    /// The time that the job of `claim` is for.
    fn is_for(claim: &Claim) -> Timestamp {
        let run: ScheduledRun = claim.job().payload().expect("a run");
        run.time
    }

    async fn a_time_of_a_schedule_gets_one_job_that_says_which_time_it_is_for(jobs: &Unique) {
        let mut server = Server::started(jobs, SWEEP, TimeDelta::zero()).await;

        for minutes in [1, 2] {
            assert_eq!(server.looks_at(minute(minutes)).await, Looked::Queued);
            assert_eq!(server.looks_at(minute(minutes)).await, Looked::NothingDue);

            let run = jobs.claim_one().await;
            assert_eq!(run.kind(), SWEEP);
            assert_eq!(is_for(&run), time(minutes));
            assert_eq!(jobs.finish(&run, Ok(())).await, Outcome::Done);
        }
        // Nobody looked for a day.
        let days = 24 * 60;
        assert_eq!(server.looks_at(minute(days)).await, Looked::Queued);
        assert_eq!(is_for(&jobs.claim_one().await), time(days));
        jobs.nothing_else_due().await;
    }

    async fn a_time_that_comes_before_the_job_of_the_last_is_over_gets_none(jobs: &Unique) {
        let mut server = Server::started(jobs, SWEEP, TimeDelta::zero()).await;
        assert_eq!(server.looks_at(minute(1)).await, Looked::Queued);

        assert_eq!(server.looks_at(minute(2)).await, Looked::LeftOut, "waits");
        let run = jobs.claim_one().await;
        assert_eq!(server.looks_at(minute(3)).await, Looked::LeftOut, "runs");
        let down = AppError::internal("the store did not answer".to_owned());
        let Outcome::Retried { .. } = jobs.finish(&run, Err(down)).await else {
            panic!("tried again")
        };
        assert_eq!(server.looks_at(minute(4)).await, Looked::LeftOut, "failed");
        jobs.nothing_else_due().await;

        // One that is over holds up nothing, though it died.
        let mut server = Server::started(jobs, BUILD, TimeDelta::zero()).await;
        assert_eq!(server.looks_at(minute(1)).await, Looked::Queued);
        let down = AppError::internal("the store did not answer".to_owned());
        let run = jobs.claim_one().await;
        assert_eq!(jobs.finish(&run, Err(down)).await, Outcome::Dead);
        assert_eq!(server.looks_at(minute(2)).await, Looked::Queued);
        assert_eq!(is_for(&jobs.claim_one().await), time(2));
    }

    /// The clocks of the eight are up to 21 seconds apart.
    async fn servers_that_look_at_once_queue_one_job_for_a_time(jobs: &Unique) {
        let mut servers = Vec::new();
        for n in 0..8 {
            servers.push(Server::started(jobs, SWEEP, TimeDelta::seconds(3 * n)).await);
        }

        for minutes in 1..=3 {
            let mut looks = tokio::task::JoinSet::new();
            for mut server in servers {
                looks.spawn(async move {
                    let looked = server.looks_at(minute(minutes)).await;
                    (server, looked)
                });
            }
            let looked;
            (servers, looked) = looks.join_all().await.into_iter().unzip();
            let looked: Vec<Looked> = looked;

            let queued = looked.iter().filter(|looked| **looked == Looked::Queued);
            assert_eq!(queued.count(), 1, "{looked:?}");
            let others = [Looked::Queued, Looked::Held, Looked::NothingDue];
            assert!(looked.iter().all(|looked| others.contains(looked)));
            let run = jobs.claim_one().await;
            assert_eq!(is_for(&run), time(minutes));
            assert_eq!(jobs.finish(&run, Ok(())).await, Outcome::Done);
            for server in &mut servers {
                assert_eq!(server.looks_at(minute(minutes)).await, Looked::NothingDue);
            }
        }
        jobs.nothing_else_due().await;
    }

    /// Another takes over once the claim of the first has held for long
    /// enough. Here it is real time that passes, by the clock that the store
    /// goes by, and not the minute that a server has.
    async fn a_server_that_stops_halfway_leaves_no_time_without_its_job(jobs: &Unique) {
        let mut next = Server::started(jobs, SWEEP, TimeDelta::zero()).await;
        let second = TimeDelta::seconds(1);
        let claims = async |minutes: i64| {
            let (now, stopped) = (minute(minutes), Uuid::now_v7());
            let claim = jobs
                .schedules
                .claim(SWEEP.name(), time(minutes), stopped, now, second);
            assert_eq!(claim.await.expect("claim"), TimeClaim::Taken);
        };
        let goes_by = async || tokio::time::sleep(std::time::Duration::from_secs(1)).await;

        // Before it queued the job.
        claims(1).await;
        assert_eq!(next.looks_at(minute(1)).await, Looked::Held);
        goes_by().await;
        assert_eq!(next.looks_at(minute(1) + second).await, Looked::Queued);
        let run = jobs.claim_one().await;
        assert_eq!(is_for(&run), time(1));
        assert_eq!(jobs.finish(&run, Ok(())).await, Outcome::Done);

        // After it queued the job, and before it noted that.
        let job = next.would_queue(minute(3)).await;
        claims(3).await;
        let queued = jobs.now().enqueue_job.execute(job, None).await;
        assert_eq!(next.looks_at(minute(3)).await, Looked::Held);
        goes_by().await;
        assert_eq!(next.looks_at(minute(3) + second).await, Looked::LeftOut);
        let run = jobs.claim_one().await;
        assert_eq!(run.job().id(), queued.expect("enqueue"));
        jobs.nothing_else_due().await;
    }

    /// As when the queue took one and its answer was lost, so that another was
    /// queued for the same time.
    async fn of_the_copies_of_a_job_that_a_queue_holds_one_runs(jobs: &Unique) {
        let mut server = Server::started(jobs, SWEEP, TimeDelta::zero()).await;
        let job = server.would_queue(minute(1)).await;
        assert_eq!(server.looks_at(minute(1)).await, Looked::Queued);
        let mut claims = vec![jobs.claim_one().await];
        let key = job.unique_key().map(UniqueKey::of);
        for _ in 0..2 {
            let (id, now) = (JobId::generate(), jobs.queues_now());
            let copy = QueuedJob::new(id, SWEEP.name(), job.payload(), now, now, None);
            let pushed = jobs.queue.push(&copy.with_unique_key(key)).await;
            pushed.expect("push");
        }
        while claims.len() < 3 {
            let more = jobs.claim().await;
            assert!(!more.is_empty(), "three wait");
            claims.extend(more);
        }

        let mut ran_for = Vec::new();
        for claim in &mut claims {
            let use_cases = jobs.now();
            let turn = use_cases.take_turn.execute(claim, |job| {
                let run: ScheduledRun = job.payload().expect("a run");
                ran_for.push(run.time);
                std::future::ready(Tried::Ended(Ok(())))
            });
            let ended = turn.await;
            assert_eq!(jobs.finish(claim, ended).await, Outcome::Done);
        }

        assert_eq!(ran_for, [time(1)]);
        jobs.nothing_else_due().await;
        let next = server.looks_at(minute(2)).await;
        assert_eq!(next, Looked::Queued, "the key is free");
    }
}

/// Where dead jobs are kept, and the records of what admins did with them.
mod dead_jobs {
    use jobs_domain::{
        ChangeLog,
        authorization::{DELETE_DEAD_JOB, RETRY_DEAD_JOB, dead_job},
    };
    use kernel::{Action, Actor, Change, ChangeFilter, CursorKey as _};
    use uuid::Uuid;

    use super::*;

    kernel::contract_tests! {
        checks: [
            keeps_finds_and_deletes_dead_jobs,
            a_dead_job_says_which_tenant_it_worked_for,
            a_job_that_dies_again_takes_the_place_of_its_dead_job,
            forgets_a_death_only_while_it_is_the_one_kept,
            a_retry_forgets_its_death_and_is_recorded_even_if_the_job_died_again,
            records_who_retried_and_deleted_dead_jobs,
            lists_dead_jobs_newest_first_all_or_of_one_kind,
            pages_through_dead_jobs_of_a_kind_both_ways,
            a_cursor_from_before_4714_bc_is_older_than_every_dead_job,
            a_new_dead_job_does_not_move_the_next_page,
            forgets_those_that_died_before_a_time_the_first_first,
            passes_over_the_kinds_it_keeps_however_old,
            counts_the_dead_jobs_of_every_kind,
        ];

        #[tokio::test]
        in_memory() => InMemoryDeadJobRepository::default();

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => postgres_dead_jobs(pool, EncryptionMode::On).await;
    }

    /// What is kept of the dead jobs themselves, with `APP_ENCRYPTION` set to
    /// `both`: what they carry, and why they died, is stored encrypted and
    /// readable.
    mod both {
        use super::*;

        kernel::contract_tests! {
            checks: [
                keeps_finds_and_deletes_dead_jobs,
                a_dead_job_says_which_tenant_it_worked_for,
                a_job_that_dies_again_takes_the_place_of_its_dead_job,
                forgets_a_death_only_while_it_is_the_one_kept,
                a_retry_forgets_its_death_and_is_recorded_even_if_the_job_died_again,
                lists_dead_jobs_newest_first_all_or_of_one_kind,
                pages_through_dead_jobs_of_a_kind_both_ways,
            ];

            #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_dead_jobs(pool, EncryptionMode::Both).await;
        }
    }

    /// As [`both`], with `APP_ENCRYPTION` set to `off`: it is stored readable.
    mod off {
        use super::*;

        kernel::contract_tests! {
            checks: [
                keeps_finds_and_deletes_dead_jobs,
                a_dead_job_says_which_tenant_it_worked_for,
                a_job_that_dies_again_takes_the_place_of_its_dead_job,
                forgets_a_death_only_while_it_is_the_one_kept,
                a_retry_forgets_its_death_and_is_recorded_even_if_the_job_died_again,
                lists_dead_jobs_newest_first_all_or_of_one_kind,
                pages_through_dead_jobs_of_a_kind_both_ways,
            ];

            #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
            #[ignore = "needs DATABASE_URL; run with --include-ignored"]
            postgres(pool: PgPool) => postgres_dead_jobs(pool, EncryptionMode::Off).await;
        }
    }

    async fn postgres_dead_jobs(pool: PgPool, mode: EncryptionMode) -> PgDeadJobRepository {
        let keys = keys_of(&pool, mode).await;
        PgDeadJobRepository::new(with_read_only_reader(pool), keys)
    }

    const DELETE_CONTENT: &str = "files:DeleteContent";
    const ERASE_USER_DATA: &str = "users:EraseUserData";

    /// An adapter of both ports, as each of ours is: the records are read
    /// from the store that saves them.
    trait Store: DeadJobRepository + ChangeLog {}
    impl<T: DeadJobRepository + ChangeLog> Store for T {}

    /// The record of an admin doing `action` to `job`, `at`.
    fn by_an_admin(action: Action, job: &DeadJob, at: Timestamp) -> Change {
        Change::new(&Actor::user(Uuid::now_v7()), action, dead_job(job.id()), at)
    }

    async fn recorded(dead_jobs: &dyn Store, filter: &ChangeFilter) -> Vec<Change> {
        let page = PageRequest::first(100).expect("a page");
        let changes = ChangeLog::list(dead_jobs, filter, page).await;
        without_the_key(changes.expect("the changes"))
    }

    /// The records in `page`, but for the one that the module got its key,
    /// which is recorded there too in Postgres.
    fn without_the_key(page: Page<Change>) -> Vec<Change> {
        let mut changes = page.into_items();
        changes.retain(|change| change.action != "jobs:MakeKey");
        changes
    }

    fn dead_at(kind: &str, died_at: Timestamp) -> DeadJob {
        dead(
            JobId::generate(),
            kind,
            10,
            "the store did not answer",
            died_at,
        )
    }

    fn dead(id: JobId, kind: &str, attempts: u32, error: &str, died_at: Timestamp) -> DeadJob {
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

    async fn counts_the_dead_jobs_of_every_kind(dead_jobs: &dyn DeadJobRepository) {
        let now = SystemClock.now();
        assert_eq!(dead_jobs.count().await.expect("count"), 0);
        let one = dead_at(DELETE_CONTENT, now);
        dead_jobs.insert(&one).await.expect("insert");
        assert_eq!(dead_jobs.count().await.expect("count"), 1);
        let other = dead_at(ERASE_USER_DATA, now);
        dead_jobs.insert(&other).await.expect("insert");
        assert_eq!(dead_jobs.count().await.expect("count"), 2);
        assert!(dead_jobs.forget(&one).await.expect("forget"));
        assert_eq!(dead_jobs.count().await.expect("count"), 1);
    }

    async fn keeps_finds_and_deletes_dead_jobs(dead_jobs: &dyn Store) {
        let job = dead_at(DELETE_CONTENT, SystemClock.now());

        dead_jobs.insert(&job).await.expect("insert");
        assert_eq!(
            dead_jobs.find(job.id()).await.expect("find"),
            Some(job.clone())
        );
        assert!(dead_jobs.is_dead(job.id()).await.expect("is dead"));
        let another = JobId::generate();
        assert_eq!(dead_jobs.find(another).await.expect("find"), None);
        assert!(!dead_jobs.is_dead(another).await.expect("is dead"));

        let deletion = by_an_admin(DELETE_DEAD_JOB, &job, SystemClock.now());
        dead_jobs.delete(job.id(), &deletion).await.expect("delete");
        assert_eq!(dead_jobs.find(job.id()).await.expect("find"), None);
        assert!(!dead_jobs.is_dead(job.id()).await.expect("is dead"));
        let again = by_an_admin(DELETE_DEAD_JOB, &job, SystemClock.now());
        let err = dead_jobs.delete(job.id(), &again).await.expect_err("gone");
        assert_eq!(err.code(), "jobs.not_found");
        assert_eq!(
            recorded(dead_jobs, &ChangeFilter::default()).await,
            [deletion],
            "only the deletion that deleted it is recorded"
        );
    }

    /// The same job's, however often it dies: a retry queues it for that one.
    async fn a_dead_job_says_which_tenant_it_worked_for(dead_jobs: &dyn Store) {
        let now = SystemClock.now();
        let died = |error, at| {
            let id = JobId::from_uuid(Uuid::from_u128(1));
            dead(id, DELETE_CONTENT, 1, error, at)
        };
        let acme =
            died("not found", now - TimeDelta::hours(1)).in_tenant(Some(TenantId::generate()));
        let again = died("down", now).in_tenant(acme.tenant());
        for job in [&acme, &again] {
            dead_jobs.insert(job).await.expect("insert");
            let found = dead_jobs.find(job.id()).await.expect("find");
            assert_eq!(found.as_ref(), Some(job));
        }
        let own = dead_at(DELETE_CONTENT, now - TimeDelta::hours(2));
        dead_jobs.insert(&own).await.expect("insert");

        let listed = DeadJobRepository::list(dead_jobs, None, PageRequest::default()).await;

        assert_eq!(listed.expect("list").items(), [again, own.clone()]);
        assert_eq!(own.tenant(), None);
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
        assert_eq!(without_the_key(rest), &records[3..]);
    }

    async fn forgets_a_death_only_while_it_is_the_one_kept(dead_jobs: &dyn DeadJobRepository) {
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
        // Postgres holds no NUL in a text, and refuses one that is bound.
        assert!(list(Some("files:DeleteContent\0")).await.is_empty());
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

    /// A client can make up a cursor, with a time that Postgres refuses:
    /// one from before 4714 BC. No job died before it.
    async fn a_cursor_from_before_4714_bc_is_older_than_every_dead_job(
        dead_jobs: &dyn DeadJobRepository,
    ) {
        let all = five_dead_jobs(dead_jobs).await;
        let cursor = TimeAndId::new(Timestamp::MIN, Uuid::nil()).to_cursor();
        let page = |request: Result<PageRequest, AppError>| async move {
            dead_jobs
                .list(Some(DELETE_CONTENT), request.expect("a valid page"))
                .await
                .expect("list")
        };

        let after = page(PageRequest::after(cursor.clone(), 2)).await;
        assert!(after.items().is_empty() && !after.has_next());

        let before = page(PageRequest::before(cursor, 2)).await;
        assert_eq!(before.items(), &all[3..], "the oldest");
        assert!(before.has_previous(), "newer ones come before them");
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
