use std::sync::Arc;

use jobs_domain::{DeadJobRepository, JobId, QUEUING_HOLD, UniqueKeys, WebhookDelivery};
use kernel::{AppError, Clock, NewJob};

use crate::{EnqueueJob, enqueue_job::unique_key_of};

/// Queues the job of each delivery of a webhook once: the jobs module's side
/// of [`Deliveries`](jobs_domain::Deliveries), which `framework` implements
/// with it (ADR 0228).
///
/// It takes no actor. [`ReceiveWebhook`](crate::ReceiveWebhook) has asked who
/// may send, and checked that the sender did.
#[derive(Clone)]
pub struct EnqueueOnce {
    enqueue: EnqueueJob,
    keys: Arc<dyn UniqueKeys>,
    dead: Arc<dyn DeadJobRepository>,
    clock: Arc<dyn Clock>,
}

impl EnqueueOnce {
    pub fn new(
        enqueue: EnqueueJob,
        keys: Arc<dyn UniqueKeys>,
        dead: Arc<dyn DeadJobRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            enqueue,
            keys,
            dead,
            clock,
        }
    }

    /// Queues `job`, unless a job was queued for `delivery` before, and
    /// returns whether it did. `trace` is as in
    /// [`EnqueueJob::execute`].
    ///
    /// The delivery is held as a unique job holds its key, for
    /// [`QUEUING_HOLD`] while its job is queued. Unlike that key, it is then
    /// held for as long as its webhook remembers deliveries, whether its job
    /// waits, runs or is done. Only one whose job is dead is free again: the
    /// job of the next is queued, and holds it instead. An admin who retries
    /// the dead job, rather than have the sender send again, leaves it held.
    ///
    /// Where another job with `job`'s own unique key does the same work, that
    /// job holds the delivery.
    ///
    /// If queuing fails, the delivery is free again, for the sender's next
    /// try. If this is dropped before it ends, nothing frees it until
    /// [`QUEUING_HOLD`] has passed: `framework` runs it in a task of its own.
    pub async fn execute(
        &self,
        delivery: &WebhookDelivery,
        job: NewJob,
        trace: Option<String>,
    ) -> Result<bool, AppError> {
        let id = JobId::generate();
        let mut holder = self.hold(delivery, id).await?;
        if holder != id && self.dead.is_dead(holder).await? {
            self.free(delivery, holder).await?;
            holder = self.hold(delivery, id).await?;
        }
        if holder != id {
            tracing::debug!(
                job.id = %holder,
                delivery = ?delivery,
                "the delivery was taken before; nothing queued"
            );
            return Ok(false);
        }
        let doing = match self.queue(id, job, trace).await {
            Ok(doing) => doing,
            Err(err) => {
                if let Err(err) = self.free(delivery, id).await {
                    tracing::warn!(
                        error = ?err,
                        delivery = ?delivery,
                        "could not free a delivery whose job was not queued; it is tried again \
                         for a few minutes, and the delivery is free within a minute anyway"
                    );
                }
                return Err(err);
            }
        };
        if let Err(err) = self.remember(delivery, id, doing).await {
            tracing::warn!(
                error = ?err,
                job.id = %doing,
                delivery = ?delivery,
                "could not remember a delivery whose job is queued; it is tried again for a few \
                 minutes, and until then the same delivery may queue its job again"
            );
        }
        Ok(true)
    }

    /// Queues `job` under `id`, and returns the job that does its work: this
    /// one, or another that holds `job`'s own unique key. A dead job does no
    /// work, and may hold its key all the same, as where a worker stopped
    /// before it released that: `job` takes the key over then.
    async fn queue(
        &self,
        id: JobId,
        job: NewJob,
        trace: Option<String>,
    ) -> Result<JobId, AppError> {
        let doing = self.enqueue.queue(id, job.clone(), trace.clone()).await?;
        if doing == id || !self.dead.is_dead(doing).await? {
            return Ok(doing);
        }
        if let Some(key) = unique_key_of(&job) {
            self.keys
                .release(&[(job.kind().name(), key, doing)])
                .await?;
        }
        self.enqueue.queue(id, job, trace).await
    }

    /// Holds `delivery` for `id`, which is about to be queued, unless another
    /// job holds it. Returns the job that does then.
    async fn hold(&self, delivery: &WebhookDelivery, id: JobId) -> Result<JobId, AppError> {
        let now = self.clock.now();
        self.keys
            .take(
                &delivery.kind(),
                delivery.key(),
                id,
                now,
                now + QUEUING_HOLD,
            )
            .await
    }

    /// Frees `delivery`, if `holder` holds it.
    async fn free(&self, delivery: &WebhookDelivery, holder: JobId) -> Result<(), AppError> {
        self.keys
            .release(&[(&delivery.kind(), delivery.key(), holder)])
            .await
    }

    /// Keeps `delivery`, which `id` holds, for as long as its webhook
    /// remembers deliveries: for `doing`, the job that does its work, which
    /// may be another.
    async fn remember(
        &self,
        delivery: &WebhookDelivery,
        id: JobId,
        doing: JobId,
    ) -> Result<(), AppError> {
        if doing != id {
            self.free(delivery, id).await?;
            // The same delivery may come in between: then its job holds it.
            if self.hold(delivery, doing).await? != doing {
                return Ok(());
            }
        }
        let until = self.clock.now() + delivery.remembered();
        self.keys
            .refresh(&[(&delivery.kind(), delivery.key(), doing)], until)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jobs_domain::{JobCatalog, UniqueKey, key_expiry};
    use kernel::{
        Actor, ErrorKind, Feature, FixedClock, TenantId, TimeDelta, Timestamp,
        webhooks::{self, Check, IncomingWebhook},
    };
    use uuid::Uuid;

    use super::*;
    use crate::testing::{Broken, DELETE_CONTENT, Jobs, at, internal};

    fn nothing(_: &webhooks::Delivery<'_>) -> Result<Option<NewJob>, AppError> {
        Ok(None)
    }

    /// Whose deliveries are remembered for 7 days.
    const PARCEL_NEWS: IncomingWebhook = IncomingWebhook::new(
        Feature::new("orders:ParcelNews", "Hears from the carrier."),
        Check::GitHub,
        nothing,
    );

    fn delivery(name: &str) -> WebhookDelivery {
        WebhookDelivery::new(&PARCEL_NEWS, name)
    }

    fn job() -> NewJob {
        NewJob::new(DELETE_CONTENT, &"files/1").unwrap()
    }

    /// Whether the delivery `name` queues `job` at `now`.
    async fn queues(jobs: &Jobs, now: Timestamp, name: &str, job: NewJob) -> bool {
        let once = jobs.at(now).enqueue_once;
        once.execute(&delivery(name), job, None).await.unwrap()
    }

    /// Runs what is due at `now`, each try ending with `outcome`, and returns
    /// the ids of the jobs.
    async fn run(jobs: &Jobs, now: Timestamp, outcome: fn() -> Result<(), AppError>) -> Vec<Uuid> {
        let use_cases = jobs.at(now);
        let claims = use_cases.claim_jobs.execute(10).await.unwrap();
        for claim in &claims {
            let ended = use_cases.finish_job.execute(claim, outcome()).await;
            ended.unwrap();
        }
        claims.iter().map(|claim| claim.job().id()).collect()
    }

    fn gone() -> Result<(), AppError> {
        Err(AppError::not_found("files.not_found", "no such file"))
    }

    #[tokio::test]
    async fn a_delivery_queues_one_job_while_that_waits_runs_and_is_done() {
        let jobs = Jobs::new();
        let week = TimeDelta::days(7);

        assert!(queues(&jobs, at(0), "msg_1", job()).await);

        assert!(!queues(&jobs, at(1), "msg_1", job()).await, "it waits");
        let claims = jobs.at(at(2)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(claims.len(), 1);
        assert!(!queues(&jobs, at(3), "msg_1", job()).await, "it runs");
        let done = jobs.at(at(4)).finish_job.execute(&claims[0], Ok(())).await;
        done.unwrap();
        assert!(!queues(&jobs, at(5), "msg_1", job()).await, "it is done");
        let last = at(0) + week - TimeDelta::seconds(1);
        assert!(!queues(&jobs, last, "msg_1", job()).await, "for a week");

        assert!(queues(&jobs, at(6), "msg_2", job()).await, "another");
        assert!(queues(&jobs, at(0) + week, "msg_1", job()).await);
    }

    #[tokio::test]
    async fn the_job_has_the_trace_that_queued_it() {
        let jobs = Jobs::new();
        let once = jobs.at(at(0)).enqueue_once;
        let trace = Some("trace".to_owned());

        assert!(
            once.execute(&delivery("msg_1"), job(), trace)
                .await
                .unwrap()
        );

        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(claims[0].trace(), Some("trace"));
        assert_eq!(claims[0].kind(), DELETE_CONTENT);
    }

    #[tokio::test]
    async fn a_delivery_whose_job_died_queues_one_again_and_holds_again() {
        let jobs = Jobs::new();
        assert!(queues(&jobs, at(0), "msg_1", job()).await);
        let [first] = run(&jobs, at(1), gone).await[..] else {
            panic!("one job")
        };

        assert!(queues(&jobs, at(2), "msg_1", job()).await);

        assert!(!queues(&jobs, at(3), "msg_1", job()).await, "it waits");
        let [second] = run(&jobs, at(4), || Ok(())).await[..] else {
            panic!("one job")
        };
        assert_ne!(first, second);
        assert!(!queues(&jobs, at(5), "msg_1", job()).await, "it is done");
    }

    /// Else the sender's next try would do again what the admin's does.
    #[tokio::test]
    async fn a_dead_job_that_an_admin_retries_holds_its_delivery_again() {
        let jobs = Jobs::new();
        assert!(queues(&jobs, at(0), "msg_1", job()).await);
        let died = run(&jobs, at(1), gone).await;

        let retry = jobs.at(at(2)).retry_dead_job;
        retry.execute(&Actor::system(), died[0]).await.unwrap();

        assert!(!queues(&jobs, at(3), "msg_1", job()).await, "it waits");
        assert_eq!(run(&jobs, at(4), || Ok(())).await, died);
        assert!(!queues(&jobs, at(5), "msg_1", job()).await, "it is done");
    }

    /// `EnqueueOnce` on a [`Broken`] queue that takes `answers_after` to
    /// fail, with the clock at 0 and `jobs`' keys.
    fn broken(jobs: &Jobs, answers_after: Duration) -> EnqueueOnce {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock(at(0)));
        let catalog = JobCatalog::new([DELETE_CONTENT]).unwrap();
        let queue = Arc::new(Broken(answers_after));
        EnqueueOnce::new(
            EnqueueJob::new(queue, jobs.keys.clone(), Arc::new(catalog), clock.clone()),
            jobs.keys.clone(),
            jobs.dead.clone(),
            clock,
        )
    }

    #[tokio::test]
    async fn a_delivery_whose_job_is_not_queued_is_free_for_the_next_try() {
        let jobs = Jobs::new();
        let down = broken(&jobs, Duration::ZERO);

        let first = down.execute(&delivery("msg_1"), job(), None).await;

        assert_eq!(first.unwrap_err().kind(), ErrorKind::Internal);
        assert!(queues(&jobs, at(1), "msg_1", job()).await);
    }

    #[tokio::test(start_paused = true)]
    async fn of_two_that_come_at_once_the_second_waits_to_see_the_job_of_the_first() {
        let jobs = Jobs::new();
        let slow = broken(&jobs, Duration::from_secs(1));
        let one = delivery("msg_1");

        // The first fails, so the second queues the job itself.
        let (first, second) = tokio::join!(
            slow.execute(&one, job(), None),
            queues(&jobs, at(0), "msg_1", job()),
        );

        assert_eq!(first.unwrap_err().kind(), ErrorKind::Internal);
        assert!(second);
        // The first queues it, so the second does not.
        let (first, second) = tokio::join!(
            queues(&jobs, at(0), "msg_2", job()),
            queues(&jobs, at(0), "msg_2", job()),
        );
        assert_eq!([first, second], [true, false]);
        assert_eq!(run(&jobs, at(1), || Ok(())).await.len(), 2);
    }

    /// Many deliveries may ask for the same work, such as reading one parcel
    /// again: a module gives such a job a key, and one that waits does it for
    /// all of them.
    #[tokio::test]
    async fn a_delivery_whose_work_another_job_does_goes_by_that_job() {
        let jobs = Jobs::new();
        let same_work = || job().unique_by("parcel/7");
        assert!(queues(&jobs, at(0), "msg_1", same_work()).await);

        assert!(queues(&jobs, at(1), "msg_2", same_work()).await);

        assert!(!queues(&jobs, at(2), "msg_2", same_work()).await);
        assert_eq!(run(&jobs, at(3), gone).await.len(), 1, "one job for both");
        for name in ["msg_1", "msg_2"] {
            assert!(queues(&jobs, at(4), name, same_work()).await, "it died");
        }
        assert_eq!(run(&jobs, at(5), || Ok(())).await.len(), 1);
        for name in ["msg_1", "msg_2"] {
            assert!(!queues(&jobs, at(6), name, same_work()).await, "done");
        }
    }

    /// As where a worker stopped between the death of a job and the release
    /// of its key, or the store of keys did not answer.
    #[tokio::test]
    async fn a_dead_job_that_still_holds_its_key_does_no_delivery_s_work() {
        let acme = TenantId::generate();
        for (tenant, key) in [
            (None, UniqueKey::of("parcel/7")),
            (Some(acme), UniqueKey::in_tenant(acme, "parcel/7")),
        ] {
            let jobs = Jobs::new();
            let same_work = || {
                let job = job().unique_by("parcel/7");
                tenant.map_or(job.clone(), |tenant| job.in_tenant(tenant))
            };
            assert!(queues(&jobs, at(0), "msg_1", same_work()).await);
            let [dead] = run(&jobs, at(1), gone).await[..] else {
                panic!("one job")
            };
            let (kind, dead, until) = (
                DELETE_CONTENT.name(),
                JobId::from_uuid(dead),
                key_expiry(at(1)),
            );
            let took = jobs.keys.take(kind, key, dead, at(1), until).await.unwrap();
            assert_eq!(took, dead);
            let held = [(kind, key, dead)];
            jobs.keys.refresh(&held, until).await.unwrap();

            assert!(queues(&jobs, at(2), "msg_2", same_work()).await);

            let [doing] = run(&jobs, at(3), || Ok(())).await[..] else {
                panic!("a job of its own, in {tenant:?}")
            };
            assert_ne!(doing, dead.as_uuid());
            assert!(!queues(&jobs, at(4), "msg_2", same_work()).await, "done");
        }
    }

    #[tokio::test]
    async fn deliveries_of_two_webhooks_that_have_one_name_are_apart() {
        const PAYMENT_NEWS: IncomingWebhook = IncomingWebhook::new(
            Feature::new("billing:PaymentNews", "Hears of payments."),
            Check::Stripe,
            nothing,
        )
        .remembered_for_days(30);
        let jobs = Jobs::new();
        let payment = WebhookDelivery::new(&PAYMENT_NEWS, "msg_1");
        let pays = async |now| {
            let once = jobs.at(now).enqueue_once;
            once.execute(&payment, job(), None).await.unwrap()
        };

        assert!(queues(&jobs, at(0), "msg_1", job()).await);
        assert!(pays(at(0)).await);

        assert!(
            !pays(at(0) + TimeDelta::days(29)).await,
            "a time of its own"
        );
        assert!(pays(at(0) + TimeDelta::days(30)).await);
    }

    /// The error of a store that does not answer says nothing of which
    /// delivery it was.
    #[test]
    fn a_delivery_that_cannot_be_freed_is_logged_without_its_name() {
        let shown = format!("{:?} {:?}", delivery("msg_1"), internal("down"));

        assert!(shown.contains("orders:ParcelNews") && !shown.contains("msg_1"));
    }
}
