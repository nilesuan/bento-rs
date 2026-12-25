//! What the RabbitMQ queue counts on and does that the contract cannot show:
//! that the broker keeps a job that waits until its time, and that each time
//! it has a job back counts as a try, whether a worker stopped or not; what
//! comes of a job that arrives before its time by this server's clock, and of
//! a message that holds no job; that a queue of another type is refused; that
//! one made without connecting declares its queue when first used; that a
//! count which fails harms nothing; and that a claim gives up on a broker that
//! says nothing more. Run against the RabbitMQ of `docker-compose.yml`, each
//! in a queue of its own, and ignored by default like the contract's RabbitMQ
//! checks.

mod support;

use std::{error::Error as _, sync::Arc, time::Duration};

use jobs_domain::{ClaimedJob, JobId, JobQueue, QueuedJob};
use jobs_infrastructure::RabbitJobQueue;
use kernel::{Clock, SystemClock, TimeDelta, Timestamp};
use lapin::{
    BasicProperties, Channel, Connection, ConnectionProperties,
    options::{
        BasicGetOptions, BasicNackOptions, BasicPublishOptions, ConfirmSelectOptions,
        QueueDeclareOptions, QueueDeleteOptions,
    },
    types::FieldTable,
};
use support::{RABBITMQ, Scratch, rabbitmq_queue};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    sync::watch,
};
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod rabbitmq {
    use super::*;

    /// A connection and a channel of their own, as another process would have.
    /// The broker confirms what is sent on it.
    async fn elsewhere() -> (Connection, Channel) {
        let connection = Connection::connect(RABBITMQ, ConnectionProperties::default())
            .await
            .expect("connect");
        let channel = connection.create_channel().await.expect("channel");
        channel
            .confirm_select(ConfirmSelectOptions::default())
            .await
            .expect("confirms");
        (connection, channel)
    }

    fn job_at(run_at: Timestamp) -> QueuedJob {
        QueuedJob::new(
            JobId::generate(),
            "files:DeleteContent",
            r#"{"key":"files/1"}"#,
            run_at,
            run_at,
            None,
        )
    }

    /// Claims until a claim takes a job, for up to two seconds: the broker puts
    /// a message back a moment after the channel that held it closes.
    async fn claim_soon(queue: &RabbitJobQueue, clock: &dyn Clock) -> Vec<ClaimedJob> {
        for _ in 0..20 {
            let now = clock.now();
            let claimed = queue
                .claim(now, now + TimeDelta::minutes(1), 10)
                .await
                .expect("claim");
            if !claimed.is_empty() {
                return claimed;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Vec::new()
    }

    /// This server's clock, behind the broker's.
    struct Behind(TimeDelta);

    impl Clock for Behind {
        fn now(&self) -> Timestamp {
            SystemClock.now() - self.0
        }
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn the_broker_keeps_a_job_that_waits_until_its_time() {
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock)).await;
        let (_connection, channel) = elsewhere().await;
        let job = job_at(SystemClock.now() + TimeDelta::seconds(2));
        queue.push(&job).await.expect("push");
        let get = || channel.basic_get(scratch.0.as_str().into(), BasicGetOptions::default());

        assert!(get().await.expect("get").is_none(), "kept until its time");

        // Asked directly, not through the queue, which would send a job that
        // came early again: what the broker hands out, it hands out on time.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut due = None;
        for _ in 0..40 {
            due = get().await.expect("get");
            if due.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let due = due.expect("handed out at its time, within two seconds");
        let body: serde_json::Value = serde_json::from_slice(&due.delivery.data).expect("JSON");
        assert_eq!(body["id"], job.id().as_uuid().to_string());
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn the_try_of_a_worker_that_stopped_counts() {
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock)).await;
        queue.push(&job_at(SystemClock.now())).await.expect("push");
        // Another process takes the job, and stops before it is done.
        let (connection, channel) = elsewhere().await;
        let taken = channel
            .basic_get(scratch.0.as_str().into(), BasicGetOptions::default())
            .await
            .expect("get");
        assert!(taken.is_some(), "taken");
        connection.close(200, "".into()).await.expect("close");

        let again = claim_soon(&queue, &SystemClock).await;

        assert_eq!(again.len(), 1, "put back when its connection closed");
        assert_eq!(
            again[0].job().attempts(),
            2,
            "the try that never ended counts"
        );
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn every_time_rabbitmq_has_a_job_back_counts_as_a_try() {
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock)).await;
        queue.push(&job_at(SystemClock.now())).await.expect("push");
        // Another process takes the job and gives it back with a nack. RabbitMQ
        // has it back as when a try outlasts its consumer timeout: in its
        // `x-acquired-count`, and not in its `x-delivery-count`.
        let (_connection, channel) = elsewhere().await;
        let taken = channel
            .basic_get(scratch.0.as_str().into(), BasicGetOptions::default())
            .await
            .expect("get")
            .expect("taken");
        taken
            .delivery
            .acker
            .nack(BasicNackOptions {
                requeue: true,
                multiple: false,
            })
            .await
            .expect("nack");

        let again = claim_soon(&queue, &SystemClock).await;

        assert_eq!(again.len(), 1, "back in the queue");
        assert_eq!(again[0].job().attempts(), 2, "the try it had counts");
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_comes_before_its_time_by_this_servers_clock_waits_without_a_try() {
        let clock = Arc::new(Behind(TimeDelta::seconds(2)));
        let (queue, _scratch) = rabbitmq_queue("rabbitmq", clock.clone()).await;
        // Due in a second by this server's clock: a second ago by the broker's,
        // which hands it out at once.
        queue
            .push(&job_at(clock.now() + TimeDelta::seconds(1)))
            .await
            .expect("push");

        let now = clock.now();
        let early = queue
            .claim(now, now + TimeDelta::minutes(1), 10)
            .await
            .expect("claim");
        assert!(early.is_empty(), "not due by this server's clock");

        tokio::time::sleep(Duration::from_secs(1)).await;
        let due = claim_soon(&queue, &*clock).await;
        assert_eq!(due.len(), 1, "sent again, and due now");
        assert_eq!(due[0].job().attempts(), 1, "coming early was no try");
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_message_that_holds_no_job_is_rejected() {
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock)).await;
        let (_connection, channel) = elsewhere().await;
        channel
            .basic_publish(
                "".into(),
                scratch.0.as_str().into(),
                BasicPublishOptions::default(),
                b"not a job",
                BasicProperties::default(),
            )
            .await
            .expect("publish")
            .await
            .expect("confirmed");
        let job = job_at(SystemClock.now());
        queue.push(&job).await.expect("push");

        let now = SystemClock.now();
        let claimed = queue
            .claim(now, now + TimeDelta::minutes(1), 10)
            .await
            .expect("a message that holds no job is no error");

        assert_eq!(
            claimed
                .iter()
                .map(|claim| claim.job().id())
                .collect::<Vec<_>>(),
            [job.id()],
            "the job behind it is claimed"
        );
        let left = channel
            .basic_get(scratch.0.as_str().into(), BasicGetOptions::default())
            .await
            .expect("get");
        assert!(
            left.is_none(),
            "rejected: with no dead-letter exchange, dropped"
        );
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_queue_of_another_type_is_refused() {
        let name = format!("rabbitmq-{}", Uuid::now_v7());
        let _scratch = Scratch(name.clone());
        let (_connection, channel) = elsewhere().await;
        channel
            .queue_declare(
                name.as_str().into(),
                QueueDeclareOptions {
                    durable: true,
                    ..QueueDeclareOptions::default()
                },
                FieldTable::default(),
            )
            .await
            .expect("a classic queue");

        let Err(err) =
            RabbitJobQueue::connect("tests", RABBITMQ, name, Arc::new(SystemClock)).await
        else {
            panic!("a classic queue is refused");
        };

        let cause = err.source().map(ToString::to_string).unwrap_or_default();
        assert!(cause.contains("x-queue-type"), "{cause}");
    }

    /// Else a metric could make a queue again that someone deleted, or give
    /// back every job that this process runs.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_count_that_fails_makes_no_queue_and_ends_no_claim() {
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock)).await;
        queue.push(&job_at(SystemClock.now())).await.expect("push");
        let claimed = claim_soon(&queue, &SystemClock).await;
        let (_connection, channel) = elsewhere().await;
        let name = || scratch.0.as_str().into();
        let deleted = channel.queue_delete(name(), QueueDeleteOptions::default());
        deleted.await.expect("delete");

        let backlog = queue.backlog(SystemClock.now()).await;

        assert!(backlog.is_err(), "the queue is gone: {backlog:?}");
        let completed = queue.complete(&claimed[0]).await;
        assert!(completed.expect("complete"), "the claim's channel is open");
        let passive = QueueDeclareOptions {
            passive: true,
            ..QueueDeclareOptions::default()
        };
        let asked = channel.queue_declare(name(), passive, FieldTable::default());
        assert!(asked.await.is_err(), "the count made no queue");
    }

    /// A way to the broker on which nothing more comes through once it is
    /// told to be silent, though its connections stay open: as when the
    /// broker hangs, or the network drops what it sends. Those opened after
    /// it is told to speak again work. Its heartbeat is the shortest there
    /// is, one second.
    async fn a_way_that_goes_silent() -> (String, watch::Sender<bool>) {
        let way = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let port = way.local_addr().expect("its address").port();
        let (silence, silent) = watch::channel(false);
        tokio::spawn(async move {
            while let Ok((mut near, _)) = way.accept().await {
                let mut silent = silent.clone();
                tokio::spawn(async move {
                    let mut far = TcpStream::connect("localhost:5672")
                        .await
                        .expect("RabbitMQ");
                    let told = async {
                        let _ = silent.wait_for(|silent| *silent).await;
                    };
                    tokio::select! {
                        _ = copy_bidirectional(&mut near, &mut far) => {}
                        () = told => std::future::pending().await,
                    }
                });
            }
        });
        let url = format!("amqp://bento:bento@127.0.0.1:{port}?heartbeat=1");
        (url, silence)
    }

    /// Else a worker waits for as long as its connection looks open, which
    /// is over two minutes by the heartbeat that RabbitMQ suggests.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_claim_gives_up_on_a_broker_that_says_nothing_more() {
        let (url, silence) = a_way_that_goes_silent().await;
        let name = format!("rabbitmq-{}", Uuid::now_v7());
        let _scratch = Scratch(name.clone());
        let queue = RabbitJobQueue::new("tests", url, name, Arc::new(SystemClock));
        let claim = || {
            let now = SystemClock.now();
            queue.claim(now, now + TimeDelta::minutes(1), 1)
        };
        assert!(claim().await.expect("claim").is_empty());

        silence.send_replace(true);
        let given_up = tokio::time::timeout(Duration::from_secs(10), claim()).await;

        assert!(given_up.expect("the claim no longer waits").is_err());
        // What comes next opens another connection.
        silence.send_replace(false);
        queue.push(&job_at(SystemClock.now())).await.expect("push");
        assert_eq!(claim_soon(&queue, &SystemClock).await.len(), 1);
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_queue_made_with_new_declares_its_queue_at_first_use() {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let name = format!("rabbitmq-{}", Uuid::now_v7());
        let _scratch = Scratch(name.clone());
        let queue = RabbitJobQueue::new("tests", RABBITMQ, name, clock.clone());
        let job = job_at(clock.now());

        queue
            .push(&job)
            .await
            .expect("connects, declares the queue, and sends");

        let claimed = claim_soon(&queue, &*clock).await;
        assert_eq!(
            claimed
                .iter()
                .map(|claim| claim.job().id())
                .collect::<Vec<_>>(),
            [job.id()]
        );
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_queue_made_with_new_refuses_a_queue_of_another_type_at_first_use() {
        let name = format!("rabbitmq-{}", Uuid::now_v7());
        let _scratch = Scratch(name.clone());
        let (_connection, channel) = elsewhere().await;
        channel
            .queue_declare(
                name.as_str().into(),
                QueueDeclareOptions {
                    durable: true,
                    ..QueueDeclareOptions::default()
                },
                FieldTable::default(),
            )
            .await
            .expect("a classic queue");
        let queue = RabbitJobQueue::new("tests", RABBITMQ, name, Arc::new(SystemClock));

        let Err(err) = queue.push(&job_at(Timestamp::now())).await else {
            panic!("a classic queue is refused");
        };

        let cause = err.source().map(ToString::to_string).unwrap_or_default();
        assert!(cause.contains("x-queue-type"), "{cause}");
    }
}
