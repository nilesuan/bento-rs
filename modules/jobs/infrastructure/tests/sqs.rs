//! What the SQS queue does that the contract cannot show: a job due after
//! the longest delay SQS takes, which arrives early, a message that holds no
//! job, and a job that does not open. Run against the ElasticMQ of
//! `docker-compose.yml`, each in a queue of its own, and ignored by default
//! like the contract's SQS checks.

mod support;

use std::{net::SocketAddr, sync::Arc};

use aws_sdk_sqs::{
    Client,
    config::{
        BehaviorVersion, ConfigBag, Credentials, Intercept, Region, RuntimeComponents,
        interceptors::BeforeTransmitInterceptorContextMut,
    },
    error::BoxError,
    types::QueueAttributeName,
};
use jobs_domain::{ClaimedJob, JobId, JobQueue, QueuedJob, UniqueKey};
use jobs_infrastructure::SqsJobQueue;
use kernel::{Clock, SystemClock, TimeDelta, Timestamp};
use platform::{
    config::EncryptionMode,
    crypto::ModuleKeys,
    testing::{changed, without_the_root_key},
};
use support::{Hurrying, message, without_count};
use tokio::net::TcpListener;
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod sqs {
    use super::*;

    /// A queue of its own on ElasticMQ, and a client to send to it as anyone
    /// else could.
    async fn queue() -> (SqsJobQueue, Client, String) {
        let config = aws_sdk_sqs::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .endpoint_url("http://localhost:9324")
            .region(Region::new("elasticmq"))
            .credentials_provider(Credentials::new("x", "x", None, None, "sqs-tests"))
            .build();
        let client = Client::from_conf(config);
        let created = client
            .create_queue()
            .queue_name(format!("sqs-{}", Uuid::now_v7()))
            .send()
            .await
            .expect("a queue on the ElasticMQ at localhost:9324 (docker compose up -d)");
        let url = created.queue_url().expect("the queue's URL").to_owned();
        let keys = support::keys(EncryptionMode::On);
        let queue = SqsJobQueue::new(client.clone(), url.clone(), Arc::new(SystemClock), keys);
        (queue, client, url)
    }

    async fn send(client: &Client, url: &str, body: &str) {
        client
            .send_message()
            .queue_url(url)
            .message_body(body)
            .send()
            .await
            .expect("send");
    }

    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_arrives_early_waits_out_the_rest_of_its_time_without_a_try() {
        let (first, client, url) = queue().await;
        // Also at an instance that cannot read its key: it sends on what is
        // readable as it is.
        let other = another(&client, &url, support::unread_keys());
        for queue in [first, other] {
            let now = SystemClock.now();
            // As SQS hands out a job due after 15 minutes: before its time.
            let id = Uuid::now_v7();
            let early = message(id, now + TimeDelta::seconds(2), true);
            send(&client, &url, &early).await;

            let early = queue
                .claim(now, now + TimeDelta::minutes(1), 10)
                .await
                .expect("claim");
            assert!(early.is_empty(), "not due yet");

            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let now = SystemClock.now();
            let due = queue
                .claim(now, now + TimeDelta::minutes(1), 10)
                .await
                .expect("claim");
            assert_eq!(due.len(), 1, "sent again for the rest of its wait");
            assert_eq!(due[0].job().id().as_uuid(), id);
            assert_eq!(due[0].job().attempts(), 1, "arriving early was no try");
            queue.complete(&due[0]).await.expect("complete");
        }
    }

    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_message_that_holds_no_job_is_left_for_the_redrive_policy() {
        let (queue, client, url) = queue().await;
        send(&client, &url, "not a job").await;
        let now = SystemClock.now();

        let claimed = queue
            .claim(now, now + TimeDelta::seconds(1), 10)
            .await
            .expect("a message that holds no job is no error");

        assert!(claimed.is_empty());
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let left = client
            .receive_message()
            .queue_url(&url)
            .wait_time_seconds(1)
            .send()
            .await
            .expect("receive");
        assert_eq!(
            left.messages()
                .iter()
                .filter_map(|message| message.body())
                .collect::<Vec<_>>(),
            ["not a job"],
            "kept, not deleted"
        );
    }

    /// The same queue, as an instance with `keys` uses it through `client`.
    fn another(client: &Client, url: &str, keys: ModuleKeys) -> SqsJobQueue {
        SqsJobQueue::new(client.clone(), url, Arc::new(SystemClock), keys)
    }

    /// What a claim takes that is made as if it were an hour ago: a job that
    /// it sends again for later is due again by the time that SQS has it.
    async fn claim_an_hour_ago(queue: &SqsJobQueue, lease: TimeDelta) -> Vec<ClaimedJob> {
        let now = SystemClock.now();
        let claimed = queue.claim(an_hour_before(now), now + lease, 10).await;
        claimed.expect("a claim fails for no job")
    }

    fn an_hour_before(now: Timestamp) -> Timestamp {
        now - TimeDelta::hours(1)
    }

    /// A job that was due an hour ago.
    fn job() -> QueuedJob {
        let due = an_hour_before(SystemClock.now());
        QueuedJob::new(JobId::generate(), "orders:Sweep", "{}", due, due, None)
    }

    fn sorted(mut ids: Vec<JobId>) -> Vec<JobId> {
        ids.sort_unstable();
        ids
    }

    /// Else a message that somebody changed, or whose key this server lacks,
    /// would be lost with its job, or run as what it is not.
    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_does_not_open_is_set_aside_as_it_is_and_holds_up_no_other() {
        let (queue, client, url) = queue().await;
        let whole = job();
        queue.push(&job()).await.expect("push");
        let receive = || {
            client
                .receive_message()
                .queue_url(&url)
                .wait_time_seconds(1)
        };
        let sent = receive().send().await.expect("receive");
        let sent = &sent.messages()[0];
        let changed = sent.body().expect("a body");
        let changed = changed.replace("orders:Sweep", "users:EraseUserData");
        let delete = client.delete_message().queue_url(&url);
        let delete = delete.set_receipt_handle(sent.receipt_handle().map(str::to_owned));
        delete.send().await.expect("delete");
        send(&client, &url, &changed).await;
        queue.push(&whole).await.expect("push");

        let mut claimed = Vec::new();
        for _ in 0..3 {
            claimed.extend(claim_an_hour_ago(&queue, TimeDelta::minutes(1)).await);
        }
        for claim in &claimed {
            assert_eq!(claim.job().id(), whole.id(), "the other job alone");
            queue.complete(claim).await.expect("complete");
        }
        assert!(!claimed.is_empty(), "it is claimed");
        let left = receive().send().await.expect("receive");
        let left = left.messages().iter().filter_map(|m| m.body());
        let left: Vec<(String, u64)> = left.map(|m| without_count(m.as_bytes())).collect();
        let [(left, times)] = left.as_slice() else {
            panic!("it is there once: {left:?}");
        };
        assert_eq!(*left, changed, "as it was");
        assert_ne!(*times, 0, "but for how often it was set aside");

        // It is not looked at again at once.
        let (queue, client, url) = self::queue().await;
        send(&client, &url, &changed).await;
        let now = SystemClock.now();
        let claimed = queue.claim(now, now + TimeDelta::seconds(1), 10).await;
        assert!(claimed.expect("claim").is_empty());
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let delayed = client
            .get_queue_attributes()
            .queue_url(&url)
            .attribute_names(QueueAttributeName::ApproximateNumberOfMessagesDelayed);
        let delayed = delayed.send().await.expect("how many wait");
        let delayed = delayed.attributes().expect("the count");
        assert_eq!(
            delayed[&QueueAttributeName::ApproximateNumberOfMessagesDelayed],
            "1"
        );
    }

    /// Else those that do not open would take every turn for as long as there
    /// are more than a claim takes, and the others would hardly ever run.
    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_job_gets_its_turn_behind_hundreds_that_do_not_open() {
        let (queue, client, url) = queue().await;
        for _ in 0..200 {
            let closed = message(Uuid::now_v7(), SystemClock.now(), false);
            send(&client, &url, &closed).await;
        }
        let whole = job();
        queue.push(&whole).await.expect("push");

        let mut claims = 0;
        let claimed = loop {
            claims += 1;
            assert!(claims <= 10, "each passes twenty at least, not one a slot");
            let now = SystemClock.now();
            let claimed = queue.claim(now, now + TimeDelta::minutes(1), 1).await;
            let claimed = claimed.expect("a claim fails for no job");
            if !claimed.is_empty() {
                break claimed;
            }
        };

        let ids: Vec<JobId> = claimed.iter().map(|claim| claim.job().id()).collect();
        assert_eq!(ids, [whole.id()]);
    }

    /// Else a claim that goes past jobs that do not open would send each job
    /// that is queued meanwhile to the end of the queue.
    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_falls_due_while_a_claim_goes_on_is_not_early() {
        let (_, client, url) = queue().await;
        let now = SystemClock.now();
        let keys = support::keys(EncryptionMode::On);
        let queue = SqsJobQueue::new(client.clone(), &url, Hurrying::from(now), keys);
        let id = Uuid::now_v7();
        let due = message(id, now + TimeDelta::seconds(1), true);
        send(&client, &url, &due).await;

        let claimed = queue.claim(now, now + TimeDelta::minutes(1), 1).await;

        let claimed = claimed.expect("claim");
        let ids: Vec<Uuid> = claimed.iter().map(|one| one.job().id().as_uuid()).collect();
        assert_eq!(ids, [id]);
    }

    /// Else the jobs that wait while no worker can read their key, such as
    /// the erasures of people, would be out of tries once one can.
    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_waits_for_its_key_keeps_the_tries_it_had() {
        let (_, client, url) = queue().await;
        // Its key has just changed, and the worker cannot read the new
        // version: its database is away.
        let old = support::keys(EncryptionMode::On);
        let (sender, worker) = (
            another(&client, &url, changed(&old)),
            another(&client, &url, old),
        );
        let key = UniqueKey::of("reports/1");
        let jobs = [job().with_unique_key(Some(key)), job(), job()];
        for job in &jobs {
            sender.push(job).await.expect("push");
        }
        let ids = sorted(jobs.iter().map(QueuedJob::id).collect());
        // The worker that takes them first stops before a try ends.
        let first = claim_an_hour_ago(&sender, TimeDelta::seconds(1)).await;
        assert_eq!(first.len(), 3);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;

        for _ in 0..12 {
            let claimed = claim_an_hour_ago(&worker, TimeDelta::seconds(1)).await;
            assert!(claimed.is_empty(), "none opens");
        }

        let claimed = claim_an_hour_ago(&sender, TimeDelta::minutes(1)).await;
        let found = claimed.iter().map(|claim| claim.job().id()).collect();
        assert_eq!(sorted(found), ids, "each once");
        for claim in &claimed {
            let job = claim.job();
            assert_eq!(job.attempts(), 2, "the try that never ended, and this one");
            let unique = job.id() == jobs[0].id();
            assert_eq!(job.unique_key().is_some(), unique, "by the same key");
        }
    }

    /// Else a worker that was left out when the root key was changed would take
    /// nearly every job from those that can run it, and put it off for longer
    /// each time.
    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_worker_without_the_root_key_leaves_the_jobs_to_the_others() {
        let (_, client, url) = queue().await;
        let keys = support::keys(EncryptionMode::On);
        let left_out = || another(&client, &url, without_the_root_key(&keys));
        let worker = another(&client, &url, keys.clone());
        let push_twelve = async || {
            for _ in 0..12 {
                worker.push(&job()).await.expect("push");
            }
        };
        let look = async |queue: &SqsJobQueue, now: Timestamp| {
            let lease_until = SystemClock.now() + TimeDelta::minutes(1);
            let claimed = queue.claim(now, lease_until, 4).await;
            assert!(claimed.expect("a claim fails for no job").is_empty());
        };
        // Until none is left, since a receive may bring fewer than there are.
        let work = async || {
            let mut tries = Vec::new();
            loop {
                let claimed = claim_an_hour_ago(&worker, TimeDelta::minutes(1)).await;
                if claimed.is_empty() {
                    return tries;
                }
                for claim in claimed {
                    tries.push(claim.job().attempts());
                    worker.complete(&claim).await.expect("complete");
                }
            }
        };

        // What it takes is due again a minute later, however often it looks:
        // at once, since these claims are made as if it were an hour ago.
        push_twelve().await;
        let (one, long_ago) = (left_out(), an_hour_before(SystemClock.now()));
        for time in 0..20 {
            look(&one, long_ago + TimeDelta::seconds(10 * time)).await;
        }
        assert_eq!(work().await, [1; 12], "the worker beside it does them all");

        // It takes no more than it has places for, then none for ten seconds,
        // and one after that.
        push_twelve().await;
        let (other, start) = (left_out(), SystemClock.now());
        for seconds in [0, 9, 10] {
            look(&other, start + TimeDelta::seconds(seconds)).await;
        }
        assert_eq!(work().await, [1; 12 - 4 - 1]);
    }

    /// Sends what goes to `SendMessage` to a server that takes it and says
    /// nothing. SQS itself still answers all else.
    #[derive(Debug)]
    struct NobodyTakesMessages(SocketAddr);

    impl Intercept for NobodyTakesMessages {
        fn name(&self) -> &'static str {
            "nobody takes messages"
        }

        fn modify_before_transmit(
            &self,
            context: &mut BeforeTransmitInterceptorContextMut<'_>,
            _: &RuntimeComponents,
            _: &mut ConfigBag,
        ) -> Result<(), BoxError> {
            let request = context.request_mut();
            if request.headers().get("x-amz-target") == Some("AmazonSQS.SendMessage") {
                request.set_uri(format!("http://{}/", self.0))?;
            }
            Ok(())
        }
    }

    /// Else those that do not open would hold up those that do, for as long
    /// as the claim may take.
    #[tokio::test]
    #[ignore = "needs ElasticMQ on localhost:9324 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_does_not_open_and_cannot_be_sent_again_stays_and_holds_up_no_claim() {
        let (_, client, url) = queue().await;
        let old = support::keys(EncryptionMode::On);
        let sender = another(&client, &url, changed(&old));
        let mut closed = Vec::new();
        for _ in 0..9 {
            let job = job();
            sender.push(&job).await.expect("push");
            closed.push(job.id());
        }
        let whole = job();
        let its = another(&client, &url, old.clone());
        its.push(&whole).await.expect("push");
        let silent = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let nobody = NobodyTakesMessages(silent.local_addr().expect("its address"));
        let config = client.config().to_builder().interceptor(nobody).build();
        let worker = another(&Client::from_conf(config), &url, old);

        let started = std::time::Instant::now();
        let claimed = claim_an_hour_ago(&worker, TimeDelta::seconds(6)).await;

        let took = started.elapsed();
        assert!(took.as_secs() < 5, "one wait, not nine: {took:?}");
        let found: Vec<JobId> = claimed.iter().map(|claim| claim.job().id()).collect();
        assert_eq!(found, [whole.id()]);
        worker.complete(&claimed[0]).await.expect("complete");
        // Each comes back when its lease has run out.
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;
        let claimed = claim_an_hour_ago(&sender, TimeDelta::minutes(1)).await;
        let found = claimed.iter().map(|claim| claim.job().id()).collect();
        assert_eq!(
            sorted(found),
            sorted(closed),
            "none is lost, or there twice"
        );
    }
}
