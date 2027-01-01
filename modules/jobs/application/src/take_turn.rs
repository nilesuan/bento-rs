use std::sync::Arc;

use jobs_domain::{JobCatalog, Schedules, UniqueKeys};
use kernel::{AppError, Clock, ScheduledRun, TimeDelta};

use crate::{Claim, LEASE_GRACE, enqueue_job::refresh};

/// Sees that of a schedule's jobs one runs at a time (ADR 0225). `framework`
/// asks at the turn of each job, before it runs.
///
/// The schedule's unique key keeps a second job from being queued, but a queue
/// can hold more than one all the same:
///
/// - It took a job, and its answer was lost, so the scheduler queued another. A
///   RabbitMQ broker that was short of memory takes all that it held back at
///   once.
/// - A job waited for a worker for so long that its key expired, and the next
///   time got one too.
///
/// At its turn, a job runs if it holds the key, or takes it if nobody does.
/// Otherwise it is dropped: the one that holds it stands for both.
#[derive(Clone)]
pub struct TakeTurn {
    keys: Arc<dyn UniqueKeys>,
    schedules: Arc<dyn Schedules>,
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

impl TakeTurn {
    pub fn new(
        keys: Arc<dyn UniqueKeys>,
        schedules: Arc<dyn Schedules>,
        catalog: Arc<JobCatalog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            keys,
            schedules,
            catalog,
            clock,
        }
    }

    /// Whether `claim`'s job is to run: any is whose kind runs on no schedule,
    /// or that has no unique key, as one that an admin retries. Fails where
    /// nothing can tell, and the job is then tried again later.
    ///
    /// One that runs notes that the time it is for is dealt with. So if the
    /// instance that queued it stopped before it noted that, no other queues a
    /// job for the same time once this one is over.
    pub async fn execute(&self, claim: &Claim) -> Result<bool, AppError> {
        let job = claim.job.job();
        let kind = job.kind();
        let Some(key) = job
            .unique_key()
            .filter(|_| self.catalog.runs_on_a_schedule(kind))
        else {
            return Ok(true);
        };
        let now = self.clock.now();
        let lease = TimeDelta::from_std(self.catalog.longest_timeout() + LEASE_GRACE)
            .map_err(AppError::internal)?;
        let until = now + lease;
        // For as long as it may run, also where the store then fails to keep it.
        let holder = self.keys.take(kind, key, job.id(), now, until).await?;
        if holder != job.id() {
            tracing::info!(
                other.id = %holder,
                "dropped a job of a schedule at its turn: another waits or runs, and stands for \
                 both"
            );
            return Ok(false);
        }
        refresh(&*self.keys, [job], until).await;
        if let Ok(run) = claim.job().payload::<ScheduledRun>() {
            // One that a use case queued may be for a time to come.
            let time = run.time.min(now);
            let by = job.id().as_uuid();
            let queued_at = Some(job.enqueued_at());
            if let Err(err) = self.schedules.note(kind, time, by, queued_at).await {
                tracing::debug!(error = ?err, "could not note which time the job is for");
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use jobs_domain::{
        JobId, JobQueue as _, KEY_HOLD, QUEUING_HOLD, QueuedJob, TimeClaim, UniqueKey,
    };
    use jobs_infrastructure::InMemoryUniqueKeys;
    use kernel::{Actor, ErrorKind, Timestamp};
    use uuid::Uuid;

    use super::*;
    use crate::{
        Enqueued, Outcome,
        testing::{DELETE_CONTENT, Jobs, SEND_SUMMARY, at, internal},
    };

    /// A store of keys that gives a job its key, and then goes down.
    struct GoesDown(Arc<InMemoryUniqueKeys>);

    #[async_trait]
    impl UniqueKeys for GoesDown {
        async fn take(
            &self,
            kind: &str,
            key: UniqueKey,
            job: JobId,
            now: Timestamp,
            until: Timestamp,
        ) -> Result<JobId, AppError> {
            self.0.take(kind, key, job, now, until).await
        }

        async fn refresh(
            &self,
            _: &[(&str, UniqueKey, JobId)],
            _: Timestamp,
        ) -> Result<(), AppError> {
            Err(internal("the store did not answer"))
        }

        async fn release(&self, _: &[(&str, UniqueKey, JobId)]) -> Result<(), AppError> {
            unreachable!("a job at its turn frees no key")
        }

        async fn give_up(&self, _: &str, _: UniqueKey, _: JobId) -> Result<(), AppError> {
            unreachable!("a job at its turn is queued")
        }
    }

    /// Queues the job for `time` at `now`, as the schedule of
    /// [`SEND_SUMMARY`] does.
    async fn enqueue(jobs: &Jobs, now: Timestamp, time: Timestamp) -> Enqueued {
        let job = ScheduledRun { time }.job(SEND_SUMMARY).unwrap();
        let enqueue = jobs.at(now).enqueue_job;
        enqueue.execute_and_tell(job, None).await.unwrap()
    }

    /// Has the queue hold another, as when it took one and its answer was
    /// lost.
    async fn push_another(jobs: &Jobs, now: Timestamp, time: Timestamp) -> Uuid {
        let job = ScheduledRun { time }.job(SEND_SUMMARY).unwrap();
        let (id, key) = (JobId::generate(), job.unique_key().map(UniqueKey::of));
        let queued = QueuedJob::new(id, SEND_SUMMARY.name(), job.payload(), now, now, None);
        let pushed = jobs.queue.push(&queued.with_unique_key(key)).await;
        assert!(pushed.unwrap());
        id.as_uuid()
    }

    /// The jobs due at `now`, claimed, in the order that they were queued.
    async fn claim(jobs: &Jobs, now: Timestamp) -> Vec<Claim> {
        jobs.at(now).claim_jobs.execute(10).await.unwrap()
    }

    async fn is_to_run(jobs: &Jobs, now: Timestamp, claim: &Claim) -> bool {
        jobs.at(now).take_turn.execute(claim).await.unwrap()
    }

    async fn end(jobs: &Jobs, now: Timestamp, claim: &Claim) {
        let ended = jobs.at(now).finish_job.execute(claim, Ok(())).await;
        assert_eq!(ended.unwrap(), Outcome::Done);
    }

    #[tokio::test]
    async fn while_one_job_of_a_schedule_runs_another_is_dropped() {
        let jobs = Jobs::new();
        let taken = push_another(&jobs, at(0), at(0)).await;
        let first = enqueue(&jobs, at(5), at(0)).await;
        let claims = claim(&jobs, at(6)).await;
        assert_eq!(claims.len(), 2);

        // The one whose queuing went well holds the key.
        for claim in &claims {
            let runs = is_to_run(&jobs, at(6), claim).await;
            assert_eq!(runs, claim.job().id() == first.id());
            assert_eq!(runs, claim.job().id() != taken);
            end(&jobs, at(7), claim).await;
        }

        // Dropped, it freed no key before the other was over.
        assert!(claim(&jobs, at(3_600)).await.is_empty());
        let next = enqueue(&jobs, at(900), at(900)).await;
        assert!(matches!(next, Enqueued::New(_)), "{next:?}");
    }

    #[tokio::test]
    async fn a_job_whose_key_nobody_has_takes_it_and_the_next_is_dropped() {
        let jobs = Jobs::new();
        for _ in 0..2 {
            push_another(&jobs, at(0), at(0)).await;
        }
        let claims = claim(&jobs, at(1)).await;

        assert!(is_to_run(&jobs, at(1), &claims[0]).await);
        assert!(!is_to_run(&jobs, at(1), &claims[1]).await);

        // It keeps the key until long after its lease: no other is queued.
        let lease = jobs.at(at(1)).catalog.longest_timeout() + LEASE_GRACE;
        let late = at(1) + TimeDelta::from_std(lease).unwrap() + KEY_HOLD;
        let before = enqueue(&jobs, late - TimeDelta::seconds(1), at(900)).await;
        assert_eq!(before, Enqueued::Held(claims[0].job().id()));
        let after = enqueue(&jobs, late, at(900)).await;
        assert!(matches!(after, Enqueued::New(_)), "{after:?}");
    }

    #[tokio::test]
    async fn a_job_that_waited_too_long_for_a_worker_makes_way_for_the_next() {
        let jobs = Jobs::new();
        let first = enqueue(&jobs, at(0), at(0)).await;
        let (now, newer) = (at(0) + KEY_HOLD, at(3_600));
        let second = enqueue(&jobs, now, newer).await;
        assert!(matches!(second, Enqueued::New(_)), "{second:?}");

        let claims = claim(&jobs, now).await;
        let ids: Vec<Uuid> = claims.iter().map(|claim| claim.job().id()).collect();
        assert_eq!(ids, [first.id(), second.id()]);

        assert!(!is_to_run(&jobs, now, &claims[0]).await);
        assert!(is_to_run(&jobs, now, &claims[1]).await);
    }

    /// The instance that queued the job stopped before it noted that.
    #[tokio::test]
    async fn a_job_that_runs_notes_that_its_time_is_dealt_with() {
        let jobs = Jobs::new();
        let kind = SEND_SUMMARY.name();
        let (stopped, other) = (Uuid::now_v7(), Uuid::now_v7());
        let claim_time = async |by, now| {
            let until = now + QUEUING_HOLD;
            let claimed = jobs.schedules.claim(kind, at(900), by, now, until).await;
            claimed.unwrap()
        };
        jobs.schedules.pass(kind, at(0)).await.unwrap();
        assert_eq!(claim_time(stopped, at(900)).await, TimeClaim::Taken);
        enqueue(&jobs, at(900), at(900)).await;

        let claims = claim(&jobs, at(901)).await;
        assert!(is_to_run(&jobs, at(901), &claims[0]).await);
        end(&jobs, at(902), &claims[0]).await;

        let looked = claim_time(other, at(961)).await;
        assert_eq!(looked, TimeClaim::Done(at(900)));
        let last = jobs.schedules.last_queued(&[kind]).await.unwrap();
        assert_eq!(last, [(kind.to_owned(), at(900))]);
    }

    #[tokio::test]
    async fn a_job_for_a_time_to_come_does_not_leave_out_the_times_until_then() {
        let jobs = Jobs::new();
        let kind = SEND_SUMMARY.name();
        enqueue(&jobs, at(0), at(86_400)).await;
        let claims = claim(&jobs, at(0)).await;
        jobs.schedules.pass(kind, at(0)).await.unwrap();

        assert!(is_to_run(&jobs, at(1), &claims[0]).await);

        let (by, now) = (Uuid::now_v7(), at(900));
        let looked = jobs.schedules.claim(kind, at(900), by, now, at(960)).await;
        assert_eq!(looked.unwrap(), TimeClaim::Taken);
    }

    #[tokio::test]
    async fn any_other_job_runs_whoever_holds_a_key() {
        let jobs = Jobs::new();
        // One that an admin retries has no key, and runs beside the next.
        enqueue(&jobs, at(0), at(0)).await;
        let first = claim(&jobs, at(0)).await;
        let gone = AppError::not_found("orders.not_found", "no such order");
        let finish = jobs.at(at(1)).finish_job;
        finish.execute(&first[0], Err(gone)).await.unwrap();
        let retry = jobs.at(at(2)).retry_dead_job;
        let id = first[0].job().id();
        retry.execute(&Actor::system(), id).await.unwrap();
        enqueue(&jobs, at(900), at(900)).await;
        // Nor is the key of a kind that runs on no schedule asked for.
        for _ in 0..2 {
            let id = JobId::generate();
            let job = QueuedJob::new(id, DELETE_CONTENT.name(), "1", at(0), at(0), None);
            let job = job.with_unique_key(Some(UniqueKey::of("files/1")));
            jobs.queue.push(&job).await.unwrap();
        }

        let claims = claim(&jobs, at(900)).await;
        assert_eq!(claims.len(), 4);
        for claim in &claims {
            assert!(is_to_run(&jobs, at(900), claim).await, "{claim:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_has_its_key_for_as_long_as_it_may_run_though_the_store_then_goes_down() {
        let jobs = Jobs::new();
        for _ in 0..2 {
            push_another(&jobs, at(0), at(0)).await;
        }
        let claims = claim(&jobs, at(0)).await;
        let take_turn = |now| TakeTurn {
            keys: Arc::new(GoesDown(jobs.keys.clone())),
            ..jobs.at(now).take_turn
        };
        assert!(take_turn(at(0)).execute(&claims[0]).await.unwrap());

        let lease = jobs.at(at(0)).catalog.longest_timeout() + LEASE_GRACE;
        let over = at(0) + TimeDelta::from_std(lease).unwrap();
        let before = take_turn(over - TimeDelta::seconds(30));
        let asked = before.execute(&claims[1]).await;
        assert_eq!(asked.unwrap_err().kind(), ErrorKind::Internal);
        assert!(take_turn(over).execute(&claims[1]).await.unwrap());
    }

    /// The other is still being queued: it may run, or never.
    #[tokio::test(start_paused = true)]
    async fn where_nothing_can_tell_the_job_does_not_run() {
        let jobs = Jobs::new();
        push_another(&jobs, at(0), at(0)).await;
        let claims = claim(&jobs, at(0)).await;
        let run = ScheduledRun { time: at(0) }.job(SEND_SUMMARY).unwrap();
        let key = UniqueKey::of(run.unique_key().unwrap());
        let (kind, other) = (SEND_SUMMARY.name(), JobId::generate());
        let taken = jobs.keys.take(kind, key, other, at(0), at(60)).await;
        assert_eq!(taken.unwrap(), other);

        let asked = jobs.at(at(0)).take_turn.execute(&claims[0]).await;

        assert_eq!(asked.unwrap_err().kind(), ErrorKind::Internal);
    }
}
