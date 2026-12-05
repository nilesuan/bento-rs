//! The contracts of the jobs ports: checks that every adapter must pass, so
//! that any of them can replace another. `kernel::contract_tests!` runs
//! each check against each adapter, as `queue::<adapter>::<check>` and
//! `dead_jobs::<adapter>::<check>`.
//! Postgres is ignored by default; see
//! `modules/users/infrastructure/tests/contract.rs`.

use chrono::{DateTime, TimeDelta, Utc};
use jobs_domain::{ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, QueuedJob};
use jobs_infrastructure::{
    InMemoryDeadJobRepository, InMemoryJobQueue, PgDeadJobRepository, PgJobQueue,
};
use kernel::{AppError, Clock, PageRequest, SystemClock, TimeAndId};
use platform::testing::with_read_only_reader;
use sqlx::PgPool;

/// Where jobs wait for a worker.
mod queue {
    use std::collections::HashSet;

    use super::*;

    kernel::contract_tests! {
        checks: [
            claims_due_jobs_those_due_longest_first,
            a_claim_takes_no_more_than_its_limit,
            a_job_given_back_is_due_again_at_its_time_with_its_error,
            a_job_whose_lease_runs_out_is_claimed_again,
            pushing_a_job_again_keeps_the_first,
            claims_made_at_once_take_different_jobs,
        ];

        #[tokio::test]
        in_memory() => InMemoryJobQueue::default();

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgJobQueue::new(with_read_only_reader(pool));
    }

    const LEASE: TimeDelta = TimeDelta::minutes(5);

    /// A job queued at `run_at`, to run then.
    fn job_at(run_at: DateTime<Utc>) -> QueuedJob {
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

    async fn claim(queue: &dyn JobQueue, now: DateTime<Utc>, limit: u32) -> Vec<ClaimedJob> {
        queue.claim(now, now + LEASE, limit).await.expect("claim")
    }

    async fn claim_one(queue: &dyn JobQueue, now: DateTime<Utc>) -> ClaimedJob {
        let mut claimed = claim(queue, now, 10).await;
        assert_eq!(claimed.len(), 1, "one job is due");
        claimed.remove(0)
    }

    fn ids(claimed: &[ClaimedJob]) -> Vec<JobId> {
        claimed.iter().map(|claim| claim.job().id()).collect()
    }

    async fn claims_due_jobs_those_due_longest_first(queue: &dyn JobQueue) {
        let now = SystemClock.now();
        let newer = job_at(now - TimeDelta::seconds(10));
        let older = job_at(now - TimeDelta::seconds(20));
        let not_yet = job_at(now + TimeDelta::seconds(10));
        for job in [&newer, &not_yet, &older] {
            queue.push(job).await.expect("push");
        }

        let claimed = claim(queue, now, 10).await;

        assert_eq!(ids(&claimed), [older.id(), newer.id()]);
        let first = claimed[0].job();
        assert_eq!(first.attempts(), 1, "each claim is a try");
        assert_eq!(first.run_at(), now + LEASE, "due again when the lease ends");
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
        assert!(claim(queue, now, 10).await.is_empty(), "leased");
    }

    async fn a_claim_takes_no_more_than_its_limit(queue: &dyn JobQueue) {
        let now = SystemClock.now();
        let jobs: Vec<QueuedJob> = (1..=3)
            .map(|n| job_at(now - TimeDelta::seconds(n)))
            .collect();
        for job in &jobs {
            queue.push(job).await.expect("push");
        }

        let first = claim(queue, now, 2).await;
        let second = claim(queue, now, 2).await;

        assert_eq!(ids(&first), [jobs[2].id(), jobs[1].id()]);
        assert_eq!(ids(&second), [jobs[0].id()]);
    }

    async fn a_job_given_back_is_due_again_at_its_time_with_its_error(queue: &dyn JobQueue) {
        let now = SystemClock.now();
        queue.push(&job_at(now)).await.expect("push");
        let first = claim_one(queue, now).await;

        queue
            .retry(
                &first,
                now + TimeDelta::seconds(30),
                "the store did not answer",
            )
            .await
            .expect("retry");

        assert!(
            claim(queue, now + TimeDelta::seconds(29), 10)
                .await
                .is_empty(),
            "not due yet"
        );
        let again = claim_one(queue, now + TimeDelta::seconds(30)).await;
        assert_eq!(again.job().id(), first.job().id());
        assert_eq!(
            (again.job().attempts(), again.job().last_error()),
            (2, Some("the store did not answer"))
        );
    }

    async fn a_job_whose_lease_runs_out_is_claimed_again(queue: &dyn JobQueue) {
        let now = SystemClock.now();
        queue.push(&job_at(now)).await.expect("push");
        let stopped = claim_one(queue, now).await;
        assert!(
            claim(queue, now + LEASE - TimeDelta::seconds(1), 10)
                .await
                .is_empty(),
            "still leased"
        );

        let taken_over = claim_one(queue, now + LEASE).await;
        assert_eq!(taken_over.job().attempts(), 2);

        // The first worker comes back too late: what it does changes nothing.
        assert!(
            !queue.complete(&stopped).await.expect("complete"),
            "not its job any more"
        );
        queue.retry(&stopped, now, "late").await.expect("retry");
        let third = claim_one(queue, now + LEASE * 2).await;
        assert_eq!(
            (third.job().attempts(), third.job().last_error()),
            (3, None)
        );

        assert!(queue.complete(&third).await.expect("complete"));
        assert!(
            claim(queue, now + LEASE * 10, 10).await.is_empty(),
            "done for good"
        );
    }

    async fn pushing_a_job_again_keeps_the_first(queue: &dyn JobQueue) {
        let now = SystemClock.now();
        let job = job_at(now);
        let again = QueuedJob::new(job.id(), job.kind(), "{}", now, now, None);

        queue.push(&job).await.expect("push");
        queue.push(&again).await.expect("push again");

        let claimed = claim_one(queue, now).await;
        assert_eq!(claimed.job().payload(), job.payload());
    }

    async fn claims_made_at_once_take_different_jobs(queue: &dyn JobQueue) {
        let now = SystemClock.now();
        let mut pushed = HashSet::new();
        for n in 0..20 {
            let job = job_at(now - TimeDelta::milliseconds(n));
            queue.push(&job).await.expect("push");
            pushed.insert(job.id());
        }

        let (a, b, c, d) = tokio::join!(
            claim(queue, now, 6),
            claim(queue, now, 6),
            claim(queue, now, 6),
            claim(queue, now, 6),
        );
        let mut seen = HashSet::new();
        for claimed in [a, b, c, d].iter().flatten() {
            assert!(seen.insert(claimed.job().id()), "claimed twice");
        }
        for claimed in claim(queue, now, 20).await {
            assert!(seen.insert(claimed.job().id()), "claimed twice");
        }
        assert_eq!(seen, pushed, "every job, once");
    }
}

/// Where dead jobs are kept.
mod dead_jobs {
    use super::*;

    kernel::contract_tests! {
        checks: [
            keeps_finds_and_deletes_dead_jobs,
            a_job_that_dies_again_takes_the_place_of_its_dead_job,
            forgets_a_death_only_while_it_is_the_one_kept,
            lists_dead_jobs_newest_first_all_or_of_one_kind,
            pages_through_dead_jobs_of_a_kind_both_ways,
            a_new_dead_job_does_not_move_the_next_page,
        ];

        #[tokio::test]
        in_memory() => InMemoryDeadJobRepository::default();

        #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        postgres(pool: PgPool) => PgDeadJobRepository::new(with_read_only_reader(pool));
    }

    const DELETE_CONTENT: &str = "files:DeleteContent";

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

    async fn keeps_finds_and_deletes_dead_jobs(dead_jobs: &dyn DeadJobRepository) {
        let job = dead_at(DELETE_CONTENT, SystemClock.now());

        dead_jobs.insert(&job).await.expect("insert");
        assert_eq!(
            dead_jobs.find(job.id()).await.expect("find"),
            Some(job.clone())
        );
        assert_eq!(dead_jobs.find(JobId::generate()).await.expect("find"), None);

        dead_jobs.delete(job.id()).await.expect("delete");
        assert_eq!(dead_jobs.find(job.id()).await.expect("find"), None);
        let err = dead_jobs.delete(job.id()).await.expect_err("gone");
        assert_eq!(err.code(), "jobs.not_found");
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
