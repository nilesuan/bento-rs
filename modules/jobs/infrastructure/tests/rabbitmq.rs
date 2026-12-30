//! What the RabbitMQ queue counts on and does that the contract cannot show:
//! that the broker keeps a job that waits until its time, and that each time
//! it has a job back counts as a try, whether a worker stopped or not; what
//! comes of a job that arrives before its time by this server's clock, of a
//! message that holds no job, and of a job that does not open; that a queue
//! of another type is refused; that
//! one made without connecting declares its queue when first used; that a
//! count which fails harms nothing; and that a claim gives up on a broker that
//! says nothing more. Run against the RabbitMQ of `docker-compose.yml`, each
//! in a queue of its own, and ignored by default like the contract's RabbitMQ
//! checks.

mod support;

use std::{error::Error as _, sync::Arc, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jobs_domain::{ClaimedJob, JobId, JobQueue, QueuedJob};
use jobs_infrastructure::RabbitJobQueue;
use kernel::{Clock, SystemClock, TimeDelta, Timestamp};
use lapin::{
    BasicProperties, Channel, Connection, ConnectionProperties,
    options::{
        BasicAckOptions, BasicGetOptions, BasicNackOptions, BasicPublishOptions,
        ConfirmSelectOptions, QueueDeclareOptions, QueueDeleteOptions,
    },
    types::FieldTable,
};
use platform::{
    config::EncryptionMode,
    crypto::ModuleKeys,
    testing::{changed, without_the_root_key},
};
use support::{
    Hurrying, RABBITMQ, Scratch, keys, message, rabbitmq_queue, unread_keys, without_count,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::watch,
};
use uuid::Uuid;

const ON: EncryptionMode = EncryptionMode::On;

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

    /// Sends `message` to the queue, as anybody else could.
    async fn send(channel: &Channel, queue: &Scratch, message: &str) {
        let options = BasicPublishOptions::default();
        let properties = BasicProperties::default();
        let name = queue.0.as_str().into();
        let publish =
            channel.basic_publish("".into(), name, options, message.as_bytes(), properties);
        let published = publish.await.expect("publish").await;
        published.expect("confirmed");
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
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock), keys(ON)).await;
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
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock), keys(ON)).await;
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
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock), keys(ON)).await;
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
        let (queue, scratch) = rabbitmq_queue("rabbitmq", clock.clone(), keys(ON)).await;
        // Also at an instance that cannot read its key: it sends on what is
        // readable as it is.
        let new = |keys| RabbitJobQueue::new("tests", RABBITMQ, &scratch.0, clock.clone(), keys);
        let (readable, unread) = (new(keys(EncryptionMode::Off)), new(unread_keys()));
        for (sender, queue) in [(&queue, &queue), (&readable, &unread)] {
            // Due in a second by this server's clock: a second ago by the
            // broker's, which hands it out at once.
            sender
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
            let due = claim_soon(queue, &*clock).await;
            assert_eq!(due.len(), 1, "sent again, and due now");
            assert_eq!(due[0].job().attempts(), 1, "coming early was no try");
        }
    }

    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_message_that_holds_no_job_is_rejected() {
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock), keys(ON)).await;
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

    /// Else a message that somebody changed, or whose key this server lacks,
    /// would come before every other job for good, or be lost with its job.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_does_not_open_is_set_aside_as_it_is_and_holds_up_no_other() {
        // An hour behind the broker, whose clock says when a message is due:
        // what is set aside for an hour is due there now.
        let clock = Arc::new(Behind(TimeDelta::hours(1)));
        let (queue, scratch) = rabbitmq_queue("rabbitmq", clock.clone(), keys(ON)).await;
        let (_connection, channel) = elsewhere().await;
        let name = || scratch.0.as_str().into();
        let broken = job_at(clock.now());
        queue.push(&broken).await.expect("push");
        let sent = channel.basic_get(name(), BasicGetOptions::default()).await;
        let sent = sent.expect("get").expect("the job");
        let mut changed: serde_json::Value =
            serde_json::from_slice(&sent.delivery.data).expect("JSON");
        changed["kind"] = "users:EraseUserData".into();
        let changed = changed.to_string();
        send(&channel, &scratch, &changed).await;
        let ack = sent.delivery.acker.ack(BasicAckOptions::default());
        ack.await.expect("ack");
        let whole = job_at(clock.now());
        queue.push(&whole).await.expect("push");

        let claimed = claim_soon(&queue, &*clock).await;

        let ids: Vec<JobId> = claimed.iter().map(|claim| claim.job().id()).collect();
        assert_eq!(ids, [whole.id()], "the job behind it");
        let mut kept = None;
        for _ in 0..40 {
            kept = channel
                .basic_get(name(), BasicGetOptions::default())
                .await
                .expect("get");
            if kept.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let kept = kept.expect("still in the queue, for later");
        let (kept, times) = without_count(&kept.delivery.data);
        assert_eq!(kept, changed, "as it was");
        assert_ne!(times, 0, "but for how often it was set aside");
    }

    /// Else those that do not open would take every turn, since they come
    /// first again when they are due, and the others would never run.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_job_gets_its_turn_behind_hundreds_that_do_not_open() {
        let clock = Arc::new(SystemClock);
        let (queue, scratch) = rabbitmq_queue("rabbitmq", clock.clone(), keys(ON)).await;
        let (_connection, channel) = elsewhere().await;
        for _ in 0..300 {
            let closed = message(Uuid::now_v7(), clock.now(), false);
            send(&channel, &scratch, &closed).await;
        }
        let whole = job_at(clock.now());
        queue.push(&whole).await.expect("push");

        let mut claims = 0;
        let claimed = loop {
            claims += 1;
            assert!(claims <= 15, "each passes twenty at least, not one a slot");
            let now = clock.now();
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
    /// that is queued meanwhile to the end of the queue, and stop there.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_falls_due_while_a_claim_goes_on_is_not_early() {
        let now = SystemClock.now();
        let clock = Hurrying::from(now);
        let (queue, scratch) = rabbitmq_queue("rabbitmq", clock, keys(ON)).await;
        let (_connection, channel) = elsewhere().await;
        let id = Uuid::now_v7();
        let due = message(id, now + TimeDelta::seconds(1), true);
        send(&channel, &scratch, &due).await;

        let claimed = queue.claim(now, now + TimeDelta::minutes(1), 1).await;

        let claimed = claimed.expect("claim");
        let ids: Vec<Uuid> = claimed.iter().map(|one| one.job().id().as_uuid()).collect();
        assert_eq!(ids, [id]);
    }

    /// An instance with `keys` on the queue `name` of the broker at `url`. Its
    /// clock is an hour behind the broker's: a job that it sets aside for a
    /// minute is due there at once.
    fn behind(name: &str, url: &str, keys: ModuleKeys) -> RabbitJobQueue {
        let clock = Arc::new(Behind(TimeDelta::hours(1)));
        RabbitJobQueue::new("tests", url, name, clock, keys)
    }

    /// Two of these: one that sends jobs, and one that cannot open them, since
    /// the key has changed and its database is away.
    fn sender_and_worker(name: &str, url: &str) -> (RabbitJobQueue, RabbitJobQueue) {
        let old = keys(ON);
        (
            behind(name, RABBITMQ, changed(&old)),
            behind(name, url, old),
        )
    }

    async fn push(queue: &RabbitJobQueue) -> JobId {
        let job = job_at(SystemClock.now() - TimeDelta::hours(2));
        queue.push(&job).await.expect("push");
        job.id()
    }

    /// Each job that one claim takes, by its id, with its tries. The claim
    /// holds them for `lease`.
    async fn claim(queue: &RabbitJobQueue, lease: TimeDelta) -> Vec<(JobId, u32)> {
        let now = SystemClock.now() - TimeDelta::hours(1);
        let claimed = queue.claim(now, now + lease, 10).await;
        let claimed = claimed.expect("a claim fails for no job");
        for claim in &claimed {
            let ended = queue.complete(claim).await.expect("complete");
            assert!(ended, "within its lease");
        }
        let its = |claim: &ClaimedJob| (claim.job().id(), claim.job().attempts());
        let mut found: Vec<_> = claimed.iter().map(its).collect();
        found.sort_unstable();
        found
    }

    /// Else the jobs that wait while no worker can read their key would have
    /// all their tries again, however often their workers had stopped.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_waits_for_its_key_keeps_the_tries_it_had() {
        let name = format!("rabbitmq-{}", Uuid::now_v7());
        let _scratch = Scratch(name.clone());
        let (sender, worker) = sender_and_worker(&name, RABBITMQ);
        let (tried, untried) = (push(&sender).await, push(&sender).await);
        let (connection, channel) = elsewhere().await;
        let first = channel.basic_get(name.as_str().into(), BasicGetOptions::default());
        let first = first.await.expect("get").expect("the first job");
        let first: serde_json::Value = serde_json::from_slice(&first.delivery.data).expect("JSON");
        assert_eq!(first["id"], tried.as_uuid().to_string());
        connection.close(200, "".into()).await.expect("close");

        for _ in 0..12 {
            assert_eq!(claim(&worker, TimeDelta::minutes(1)).await, [], "closed");
        }

        let mut found = Vec::new();
        for _ in 0..20 {
            found.extend(claim(&sender, TimeDelta::minutes(1)).await);
            if found.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        found.sort_unstable();
        assert_eq!(found, [(tried, 2), (untried, 1)], "each once");
    }

    /// Else a worker that was left out when the root key was changed would take
    /// nearly every job from those that can run it, and put it off for longer
    /// each time.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_worker_without_the_root_key_leaves_the_jobs_to_the_others() {
        let name = format!("rabbitmq-{}", Uuid::now_v7());
        let _scratch = Scratch(name.clone());
        let keys = keys(ON);
        let left_out = || behind(&name, RABBITMQ, without_the_root_key(&keys));
        let worker = behind(&name, RABBITMQ, keys.clone());
        let push_twelve = async || {
            for _ in 0..12 {
                push(&worker).await;
            }
        };
        let look = async |queue: &RabbitJobQueue, now: Timestamp| {
            let claimed = queue.claim(now, now + TimeDelta::minutes(1), 4).await;
            assert!(claimed.expect("a claim fails for no job").is_empty());
        };

        // What it takes is due again a minute later, however often it looks:
        // at once, since these claims are made as if it were an hour ago.
        push_twelve().await;
        let (one, long_ago) = (left_out(), SystemClock.now() - TimeDelta::hours(1));
        for time in 0..20 {
            look(&one, long_ago + TimeDelta::seconds(10 * time)).await;
        }
        let mut found = claim(&worker, TimeDelta::minutes(1)).await;
        found.extend(claim(&worker, TimeDelta::minutes(1)).await);
        assert_eq!(found.len(), 12, "the worker beside it does them all");
        assert!(found.iter().all(|(_, tries)| *tries == 1), "each untried");

        // It takes no more than it has places for, then none for ten seconds,
        // and one after that.
        push_twelve().await;
        let (another, start) = (left_out(), SystemClock.now());
        for seconds in [0, 9, 10] {
            look(&another, start + TimeDelta::seconds(seconds)).await;
        }
        let found = claim(&worker, TimeDelta::minutes(1)).await;
        assert_eq!(found.len(), 12 - 4 - 1);
    }

    /// Asks the broker's management API for `what`, with `body`.
    async fn manage(what: &str, body: &str) {
        let mut api = TcpStream::connect("localhost:15672")
            .await
            .expect("RabbitMQ's management API");
        let length = body.len();
        let login = STANDARD.encode("bento:bento");
        let request = format!(
            "{what} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {login}\r\n\
             Content-Type: application/json\r\nContent-Length: {length}\r\n\
             Connection: close\r\n\r\n{body}"
        );
        api.write_all(request.as_bytes()).await.expect("asked");
        let mut answer = String::new();
        api.read_to_string(&mut answer).await.expect("an answer");
        assert!(answer.starts_with("HTTP/1.1 20"), "it does not take that");
    }

    /// Else the others would never run, and each claim would cost them a try,
    /// until they died untried.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_does_not_open_holds_up_no_other_in_a_queue_that_is_full() {
        let name = format!("rabbitmq-{}", Uuid::now_v7());
        let _scratch = Scratch(name.clone());
        let (sender, worker) = sender_and_worker(&name, RABBITMQ);
        let closed = push(&sender).await;
        let (whole, other) = (push(&worker).await, push(&worker).await);
        // As the policy of the guide to background jobs has it.
        let policy = format!("/api/policies/%2F/{name}");
        let full = format!(
            r#"{{"pattern":"^{name}$","apply-to":"quorum_queues",
                "definition":{{"max-length":1,"overflow":"reject-publish"}}}}"#
        );
        manage(&format!("PUT {policy}"), &full).await;
        // It holds from a moment later on.
        let more = job_at(SystemClock.now() - TimeDelta::hours(2));
        for tries in 0.. {
            assert!(tries < 50, "the queue is not full");
            if worker.push(&more).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let started = std::time::Instant::now();
        let mut found = claim(&worker, TimeDelta::seconds(3)).await;

        manage(&format!("DELETE {policy}"), "").await;
        let took = started.elapsed();
        assert!(
            took < Duration::from_secs(3),
            "it waits for nothing: {took:?}"
        );
        found.retain(|(id, _)| *id != more.id());
        assert_eq!(found, [(whole, 1), (other, 1)]);
        // It is back when the lease has run out, which counts as a try.
        tokio::time::sleep(Duration::from_secs(4)).await;
        let found = claim(&sender, TimeDelta::minutes(1)).await;
        assert_eq!(found, [(closed, 2)]);
    }

    /// A way to the broker on which nothing more comes through that is sent on
    /// a connection for sending jobs, once it is told so: as while the broker
    /// is short of memory or disk.
    async fn a_way_that_takes_no_jobs() -> (String, watch::Sender<bool>) {
        let way = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let port = way.local_addr().expect("its address").port();
        let (shut, told) = watch::channel(false);
        tokio::spawn(async move {
            while let Ok((near, _)) = way.accept().await {
                let mut told = told.clone();
                tokio::spawn(async move {
                    let far = TcpStream::connect("localhost:5672").await;
                    let (mut answers, mut asks) = far.expect("RabbitMQ").into_split();
                    let (mut from, mut to) = near.into_split();
                    tokio::spawn(async move { tokio::io::copy(&mut answers, &mut to).await });
                    let mut sends_jobs = false;
                    let mut some = Vec::new();
                    while matches!(from.read_buf(&mut some).await, Ok(1..)) {
                        // The connection says its name as it opens.
                        let name = b"jobs (publish)";
                        sends_jobs |= some.windows(name.len()).any(|bytes| bytes == name);
                        if sends_jobs && *told.borrow_and_update() {
                            std::future::pending::<()>().await;
                        }
                        asks.write_all(&some).await.expect("RabbitMQ takes it");
                        some.clear();
                    }
                });
            }
        });
        (format!("amqp://bento:bento@127.0.0.1:{port}"), shut)
    }

    /// Else those that do not open would hold up those that do, for as long
    /// as the claim may take, and then the claim would fail.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_job_that_does_not_open_holds_up_no_other_while_the_broker_takes_none() {
        let name = format!("rabbitmq-{}", Uuid::now_v7());
        let _scratch = Scratch(name.clone());
        let (url, shut) = a_way_that_takes_no_jobs().await;
        let (sender, worker) = sender_and_worker(&name, &url);
        let mut closed = Vec::new();
        for _ in 0..5 {
            closed.push((push(&sender).await, 2));
        }
        let whole = push(&worker).await;
        shut.send_replace(true);

        let started = std::time::Instant::now();
        let found = claim(&worker, TimeDelta::seconds(5)).await;

        let took = started.elapsed();
        assert!(
            took < Duration::from_secs(4),
            "one wait, not five: {took:?}"
        );
        assert_eq!(found, [(whole, 1)]);
        // They are back when the lease has run out, which counts as a try.
        tokio::time::sleep(Duration::from_secs(6)).await;
        let found = claim(&sender, TimeDelta::minutes(1)).await;
        assert_eq!(found, closed, "none is lost, or there twice");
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
            RabbitJobQueue::connect("tests", RABBITMQ, name, Arc::new(SystemClock), keys(ON)).await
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
        let (queue, scratch) = rabbitmq_queue("rabbitmq", Arc::new(SystemClock), keys(ON)).await;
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
        let url = format!("amqp://127.0.0.1:{port}?heartbeat=1");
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
        let queue = RabbitJobQueue::new("tests", url, name, Arc::new(SystemClock), keys(ON));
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
        let queue = RabbitJobQueue::new("tests", RABBITMQ, name, clock.clone(), keys(ON));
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
        let queue = RabbitJobQueue::new("tests", RABBITMQ, name, Arc::new(SystemClock), keys(ON));

        let Err(err) = queue.push(&job_at(Timestamp::now())).await else {
            panic!("a classic queue is refused");
        };

        let cause = err.source().map(ToString::to_string).unwrap_or_default();
        assert!(cause.contains("x-queue-type"), "{cause}");
    }
}
